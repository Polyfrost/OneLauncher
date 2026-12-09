pub(crate) mod about;
pub(crate) mod account;
pub(crate) mod bisect;
pub(crate) mod bundle;
pub(crate) mod cluster;
pub(crate) mod game;
pub(crate) mod logs;
pub(crate) mod modpack;
pub(crate) mod package;
pub(crate) mod settings;
pub(crate) mod setup;
pub(crate) mod share;
mod stats;
pub(crate) mod storage;
pub(crate) mod system;
pub(crate) mod world;

use std::sync::Arc;

use anyhow::{Context, bail};
use oneclient_core::{Cluster, LauncherState};

use crate::{Command, Output};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Gui,
    Headless,
}

pub async fn run(host: Host, state: Arc<LauncherState>, command: Command, out: Output) {
    let mutates = command.mutates();
    let code = match dispatch(host, &state, command, &out).await {
        Ok(()) => 0,
        Err(err) => {
            out.error(format!("{} {err:#}", crate::output::bad("error:")));
            1
        }
    };
    if host == Host::Gui && mutates {
        crate::ipc::send(crate::ipc::IpcCommand::Refresh);
    }
    out.exit(code);
}

async fn dispatch(
    host: Host,
    state: &Arc<LauncherState>,
    command: Command,
    out: &Output,
) -> anyhow::Result<()> {
    match command {
        Command::Setup(args) => setup::run(host, state, args, out).await,
        Command::Import(command) => setup::import_command(state, command, out).await,
        Command::Launch(args) => game::launch(host, state, args, out).await,
        Command::Stop(args) => game::stop(state, args, out).await,
        Command::Ps => game::ps(state, out).await,
        Command::Cluster(command) => cluster::run(host, state, command, out).await,
        Command::Stats { cluster } => stats::run(state, cluster, out).await,
        Command::Bundle(command) => bundle::run(state, command, out).await,
        Command::Logs(command) => logs::run(state, command, out).await,
        Command::World(command) => world::run(state, command, out).await,
        Command::Screenshot(command) => world::screenshots(state, command, out).await,
        Command::Modpack(command) => modpack::run(state, command, out).await,
        Command::Share(command) => share::run(state, command, out).await,
        Command::Package(command) => package::run(state, command, out).await,
        Command::Bisect(command) => bisect::run(state, command, out).await,
        Command::Account(command) => account::run(state, command, out).await,
        Command::Java(command) => system::java(state, command, out).await,
        Command::Versions(args) => system::versions(state, args, out).await,
        Command::Settings(command) => settings::run(state, command, out).await,
        Command::GameSettings(command) => settings::global(state, command, out).await,
        Command::Storage(command) => storage::run(host, state, command, out).await,
        Command::Recovery(_) => {
            bail!("close OneClient and other oneclient_cli commands first, the database is open")
        }
        Command::Terms { action } => {
            about::terms(state, action.unwrap_or(crate::TermsCommand::Show), out).await
        }
        Command::Changelog { all } => about::changelog(state, all, out).await,
        Command::Info => about::info(out),
        Command::Update => about::update(host, out).await,
        Command::Focus | Command::Quit => bail!("OneClient is not open"),
    }
}

pub(crate) async fn writable_cluster(
    state: &LauncherState,
    query: &str,
) -> anyhow::Result<(Cluster, oneclient_core::busy::ClusterWrite)> {
    let cluster = find_cluster(state, query).await?;
    take_cluster_write(state, cluster)
}

pub(crate) fn take_cluster_write(
    state: &LauncherState,
    cluster: Cluster,
) -> anyhow::Result<(Cluster, oneclient_core::busy::ClusterWrite)> {
    if let Some(busy) = oneclient_core::busy::cluster_write_block(&state.games, cluster.id) {
        bail!("{}: {busy}", cluster.name);
    }
    let write = oneclient_core::busy::ClusterWrite::take(cluster.id);
    refuse_during_update_check(&cluster)?;
    Ok((cluster, write))
}

pub(crate) fn refuse_during_update_check(cluster: &Cluster) -> anyhow::Result<()> {
    if oneclient_core::busy::update_check_running(cluster.id) {
        bail!(
            "{}: {}",
            cluster.name,
            oneclient_core::busy::Busy::CheckingUpdates
        );
    }
    Ok(())
}

pub(crate) async fn find_cluster(state: &LauncherState, query: &str) -> anyhow::Result<Cluster> {
    let clusters = state.clusters.list().await?;
    match_cluster(&clusters, query, false).cloned()
}

pub(crate) async fn find_cluster_exact(
    state: &LauncherState,
    query: &str,
) -> anyhow::Result<Cluster> {
    let clusters = state.clusters.list().await?;
    match_cluster(&clusters, query, true).cloned()
}

