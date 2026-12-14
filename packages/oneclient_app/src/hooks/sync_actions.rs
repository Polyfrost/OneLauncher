use std::cmp::Ordering;

use freya::prelude::spawn_global;
use freya::radio::RadioStation;
use oneclient_cluster::{SyncPart, SyncReport};
use oneclient_content::packages::fabric_version;
use oneclient_core::LauncherState;
use oneclient_core::clusters::DirTarget;
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, Prompt};
use uuid::Uuid;

use super::actions::{Actions, listed, modpack_job_in_shared_dir, modpack_job_running};
use super::queries::invalidate_cluster_worlds;
use crate::i18n::{t, tf};
use crate::launcher::{self, off_ui};
use crate::state::{AppChannel, AppState};

impl Actions {
    pub fn sync_from_shared_dir(&self, cluster_id: ClusterId, from: Option<String>) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };

            let newer = newer_shared_versions(&state, cluster_id, from.as_deref()).await;
            let neighbours = folder_neighbours(&state, cluster_id).await;
            let parts = match actions.events().ask(sync_prompt(&newer, &neighbours)).await {
                Ok(Some(chosen)) => SyncPart::ALL
                    .into_iter()
                    .filter(|part| chosen.is_checked(part_id(*part)))
                    .collect::<Vec<_>>(),
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(cluster_id, "sync prompt failed: {err:#}");
                    return;
                }
            };
            if parts.is_empty() || actions.refuse_during_update_check(cluster_id) {
                return;
            }

            let dirs = async {
                let shared = oneclient_common::paths::shared_group_dir(from.as_deref())?;
                let cluster = state.clusters.get(cluster_id).await?;
                let dest = cluster.game_dir()?;
                Ok::<_, oneclient_cluster::ClusterError>((shared, dest, cluster.dir_target))
            }
            .await;
            let (shared_dir, dest, dest_folder) = match dirs {
                Ok(dirs) => dirs,
                Err(err) => {
                    actions
                        .notify(t("oneclient.sync_actions.failed"))
                        .body(err.to_string())
                        .error()
                        .send();
                    return;
                }
            };
            let _sync = match state.games.begin_sync(cluster_id, &shared_dir, &dest) {
                Ok(sync) => sync,
                Err(block) => {
                    actions
                        .notify(t("oneclient.sync_actions.failed"))
                        .body(block.to_string())
                        .error()
                        .send();
                    return;
                }
            };
            if oneclient_core::clusters::is_resetting(cluster_id) {
                actions
                    .notify(t("oneclient.sync_actions.failed"))
                    .body(t("oneclient.sync_actions.resetting"))
                    .error()
                    .send();
                return;
            }
            if modpack_job_running(cluster_id) || modpack_job_in_shared_dir(cluster_id).await {
                actions
                    .notify(t("oneclient.sync_actions.failed"))
                    .body(t("oneclient.sync_actions.modpack_busy"))
                    .error()
                    .send();
                return;
            }
            let _shown = ShownSync::start(
                actions.station(),
                cluster_id,
                vec![DirTarget::Shared(from.clone()), dest_folder],
            );

            let events = actions.events();
            let progress_id = Uuid::new_v4();
            let worker = state.clone();
            let progress = events.clone();
            let result = off_ui(async move {
                worker
                    .clusters
                    .sync_from_shared(cluster_id, from.as_deref(), &parts, |label, done, total| {
                        progress.progress(progress_id, label, done, total)
                    })
                    .await
            })
            .await;
            invalidate_cluster_worlds().await;

            match result {
                Ok(report) => events.finish_progress(
                    progress_id,
                    t("oneclient.sync_actions.synced"),
                    report_summary(&report),
                ),
                Err(err) => events.fail_progress(
                    progress_id,
                    t("oneclient.sync_actions.failed"),
                    err.to_string(),
                ),
            }
        });
    }
}

pub(crate) async fn sync_launch_block(cluster_id: ClusterId) -> Option<&'static str> {
    let state = launcher::state().ok()?;
    if state.games.is_syncing(cluster_id) {
        return Some(t("oneclient.sync_actions.launch_block.this"));
    }
    if !state.games.any_syncing() {
        return None;
    }
    let folder_syncing = state
        .clusters
        .get(cluster_id)
        .await
        .and_then(|cluster| cluster.game_dir())
        .is_ok_and(|dir| state.games.is_dir_syncing(&dir));
    folder_syncing.then(|| t("oneclient.sync_actions.launch_block.other"))
}

