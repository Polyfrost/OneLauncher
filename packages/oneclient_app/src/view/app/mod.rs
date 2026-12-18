mod analytics;
mod clusters;
mod debug;
mod home;
mod stats;
mod wardrobe;

pub mod browser;
pub mod cluster;
pub mod settings;

use freya::prelude::ChildrenExt;

use crate::components::{Button, Icon, IconType};
use crate::hooks::{settled_or_loading, use_clusters, use_game_snapshot};
use crate::i18n::{t, tf};
use crate::state::{GameState as GameSnapshot, LauncherInit};
use oneclient_core::clusters::{Cluster, DirTarget};
use oneclient_events::LaunchStage;

pub fn launch_button_state(
    game: &GameSnapshot,
    cluster_id: i64,
    syncing: bool,
    shared_dir_taken: bool,
) -> (&'static str, bool) {
    let state = match game.stage(cluster_id) {
        Some(LaunchStage::Checking) => (t("oneclient.app.launch.checking"), false),
        Some(LaunchStage::Waiting) => (t("oneclient.app.launch.waiting"), false),
        Some(LaunchStage::Downloading) => (t("oneclient.app.launch.downloading"), false),
        Some(LaunchStage::Launching) => (t("oneclient.app.launch.launching"), false),
        Some(LaunchStage::Running) => (t("oneclient.app.launch.running"), false),
        // The click's own flag held for a beat after a failure so a burst of clicks starts one game
        _ if game.is_launch_pending(cluster_id) => (t("oneclient.app.launch.launching"), false),
        _ if game.is_checking_updates(cluster_id) => (t("oneclient.app.launch.checking"), false),
        _ if game.is_syncing_shared(cluster_id) => (t("oneclient.app.launch.syncing"), false),
        _ if game.importing => (t("oneclient.app.launch.importing"), false),
        // Core refuses it anyway the shared game dir holds one game at a time
        _ if shared_dir_taken => (t("oneclient.app.launch.folder_in_use"), false),
        _ => (t("oneclient.app.launch.launch"), true),
    };
    // Block launching while the startup bundle download is still running
    if syncing && state.1 {
        return (t("oneclient.app.launch.syncing"), false);
    }
    state
}

#[cfg(test)]
#[test]
fn play_waits_for_imports_to_finish() {
    let mut game = GameSnapshot::default();
    game.importing = true;
    assert!(!launch_button_state(&game, 1, false, false).1);
    assert!(!game.begin_launch(1));
    game.importing = false;
    assert!(launch_button_state(&game, 1, false, false).1);
    assert!(game.begin_launch(1));
}

pub(crate) fn launch_button_label(button: Button, label: &'static str) -> Button {
    let button = if label == t("oneclient.app.launch.launch") {
        button.child(Icon::new(IconType::Play).size(16.))
    } else {
        button
    };
    button.text(label)
}

#[derive(Debug, Clone, Copy)]
pub enum FolderHolder<'a> {
    Game(&'a Cluster),
    Sync(Option<&'a Cluster>),
}

/// Whether another shared cluster is starting or running in the shared game dir
/// dedicated clusters never collide so any number of them may run alongside
pub fn shared_dir_taken(game: &GameSnapshot, clusters: &[Cluster], cluster_id: i64) -> bool {
    shared_dir_holder(game, clusters, cluster_id).is_some()
}

pub fn shared_dir_holder<'a>(
    game: &GameSnapshot,
    clusters: &'a [Cluster],
    cluster_id: i64,
) -> Option<FolderHolder<'a>> {
    let this = clusters.iter().find(|c| c.id == cluster_id)?;
    if this.dir_target == DirTarget::Dedicated {
        return None;
    }

    if let Some(syncing) = game.shared_sync_holding(&this.dir_target) {
        return Some(FolderHolder::Sync(
            clusters
                .iter()
                .find(|c| c.id == syncing && c.id != cluster_id),
        ));
    }
    clusters
        .iter()
        .find(|c| {
            c.id != cluster_id
                && (game.is_active(c.id) || game.is_launch_pending(c.id))
                && c.shares_dir_with(this)
        })
        .map(FolderHolder::Game)
}

/// Whether another shared cluster is starting, running or syncing in the
/// shared game dir, and the tooltip naming it. Dedicated clusters never
/// collide so any number of them may run alongside
pub fn folder_in_use(
    game: &GameSnapshot,
    clusters: &[Cluster],
    cluster_id: i64,
) -> (bool, Option<String>) {
    let Some(holder) = shared_dir_holder(game, clusters, cluster_id) else {
        return (false, None);
    };
    if !launch_button_state(game, cluster_id, false, false).1 {
        return (true, None);
    }
    let tooltip = match holder {
        FolderHolder::Game(holder) => Some(tf(
            if game.is_running(holder.id) {
                "oneclient.app.launch.folder_in_use.tooltip"
            } else {
                "oneclient.app.launch.folder_in_use.launching_tooltip"
            },
            &[&holder.name],
        )),
        FolderHolder::Sync(holder) => holder.map(|holder| {
            tf(
                "oneclient.app.launch.folder_in_use.sync_tooltip",
                &[&holder.name],
            )
        }),
    };
    (true, tooltip)
}

pub fn use_shared_dir_taken(cluster_id: i64) -> (bool, Option<String>) {
    let game = use_game_snapshot();
    let clusters = settled_or_loading(&use_clusters()).unwrap_or_default();
    folder_in_use(&game, &clusters, cluster_id)
}

pub fn launch_syncing(launcher: &LauncherInit, uses_bundles: bool) -> bool {
    launcher.fetching || (uses_bundles && launcher.syncing_bundles)
}

pub(crate) use analytics::{analytics_body, analytics_empty};
pub use clusters::{Clusters, ExportInstanceModal};
pub(crate) use clusters::{
    BUNDLE_CARD_H, BUNDLE_COLUMNS, CellCard, ClusterPickerButton, ClusterPickerModal,
    CreateInstanceModal, DeleteInstanceModal, bundle_blurb, cell_card, file_keys,
    package_names,
};
pub use debug::Debug;
pub use home::Home;
pub use stats::Stats;
pub use wardrobe::Wardrobe;