fn match_cluster<'a>(
    clusters: &'a [Cluster],
    query: &str,
    exact_only: bool,
) -> anyhow::Result<&'a Cluster> {
    let query = query.trim();
    let lower = query.to_lowercase();
    let numeric = query.parse::<i64>().ok();

    if let Some(id) = numeric
        && let Some(cluster) = clusters.iter().find(|c| c.id == id)
    {
        return Ok(cluster);
    }

    if let Some(cluster) = clusters.iter().find(|c| c.folder_name == query) {
        return Ok(cluster);
    }

    let exact: Vec<&Cluster> = clusters
        .iter()
        .filter(|c| c.name.to_lowercase() == lower)
        .collect();
    let matches: Vec<&Cluster> = if exact.is_empty() && numeric.is_none() && !exact_only {
        clusters
            .iter()
            .filter(|c| c.name.to_lowercase().contains(&lower))
            .collect()
    } else {
        exact
    };
    match matches.as_slice() {
        [only] => Ok(only),
        [] if exact_only => bail!(
            "no cluster has the id, folder name or exact name \"{query}\", see `oneclient_cli cluster list`"
        ),
        [] => bail!("no cluster matches \"{query}\", see `oneclient_cli cluster list`"),
        many => bail!(
            "\"{query}\" matches {} clusters, pick one by its id or folder name: {}",
            many.len(),
            many.iter()
                .map(|c| format!("{} (id {}, folder \"{}\")", c.name, c.id, c.folder_name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub(crate) async fn find_account(
    state: &LauncherState,
    query: &str,
) -> anyhow::Result<oneclient_auth::MinecraftAccount> {
    let accounts = state.auth.list_accounts().await;
    accounts
        .into_iter()
        .find(|a| a.username.eq_ignore_ascii_case(query) || a.id.to_string() == query)
        .with_context(|| format!("no account named \"{query}\", see `oneclient_cli account list`"))
}

pub(crate) fn end_progress(state: &LauncherState, session_id: uuid::Uuid) {
    state
        .services
        .events
        .emit(oneclient_events::Event::Progress(
            oneclient_events::ProgressEvent::Grouped(oneclient_events::GroupedProgressEvent::End {
                session_id,
            }),
        ));
}

pub(crate) fn clusters_changed(state: &LauncherState) {
    state
        .services
        .events
        .signal(oneclient_events::Signal::ClustersChanged);
}

#[cfg(test)]
pub(crate) fn test_cluster(id: i64, name: &str, folder_name: &str) -> Cluster {
    Cluster {
        id,
        name: name.into(),
        folder_name: folder_name.into(),
        setting_profile_name: None,
        mc_version: "1.21.3".into(),
        mc_loader: oneclient_common::domain::GameLoader::default(),
        mc_loader_version: None,
        stage: oneclient_cluster::ClusterStage::default(),
        created_at: None,
        last_played: None,
        overall_played: std::time::Duration::ZERO,
        linked_modpack_hash: None,
        kind: oneclient_db::models::ClusterKind::OneClient,
        user_created: false,
        description: None,
        tags: Vec::new(),
        cover_path: None,
        dir_target: Default::default(),
        takes_bundles: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clusters() -> Vec<Cluster> {
        vec![
            test_cluster(1, "1.21.3 Fabric", "fabric-a"),
            test_cluster(2, "1.21.3 Forge", "forge-b"),
            test_cluster(7, "Skyblock", "sky"),
        ]
    }

    #[test]
    fn find_cluster_matches_by_id() {
        assert_eq!(match_cluster(&clusters(), "2", false).unwrap().id, 2);
    }

    #[test]
    fn find_cluster_numeric_miss_does_not_substring_match() {
        assert!(match_cluster(&clusters(), "3", false).is_err());
    }

    #[test]
    fn find_cluster_matches_exact_name_case_insensitively() {
        assert_eq!(match_cluster(&clusters(), "skyblock", false).unwrap().id, 7);
        assert_eq!(match_cluster(&clusters(), "sky", false).unwrap().id, 7);
    }

    #[test]
    fn find_cluster_rejects_ambiguous_substring() {
        let err = match_cluster(&clusters(), "1.21", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 2 clusters"));
        assert_eq!(match_cluster(&clusters(), "fabric", false).unwrap().id, 1);
    }

    #[test]
    fn find_cluster_exact_skips_substring_match() {
        assert!(match_cluster(&clusters(), "skyb", true).is_err());
        assert_eq!(match_cluster(&clusters(), "skyblock", true).unwrap().id, 7);
        assert_eq!(match_cluster(&clusters(), "sky", true).unwrap().id, 7);
        assert_eq!(match_cluster(&clusters(), "2", true).unwrap().id, 2);
    }
}