struct ShownSync {
    station: RadioStation<AppState, AppChannel>,
    cluster_id: ClusterId,
}

impl ShownSync {
    fn start(
        station: RadioStation<AppState, AppChannel>,
        cluster_id: ClusterId,
        folders: Vec<DirTarget>,
    ) -> Self {
        station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .start_shared_sync(cluster_id, folders);
        Self {
            station,
            cluster_id,
        }
    }
}

impl Drop for ShownSync {
    fn drop(&mut self) {
        self.station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .end_shared_sync(self.cluster_id);
    }
}

async fn newer_shared_versions(
    state: &LauncherState,
    cluster_id: ClusterId,
    from: Option<&str>,
) -> Vec<String> {
    let Ok(clusters) = state.clusters.list().await else {
        return Vec::new();
    };
    let Some(this) = clusters.iter().find(|cluster| cluster.id == cluster_id) else {
        return Vec::new();
    };

    let mut newer: Vec<String> = clusters
        .iter()
        .filter(|other| other.dir_target == DirTarget::Shared(from.map(str::to_owned)))
        .filter(|other| {
            fabric_version::compare(&other.mc_version, &this.mc_version) == Ordering::Greater
        })
        .map(|other| other.mc_version.clone())
        .collect();
    newer.sort_by(|a, b| fabric_version::compare(a, b));
    newer.dedup();
    newer
}

async fn folder_neighbours(state: &LauncherState, cluster_id: ClusterId) -> Vec<String> {
    let Ok(clusters) = state.clusters.list().await else {
        return Vec::new();
    };
    let Some(this) = clusters.iter().find(|cluster| cluster.id == cluster_id) else {
        return Vec::new();
    };
    clusters
        .iter()
        .filter(|other| other.id != cluster_id && other.shares_dir_with(this))
        .map(|other| other.name.clone())
        .collect()
}

fn part_id(part: SyncPart) -> &'static str {
    match part {
        SyncPart::Settings => "sync_shared.settings",
        SyncPart::Config => "sync_shared.config",
        SyncPart::Schematics => "sync_shared.schematics",
        SyncPart::Worlds => "sync_shared.worlds",
        SyncPart::Screenshots => "sync_shared.screenshots",
    }
}

fn part_label(part: SyncPart) -> &'static str {
    match part {
        SyncPart::Settings => t("oneclient.sync_actions.part.settings"),
        SyncPart::Config => t("oneclient.sync_actions.part.config"),
        SyncPart::Schematics => t("oneclient.sync_actions.part.schematics"),
        SyncPart::Worlds => t("oneclient.sync_actions.part.worlds"),
        SyncPart::Screenshots => t("oneclient.sync_actions.part.screenshots"),
    }
}

/// Worlds start unticked when a newer Minecraft also uses the folder since its saves can break here
fn sync_prompt(newer: &[String], neighbours: &[String]) -> Prompt<()> {
    let names = listed(neighbours.iter().cloned());
    let body = match neighbours {
        [] => t("oneclient.sync_actions.prompt.choose_body").to_string(),
        [_] => tf(
            "oneclient.sync_actions.prompt.choose_body_neighbours.one",
            &[&names],
        ),
        _ => tf(
            "oneclient.sync_actions.prompt.choose_body_neighbours.other",
            &[&names],
        ),
    };
    let body = if newer.is_empty() {
        body
    } else {
        tf(
            "oneclient.sync_actions.prompt.body_newer",
            &[&body, &listed(newer.iter().cloned())],
        )
    };

    SyncPart::ALL
        .into_iter()
        .fold(
            Prompt::new(t("oneclient.sync_actions.prompt.title"), body),
            |prompt, part| {
                let checked = match part {
                    SyncPart::Worlds => newer.is_empty(),
                    part => SyncPart::DEFAULTS.contains(&part),
                };
                prompt.check(part_id(part), part_label(part), checked)
            },
        )
        .option(
            Choice::primary("sync_shared.sync", t("oneclient.sync_actions.prompt.sync")),
            (),
        )
        .dismiss(t("oneclient.common.cancel"))
}

fn report_summary(report: &SyncReport) -> String {
    if report.total == 0 {
        return t("oneclient.sync_actions.report.nothing").to_string();
    }
    if report.skipped.is_empty() {
        return t("oneclient.sync_actions.report.copied").to_string();
    }
    tf(
        "oneclient.sync_actions.report.skipped",
        &[&listed(report.skipped.iter().cloned())],
    )
}
