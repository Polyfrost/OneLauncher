use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use oneclient_db::models::ClusterId;
use oneclient_db::models::ClusterKind;
use oneclient_db::models::ClusterRow;
use serde::{Deserialize, Serialize};

use crate::error::ClusterResult;
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;

use crate::error::ClusterError;
use crate::stage::ClusterStage;

pub use oneclient_common::paths::DEDICATED_MARKER;

fn recent_activity(cluster: &Cluster) -> Option<chrono::DateTime<chrono::Utc>> {
    let created = cluster.created_at.filter(|_| cluster.user_created);
    cluster.last_played.max(created)
}

pub fn compare_recent_activity(a: &Cluster, b: &Cluster) -> Ordering {
    match (recent_activity(a), recent_activity(b)) {
        // Most recently played first
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        // Never played latest version first (major then minor)
        (None, None) => version_sort_key(&b.mc_version).cmp(&version_sort_key(&a.mc_version)),
    }
}

pub fn version_sort_key(version: &str) -> (u32, u32, u32) {
    oneclient_common::parse_mc_version(version)
        .map(|v| (v.major, v.minor.unwrap_or(0), v.patch.unwrap_or(0)))
        .unwrap_or((0, 0, 0))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DirTarget {
    Dedicated,
    Shared(Option<String>),
}

impl Default for DirTarget {
    fn default() -> Self {
        Self::Shared(None)
    }
}

// takes a cluster out of the shared `mods` folder
pub async fn remove_mods_link(folder_name: &str) {
    let Ok(link) = paths::shared_mods_link(folder_name) else {
        return;
    };

    match polyio::symlink_metadata(&link).await {
        Ok(meta) if meta.file_type().is_symlink() => {
            if let Err(err) = polyio::remove_symlink_dir(&link).await {
                tracing::warn!(folder = folder_name, error = %err, "failed to clear cluster mods link");
            }
        }

        _ => {}
    }
}

pub const MODPACK_ICON_FILE: &str = ".oneclient/modpack-icon.png";

pub fn encode_tags(tags: &[String]) -> String {
    serde_json::to_string(tags).unwrap_or_else(|_| "[]".to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cluster {
    pub id: ClusterId,
    pub name: String,
    pub folder_name: String,
    pub setting_profile_name: Option<String>,
    pub mc_version: String,
    pub mc_loader: GameLoader,
    pub mc_loader_version: Option<String>,
    pub stage: ClusterStage,
    pub created_at: Option<DateTime<Utc>>,
    pub last_played: Option<DateTime<Utc>>,
    #[serde(with = "serde_duration_secs")]
    pub overall_played: Duration,
    pub linked_modpack_hash: Option<String>,
    pub kind: ClusterKind,
    pub user_created: bool,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub cover_path: Option<String>,
    #[serde(default)]
    pub dir_target: DirTarget,
    #[serde(default)]
    pub takes_bundles: bool,
}

impl PartialEq for Cluster {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

mod serde_duration_secs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::time::Duration;

    pub fn serialize<S: Serializer>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        duration.as_secs().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        Ok(Duration::from_secs(u64::deserialize(deserializer)?))
    }
}

impl Cluster {
    pub fn default_name(&self) -> String {
        format!("{} {}", self.mc_version, self.mc_loader)
    }

    pub fn has_own_name(&self) -> bool {
        self.user_created || self.name != self.default_name()
    }

    /// The launcher's display name for a built-in OneClient instance.
    pub fn display_name(&self) -> String {
        if self.kind == ClusterKind::OneClient && !self.has_own_name() {
            format!("{} OneClient {}", self.mc_version, self.mc_loader)
        } else {
            self.name.clone()
        }
    }

    pub fn try_from_row(row: ClusterRow) -> Result<Self, ClusterError> {
        let mc_loader = GameLoader::from_repr(row.mc_loader as u8)
            .ok_or(ClusterError::InvalidLoader(row.mc_loader))?;
        let stage =
            ClusterStage::from_repr(row.stage).ok_or(ClusterError::InvalidStage(row.stage))?;
        let kind = ClusterKind::from_repr(row.kind).ok_or(ClusterError::InvalidKind(row.kind))?;
        let dir_target =
            if kind.is_isolated() || paths::cluster_uses_dedicated_dir(&row.folder_name) {
                DirTarget::Dedicated
            } else {
                DirTarget::Shared(paths::cluster_shared_group(&row.folder_name))
            };

        Ok(Self {
            id: row.id,
            name: row.name,
            folder_name: row.folder_name,
            setting_profile_name: row.setting_profile_name,
            mc_version: row.mc_version,
            mc_loader,
            mc_loader_version: row.mc_loader_version,
            stage,
            created_at: parse_timestamp(row.created_at),
            last_played: parse_timestamp(row.last_played),
            overall_played: Duration::from_secs(row.overall_played.unwrap_or(0).max(0) as u64),
            linked_modpack_hash: row.linked_modpack_hash,
            kind,
            user_created: row.user_created != 0,
            description: row.description,
            tags: serde_json::from_str(&row.tags).unwrap_or_default(),
            cover_path: row.cover_path,
            dir_target,
            takes_bundles: row.takes_bundles != 0,
        })
    }

    pub fn dir(&self) -> ClusterResult<PathBuf> {
        Ok(paths::cluster_dir(&self.folder_name)?)
    }

    pub fn dedicated_marker(&self) -> ClusterResult<PathBuf> {
        Ok(self.dir()?.join(DEDICATED_MARKER))
    }

    pub fn uses_dedicated_dir(&self) -> bool {
        self.is_isolated() || paths::cluster_uses_dedicated_dir(&self.folder_name)
    }

    pub fn shared_group(&self) -> Option<String> {
        if self.uses_dedicated_dir() {
            return None;
        }
        paths::cluster_shared_group(&self.folder_name)
    }

    pub fn missing_shared_group(&self) -> Option<String> {
        self.shared_group()
            .filter(|group| paths::shared_group_dir(Some(group)).is_ok_and(|dir| !dir.is_dir()))
    }

    pub fn shares_dir_with(&self, other: &Self) -> bool {
        self.dir_target != DirTarget::Dedicated && self.dir_target == other.dir_target
    }

    pub fn is_isolated(&self) -> bool {
        self.kind.is_isolated()
    }

    pub fn uses_bundles(&self) -> bool {
        self.kind.uses_bundles() || self.takes_bundles
    }

    pub fn lacks_mod_loader(&self) -> bool {
        self.is_isolated() && self.mc_loader == oneclient_common::domain::GameLoader::Vanilla
    }

    pub fn shares_content(&self, content_type: oneclient_common::domain::ContentType) -> bool {
        content_type.is_global() && !self.uses_dedicated_dir()
    }

    pub fn uses_shared_packs(&self) -> bool {
        self.is_isolated() && paths::cluster_uses_shared_packs(&self.folder_name)
    }

    pub fn modpack_icon_file(&self) -> Option<PathBuf> {
        self.linked_modpack_hash.as_ref()?;
        Some(self.dir().ok()?.join(MODPACK_ICON_FILE))
    }

    pub fn cover_file(&self) -> Option<PathBuf> {
        let cover = self.cover_path.as_deref()?;
        let mut parts = std::path::Path::new(cover).components();
        let Some(std::path::Component::Normal(name)) = parts.next() else {
            return None;
        };
        if parts.next().is_some() {
            return None;
        }
        Some(self.dir().ok()?.join(name))
    }

    pub fn game_dir(&self) -> ClusterResult<PathBuf> {
        Ok(paths::cluster_game_dir(
            &self.folder_name,
            self.is_isolated(),
        )?)
    }

    pub fn as_link_target(&self) -> ClusterLinkTarget<'_> {
        ClusterLinkTarget {
            id: self.id,
            folder_name: &self.folder_name,
            mc_version: &self.mc_version,
            mc_loader: self.mc_loader,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClusterLinkTarget<'a> {
    pub id: ClusterId,
    pub folder_name: &'a str,
    pub mc_version: &'a str,
    pub mc_loader: GameLoader,
}

fn parse_timestamp(value: Option<String>) -> Option<DateTime<Utc>> {
    value.and_then(|text| {
        DateTime::parse_from_rfc3339(&text)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    })
}
