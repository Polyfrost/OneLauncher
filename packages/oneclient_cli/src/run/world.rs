use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::Subcommand;
use oneclient_core::{Cluster, LauncherState};
use serde::{Deserialize, Serialize};

use super::{clusters_changed, find_cluster};
use crate::Output;
use crate::output::{bold, bytes, dim, table, when};

#[derive(Debug, Clone, Subcommand, Serialize, Deserialize)]
pub enum DatapackCommand {
    /// List a world's data packs
    #[command(visible_alias = "ls")]
    List {
        #[arg(skip)]
        cluster: String,
        world: String,
    },
    /// Copy data pack files into a world, add one from Modrinth with `package add <id> --world <world>`
    Add {
        #[arg(skip)]
        cluster: String,
        world: String,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Move one of a world's data packs to the trash
    #[command(name = "rm", visible_alias = "remove")]
    Remove {
        #[arg(skip)]
        cluster: String,
        world: String,
        name: String,
    },
}

#[derive(Debug, Clone, Subcommand, Serialize, Deserialize)]
pub enum WorldCommand {
    /// List a cluster's worlds
    #[command(visible_alias = "ls")]
    List {
        #[arg(skip)]
        cluster: String,
        /// Also add up how much space each world takes
        #[arg(long)]
        size: bool,
    },
    /// Move a world to the trash
    #[command(name = "rm", visible_alias = "delete")]
    Delete {
        #[arg(skip)]
        cluster: String,
        world: String,
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// Open a world's folder in the file manager
    Open {
        #[arg(skip)]
        cluster: String,
        world: String,
    },
    /// List, add or remove a world's data packs
    #[command(subcommand)]
    Datapack(DatapackCommand),
}

#[derive(Debug, Clone, Subcommand, Serialize, Deserialize)]
pub enum ScreenshotCommand {
    /// List a cluster's screenshots
    #[command(visible_alias = "ls")]
    List {
        #[arg(skip)]
        cluster: String,
    },
    /// Open a screenshot, or the screenshots folder
    Open {
        #[arg(skip)]
        cluster: String,
        name: Option<String>,
    },
    /// Move screenshots to the trash
    #[command(name = "rm", visible_alias = "delete")]
    Delete {
        #[arg(skip)]
        cluster: String,
        #[arg(required = true)]
        names: Vec<String>,
    },
}

fn world(cluster: &Cluster, name: &str) -> anyhow::Result<oneclient_core::WorldInfo> {
    let worlds = oneclient_core::list_cluster_worlds(cluster)?;
    pick_world(&worlds, name)
        .cloned()
        .with_context(|| format!("{} has no world \"{name}\", see `world list`", cluster.name))
}

fn pick_world<'a>(
    worlds: &'a [oneclient_core::WorldInfo],
    name: &str,
) -> Option<&'a oneclient_core::WorldInfo> {
    let lower = name.to_lowercase();
    worlds
        .iter()
        .find(|world| world.folder_name == name)
        .or_else(|| {
            worlds
                .iter()
                .find(|world| world.folder_name.to_lowercase() == lower)
        })
}

async fn refuse_while_running(state: &LauncherState, cluster: &Cluster) -> anyhow::Result<()> {
    let holder = if state.games.is_active(cluster.id) {
        Some(cluster.id)
    } else {
        state.games.dir_in_use_by(&cluster.game_dir()?, None)
    };
    match holder {
        None => Ok(()),
        Some(id) if id == cluster.id => bail!(
            "close {} first, its worlds cannot change while the game runs",
            cluster.name
        ),
        Some(id) => {
            let other = state
                .clusters
                .get(id)
                .await
                .map_or_else(|_| format!("cluster {id}"), |other| other.name);
            bail!(
                "close {other} first, it shares {}'s game folder and its worlds cannot change while the game runs",
                cluster.name
            )
        }
    }
}

