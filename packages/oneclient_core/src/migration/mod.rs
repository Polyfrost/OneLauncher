pub mod launchers;
pub mod oneclient_v1;
mod servers;
pub mod vanilla;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MigrationSource {
    OneClientV1,
    Vanilla,
}

impl MigrationSource {
    pub const ALL: &'static [MigrationSource] =
        &[MigrationSource::OneClientV1, MigrationSource::Vanilla];

    pub fn id(self) -> &'static str {
        match self {
            MigrationSource::OneClientV1 => "oneclient_v1",
            MigrationSource::Vanilla => "vanilla",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MigrationSource::OneClientV1 => "OneClient",
            MigrationSource::Vanilla => "Minecraft",
        }
    }

    pub fn from_id(id: &str) -> Option<MigrationSource> {
        Self::ALL.iter().copied().find(|s| s.id() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInstance {
    /// Source-local identifier (v1 the cluster row id)
    /// Purely informational
    pub instance_id: i64,
    pub folder_name: String,
    pub mc_version: String,
    /// Set for "migrated" clusters (e.g. 26.1 fabric -> 26.1.2 fabric)
    pub target_mc_version: Option<String>,
    pub mc_loader: GameLoader,
    pub target_mc_loader: Option<GameLoader>,
    /// Empty when the source has no category concept
    pub categories: Vec<String>,
    pub has_game_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationDetection {
    pub source: MigrationSource,
    pub root: PathBuf,
    pub instances: Vec<SourceInstance>,
}

impl SourceInstance {
    #[must_use]
    pub fn import_version(&self) -> &str {
        self.target_mc_version
            .as_deref()
            .unwrap_or(&self.mc_version)
    }

    #[must_use]
    pub fn import_loader(&self) -> GameLoader {
        self.target_mc_loader.unwrap_or(self.mc_loader)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportTarget {
    /// Copy into the shared `<launcher_dir>/.minecraft`
    Shared,
    /// Copy into the new cluster's own folder and mark it dedicated so
    /// `Cluster::game_dir()` resolves there instead of the shared dir
    Dedicated { new_cluster_id: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExistingFiles {
    Replace,
    Keep,
}

const MERGE_TOP: &[&str] = &["saves", "resourcepacks", "screenshots"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub kept: Vec<String>,
    pub failed: Vec<String>,
    pub servers_added: usize,
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl ExistingFiles {
    pub(crate) async fn copy(
        self,
        src: &Path,
        dest: &Path,
        exclude_top: &[&str],
    ) -> LauncherResult<ImportReport> {
        if self == Self::Replace {
            polyio::copy_dir(src, dest, exclude_top).await?;
            return Ok(ImportReport::default());
        }

        let outcome = polyio::copy_dir_missing(src, dest, exclude_top, MERGE_TOP).await?;
        let mut report = ImportReport {
            kept: Vec::new(),
            failed: Vec::new(),
            servers_added: 0,
        };
        for (path, err) in &outcome.failed {
            tracing::warn!(path = %path.display(), "import could not copy: {err}");
            report.failed.push(display_path(path));
        }
        for path in &outcome.kept {
            if !path.as_os_str().eq_ignore_ascii_case("servers.dat") {
                report.kept.push(display_path(path));
                continue;
            }
            match servers::merge_servers_file(&src.join(path), &dest.join(path)).await {
                Ok(added) => report.servers_added = added,
                Err(err) => {
                    tracing::warn!("import could not merge servers.dat: {err}");
                    report.failed.push(display_path(path));
                }
            }
        }
        Ok(report)
    }
}

pub(crate) async fn target_dir(
    state: &std::sync::Arc<crate::LauncherState>,
    target: &ImportTarget,
    existing: ExistingFiles,
) -> LauncherResult<PathBuf> {
    let dest = match target {
        ImportTarget::Shared => paths::shared_minecraft_dir()?,
        ImportTarget::Dedicated { new_cluster_id } => {
            let cluster = state.clusters.get(*new_cluster_id).await?;
            if existing == ExistingFiles::Keep {
                if !cluster.uses_dedicated_dir() {
                    return Err(
                        std::io::Error::other("this cluster uses the shared game folder").into(),
                    );
                }
                cluster.game_dir()?
            } else {
                let dir = cluster.dir()?;
                polyio::create_dir_all(&dir).await?;
                // Mark dedicated so game_dir() resolves to this cluster's own dir
                polyio::write(cluster.dedicated_marker()?, Vec::new()).await?;
                dir
            }
        }
    };
    polyio::create_dir_all(&dest).await?;
    Ok(dest)
}

#[tracing::instrument]
pub async fn detect() -> LauncherResult<Option<MigrationDetection>> {
    for source in MigrationSource::ALL.iter().copied() {
        let detection = match source {
            MigrationSource::OneClientV1 => oneclient_v1::detect().await?,
            MigrationSource::Vanilla => vanilla::detect().await?,
        };

        if let Some(detection) = detection
            && !detection.instances.is_empty()
        {
            return Ok(Some(detection));
        }
    }
    Ok(None)
}

#[tracing::instrument(skip(state))]
pub async fn import_game_dir(
    state: &std::sync::Arc<crate::LauncherState>,
    source: MigrationSource,
    folder_name: &str,
    target: ImportTarget,
    existing: ExistingFiles,
) -> LauncherResult<Option<ImportReport>> {
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_running) = RUNNING.try_lock() else {
        return Ok(None);
    };

    let report = match source {
        MigrationSource::OneClientV1 => {
            oneclient_v1::import_game_dir(state, folder_name, target, existing).await?
        }
        MigrationSource::Vanilla => vanilla::import_game_dir(state, target, existing).await?,
    };
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_is_the_last_resort() {
        assert_eq!(MigrationSource::ALL.last(), Some(&MigrationSource::Vanilla));
    }

    #[test]
    fn import_version_prefers_resolved_target() {
        let mut instance = SourceInstance {
            instance_id: 1,
            folder_name: "26.1 fabric".to_string(),
            mc_version: "26.1".to_string(),
            target_mc_version: None,
            mc_loader: GameLoader::Fabric,
            target_mc_loader: None,
            categories: Vec::new(),
            has_game_dir: true,
        };
        assert_eq!(instance.import_version(), "26.1");

        instance.target_mc_version = Some("26.1.2".to_string());
        assert_eq!(instance.import_version(), "26.1.2");
    }

    #[test]
    fn import_loader_prefers_resolved_target() {
        let mut instance = SourceInstance {
            instance_id: 1,
            folder_name: "1.20.1 Forge".to_string(),
            mc_version: "1.20.1".to_string(),
            target_mc_version: None,
            mc_loader: GameLoader::Forge,
            target_mc_loader: None,
            categories: Vec::new(),
            has_game_dir: true,
        };
        assert_eq!(instance.import_loader(), GameLoader::Forge);

        instance.target_mc_loader = Some(GameLoader::NeoForge);
        assert_eq!(instance.import_loader(), GameLoader::NeoForge);
    }

    #[test]
    fn ids_round_trip() {
        for source in MigrationSource::ALL.iter().copied() {
            assert_eq!(MigrationSource::from_id(source.id()), Some(source));
        }
    }
}
