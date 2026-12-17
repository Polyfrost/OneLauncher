//! Launch prep catalog provisioning and version migrations stay in
//! `oneclient_core` they need Java MC metadata and the package store
//! No event bus here the network client exists only for mclo.gs uploads

mod cluster;
mod error;
mod manager;
mod options;
mod profile;
mod stage;

pub mod identity;
pub mod logs;
pub mod pack_meta;
pub mod naming;
pub mod profiles;
pub mod rebase;
pub mod schematics;
pub mod screenshots;
pub mod worlds;

pub use cluster::{
    Cluster, ClusterLinkTarget, DirTarget, compare_recent_activity, encode_tags,
    remove_mods_link, version_sort_key,
};
pub use error::{ClusterError, ClusterResult};
pub use identity::InstanceIdentity;
pub use manager::{ClusterManager, SYNCED_SETTINGS, SyncReport, unlinked_mods_repair_id};
pub use oneclient_db::models::ClusterKind;
pub use options::{ClusterUpdate, CreateClusterOptions};
pub use profile::{GameSettingsProfile, PackageUpdateMode, SettingsOsExtra};
pub use profiles::ProfileUpdate;
pub use stage::ClusterStage;