pub(super) async fn run(
    state: &Arc<LauncherState>,
    command: WorldCommand,
    out: &Output,
) -> anyhow::Result<()> {
    match command {
        WorldCommand::List { cluster, size } => {
            let cluster = find_cluster(state, &cluster).await?;
            let mut worlds = oneclient_core::list_cluster_worlds(&cluster)?;
            if worlds.is_empty() {
                out.line(format!("{} has no worlds yet", cluster.name));
                return Ok(());
            }
            worlds.sort_by_key(|world| std::cmp::Reverse(world.last_played));
            let mut rows = Vec::new();
            for world in &worlds {
                let mut row = vec![bold(&world.folder_name), when(world.last_played)];
                if size {
                    let cluster = cluster.clone();
                    let name = world.folder_name.clone();
                    let total = tokio::task::spawn_blocking(move || {
                        oneclient_core::world_size(&cluster, &name)
                    })
                    .await??;
                    row.push(bytes(total));
                }
                rows.push(row);
            }
            let headers: &[&str] = if size {
                &["WORLD", "LAST PLAYED", "SIZE"]
            } else {
                &["WORLD", "LAST PLAYED"]
            };
            out.line(table(headers, &rows));
            Ok(())
        }
        WorldCommand::Delete {
            cluster,
            world: name,
            ..
        } => {
            let cluster = find_cluster(state, &cluster).await?;
            refuse_while_running(state, &cluster).await?;
            let world = world(&cluster, &name)?;
            let folder = world.folder_name.clone();
            let target = cluster.clone();
            tokio::task::spawn_blocking(move || oneclient_core::delete_world(&target, &folder))
                .await??;
            clusters_changed(state);
            out.line(format!("Moved {} to the trash", bold(&world.folder_name)));
            Ok(())
        }
        WorldCommand::Open {
            cluster,
            world: name,
        } => {
            let cluster = find_cluster(state, &cluster).await?;
            let world = world(&cluster, &name)?;
            oneclient_protocol::open::path(&world.path)?;
            out.line(format!("Opened {}", world.path.display()));
            Ok(())
        }
        WorldCommand::Datapack(DatapackCommand::List {
            cluster,
            world: name,
        }) => {
            let cluster = find_cluster(state, &cluster).await?;
            let world = world(&cluster, &name)?;
            let packs = oneclient_core::list_world_datapacks(&cluster, &world.folder_name).await?;
            if packs.is_empty() {
                out.line(format!("{} has no data packs", world.folder_name));
                return Ok(());
            }
            let rows: Vec<Vec<String>> = packs
                .iter()
                .map(|pack| {
                    vec![
                        bold(&pack.file_name),
                        bytes(pack.size_bytes),
                        dim(pack.description.clone().unwrap_or_default()),
                    ]
                })
                .collect();
            out.line(table(&["DATA PACK", "SIZE", "DESCRIPTION"], &rows));
            Ok(())
        }
        WorldCommand::Datapack(DatapackCommand::Add {
            cluster,
            world: name,
            files,
        }) => {
            let cluster = find_cluster(state, &cluster).await?;
            refuse_while_running(state, &cluster).await?;
            let world = world(&cluster, &name)?;
            oneclient_core::add_world_datapacks(&cluster, &world.folder_name, &files, true).await?;
            clusters_changed(state);
            out.line(format!(
                "Added {} data pack{} to {}",
                files.len(),
                if files.len() == 1 { "" } else { "s" },
                bold(&world.folder_name)
            ));
            Ok(())
        }
        WorldCommand::Datapack(DatapackCommand::Remove {
            cluster,
            world: name,
            name: pack,
        }) => {
            let cluster = find_cluster(state, &cluster).await?;
            refuse_while_running(state, &cluster).await?;
            let world = world(&cluster, &name)?;
            oneclient_core::delete_world_datapack(&cluster, &world.folder_name, &pack)?;
            clusters_changed(state);
            out.line(format!("Moved {} to the trash", bold(&pack)));
            Ok(())
        }
    }
}

pub(super) async fn screenshots(
    state: &Arc<LauncherState>,
    command: ScreenshotCommand,
    out: &Output,
) -> anyhow::Result<()> {
    let find = |cluster: &Cluster, name: &str| {
        oneclient_core::list_cluster_screenshots(cluster)?
            .into_iter()
            .find(|shot| shot.name == name || shot.path.ends_with(name))
            .with_context(|| format!("{} has no screenshot {name}", cluster.name))
    };

    match command {
        ScreenshotCommand::List { cluster } => {
            let cluster = find_cluster(state, &cluster).await?;
            let mut shots = oneclient_core::list_cluster_screenshots(&cluster)?;
            if shots.is_empty() {
                out.line(format!("{} has no screenshots", cluster.name));
                return Ok(());
            }
            shots.sort_by_key(|shot| std::cmp::Reverse(shot.created));
            let rows: Vec<Vec<String>> = shots
                .iter()
                .map(|shot| {
                    vec![
                        bold(&shot.name),
                        when(shot.created),
                        shot.resolution
                            .map(|(w, h)| format!("{w}x{h}"))
                            .unwrap_or_default(),
                        bytes(shot.size_bytes),
                    ]
                })
                .collect();
            out.line(table(&["NAME", "TAKEN", "RESOLUTION", "SIZE"], &rows));
            Ok(())
        }
        ScreenshotCommand::Open { cluster, name } => {
            let cluster = find_cluster(state, &cluster).await?;
            let path = match name {
                Some(name) => find(&cluster, &name)?.path,
                None => cluster.game_dir()?.join("screenshots"),
            };
            oneclient_protocol::open::path(&path)?;
            out.line(format!("Opened {}", path.display()));
            Ok(())
        }
        ScreenshotCommand::Delete { cluster, names } => {
            let cluster = find_cluster(state, &cluster).await?;
            for name in names {
                let shot = find(&cluster, &name)?;
                oneclient_core::delete_screenshot(&shot.path)?;
                out.line(format!("Moved {} to the trash", bold(&shot.name)));
            }
            clusters_changed(state);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(folder_name: &str) -> oneclient_core::WorldInfo {
        oneclient_core::WorldInfo {
            folder_name: folder_name.into(),
            path: PathBuf::from(folder_name),
            icon: None,
            last_played: chrono::DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn pick_world_prefers_exact_case() {
        let worlds = vec![info("New World"), info("new world")];
        assert_eq!(
            pick_world(&worlds, "new world").unwrap().folder_name,
            "new world"
        );
        assert_eq!(
            pick_world(&worlds, "New World").unwrap().folder_name,
            "New World"
        );
        assert_eq!(
            pick_world(&worlds, "NEW WORLD").unwrap().folder_name,
            "New World"
        );
        assert!(pick_world(&worlds, "New").is_none());
    }
}
