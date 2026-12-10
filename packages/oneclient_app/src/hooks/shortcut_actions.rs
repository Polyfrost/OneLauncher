use freya::prelude::spawn_global;
use oneclient_db::models::ClusterId;

use super::actions::Actions;
use crate::components::IconType;
use crate::i18n::{t, tf};
use crate::launcher;
use crate::state::{AppChannel, LaunchBlock};
use oneclient_protocol::shortcut::{self, ShortcutRequest};

impl Actions {
    pub fn request_launch_by_folder(&self, folder: String) {
        self.station()
            .write_channel(AppChannel::PendingLaunch)
            .pending_launch = Some(folder);
    }

    pub fn request_share_import(&self, code: String) {
        self.station()
            .write_channel(AppChannel::PendingLaunch)
            .pending_share = Some(code);
    }

    pub fn take_pending_share(&self) -> Option<String> {
        let waiting = self.station().peek().pending_share.is_some();
        if !waiting {
            return None;
        }
        self.station()
            .write_channel(AppChannel::PendingLaunch)
            .pending_share
            .take()
    }

    pub fn take_pending_launch(&self) -> Option<String> {
        let waiting = self.station().peek().pending_launch.is_some();
        if !waiting {
            return None;
        }

        self.station()
            .write_channel(AppChannel::PendingLaunch)
            .pending_launch
            .take()
    }

    /// `shared` is every other cluster in the shared game dir when this one
    /// launches there too see [`crate::state::GameState::launch_block`]
    #[must_use]
    pub fn launch_block(&self, cluster_id: ClusterId, shared: &[ClusterId]) -> Option<LaunchBlock> {
        let station = self.station();
        let snapshot = station.peek();
        let parallel = snapshot.settings.settings.allow_parallel_running_clusters;
        snapshot.game.launch_block(cluster_id, parallel, shared)
    }

    pub fn report_missing_shortcut_target(&self, folder: &str) {
        self.notify(t("oneclient.shortcut_actions.out_of_date.title"))
            .body(tf(
                "oneclient.shortcut_actions.out_of_date.body",
                &[&folder],
            ))
            .error()
            .icon(IconType::LinkExternal01)
            .send();
    }

    pub fn create_cluster_shortcut(&self, cluster_id: ClusterId) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };

            let cluster = match state.clusters.get(cluster_id).await {
                Ok(cluster) => cluster,
                Err(err) => {
                    actions.report_shortcut_failure(&format!("{err:#}"));
                    return;
                }
            };

            let Some(dir) = pick_shortcut_dir().await else {
                return;
            };

            let request = ShortcutRequest {
                cluster_name: crate::utils::instance_display_name(&cluster),
                folder_name: cluster.folder_name.clone(),
                dir: dir.clone(),
                icon: cluster.modpack_icon_file().filter(|icon| icon.is_file()),
            };

            match tokio::task::spawn_blocking(move || shortcut::create(&request)).await {
                Ok(Ok(path)) => {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| crate::utils::instance_display_name(&cluster));

                    actions
                        .notify(t("oneclient.shortcut_actions.created.title"))
                        .body(tf(
                            "oneclient.shortcut_actions.created.body",
                            &[&name, &dir.display()],
                        ))
                        .icon(IconType::LinkExternal01)
                        .send();
                }
                Ok(Err(err)) => actions.report_shortcut_failure(&format!("{err:#}")),
                Err(err) => actions.report_shortcut_failure(&err.to_string()),
            }
        });
    }

    fn report_shortcut_failure(&self, reason: &str) {
        tracing::error!("could not create a cluster shortcut: {reason}");
        self.notify(t("oneclient.shortcut_actions.failed"))
            .body(reason.to_string())
            .error()
            .send();
    }
}

async fn pick_shortcut_dir() -> Option<std::path::PathBuf> {
    let mut dialog =
        rfd::AsyncFileDialog::new().set_title(t("oneclient.shortcut_actions.pick_dir"));
    if let Some(desktop) = shortcut::default_dir() {
        dialog = dialog.set_directory(desktop);
    }

    dialog
        .pick_folder()
        .await
        .map(|handle| handle.path().to_path_buf())
}
