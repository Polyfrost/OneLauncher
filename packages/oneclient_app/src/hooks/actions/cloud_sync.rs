use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use freya::prelude::spawn_global;
use oneclient_core::sharing::SharingError;
use oneclient_core::sync::{
    self, CloudSync, Resolution, SyncError, SyncOutcome, SyncReport, SyncStatus,
};
use oneclient_core::{LauncherError, LauncherResult, LauncherState};
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, Prompt};
use tokio::sync::{OwnedMutexGuard, mpsc};
use tokio::time::Instant;

use super::{Actions, listed};
use crate::i18n::{t, tf};
use crate::launcher::{self, off_ui};
use crate::state::{AppChannel, CloudSyncState};

const CHANGE_DEBOUNCE: Duration = Duration::from_secs(20);
const EXIT_DELAY: Duration = Duration::from_secs(3);
const FULL_SYNC_EVERY: Duration = Duration::from_secs(10 * 60);
const BEFORE_LAUNCH_LIMIT: Duration = Duration::from_secs(90);

pub fn forget_deleted_cluster(state: &Arc<LauncherState>, cluster_id: ClusterId) {
    let state = state.clone();
    tokio::spawn(async move { sync::forget_deleted_cluster(&state, cluster_id).await });
}

static SIGNALS: OnceLock<mpsc::UnboundedSender<CloudSignal>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudSignal {
    Changed(Option<ClusterId>),
    Exited(ClusterId),
}

pub fn cloud_sync_signal(signal: CloudSignal) {
    if let Some(tx) = SIGNALS.get() {
        let _ = tx.send(signal);
    }
}

#[must_use]
pub fn cloud_engine() -> Option<Arc<CloudSync>> {
    sync::engine(launcher::state().ok()?.auth.clone())
}

pub async fn load_sync_left_out(cluster_id: ClusterId) -> BTreeSet<String> {
    let Ok(engine) = engine_or_err() else {
        return BTreeSet::new();
    };
    match off_ui(async move { engine.left_out(cluster_id).await }).await {
        Ok(left_out) => left_out,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not read which settings files stay on this computer");
            BTreeSet::new()
        }
    }
}

fn engine_or_err() -> LauncherResult<Arc<CloudSync>> {
    cloud_engine()
        .ok_or_else(|| SyncError::Unavailable("its folder could not be set up".into()).into())
}

fn quiet(err: &LauncherError) -> bool {
    matches!(
        err,
        LauncherError::SyncError(
            SyncError::NotSignedIn | SyncError::NotSynced | SyncError::ServiceOff
        )
    )
}

fn report_unreadable(state: &LauncherState, err: &SyncError) {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if matches!(err, SyncError::Unreadable(_)) && !REPORTED.swap(true, Ordering::Relaxed) {
        state
            .services
            .events
            .notify(t("oneclient.actions.cloud_sync.failed"))
            .body(err.to_string())
            .error()
            .send();
    }
}

fn service_off(err: &LauncherError) -> bool {
    matches!(err, LauncherError::SyncError(SyncError::ServiceOff))
}

impl Actions {
    pub fn start_cloud_sync(&self) {
        let (tx, rx) = mpsc::unbounded_channel();
        if SIGNALS.set(tx).is_err() {
            return;
        }
        let actions = self.clone();
        spawn_global(async move { actions.run_cloud_sync(rx).await });
    }

    async fn run_cloud_sync(self, mut rx: mpsc::UnboundedReceiver<CloudSignal>) {
        self.full_cloud_sync().await;
        let mut due: HashMap<ClusterId, Instant> = HashMap::new();
        let mut next_full = Instant::now() + FULL_SYNC_EVERY;
        loop {
            let wake = due
                .values()
                .min()
                .copied()
                .map_or(next_full, |at| at.min(next_full));
            tokio::select! {
                signal = rx.recv() => {
                    let Some(signal) = signal else { return };
                    self.schedule_cloud_sync(signal, &mut due);
                }
                () = tokio::time::sleep_until(wake) => {
                    let now = Instant::now();
                    if now >= next_full {
                        next_full = now + FULL_SYNC_EVERY;
                        self.full_cloud_sync().await;
                    }
                    let ready: Vec<ClusterId> = due
                        .iter()
                        .filter(|(_, at)| **at <= now)
                        .map(|(id, _)| *id)
                        .collect();
                    for cluster_id in ready {
                        due.remove(&cluster_id);
                        self.sync_cloud_cluster(cluster_id).await;
                    }
                }
            }
        }
    }

    fn cloud_sync_on(&self) -> bool {
        let chosen = launcher::state()
            .ok()
            .and_then(|state| state.settings.read().cloud_sync);
        chosen.unwrap_or_else(|| !self.station.peek().cloud_sync.statuses.is_empty())
    }

    pub fn sync_everything_now(&self) {
        let actions = self.clone();
        spawn_global(async move { actions.full_cloud_sync().await });
    }

    fn synced_clusters(&self) -> Vec<ClusterId> {
        self.station
            .peek()
            .cloud_sync
            .statuses
            .keys()
            .copied()
            .collect()
    }

    fn cloud_status(&self, cluster_id: ClusterId) -> Option<SyncStatus> {
        self.station
            .peek()
            .cloud_sync
            .statuses
            .get(&cluster_id)
            .cloned()
    }

    fn schedule_cloud_sync(&self, signal: CloudSignal, due: &mut HashMap<ClusterId, Instant>) {
        if !self.cloud_sync_on() {
            return;
        }
        let now = Instant::now();
        match signal {
            CloudSignal::Changed(None) => {
                for cluster_id in self.synced_clusters() {
                    if !matches!(
                        self.cloud_status(cluster_id),
                        Some(SyncStatus::Error { .. })
                    ) {
                        due.entry(cluster_id).or_insert(now + CHANGE_DEBOUNCE);
                    }
                }
            }
            CloudSignal::Changed(Some(cluster_id)) => {
                if self.cloud_status(cluster_id).is_some() {
                    due.insert(cluster_id, now + CHANGE_DEBOUNCE);
                    self.set_cloud_status(cluster_id, SyncStatus::Pending);
                }
            }
            CloudSignal::Exited(cluster_id) => {
                if self.cloud_status(cluster_id).is_some() {
                    due.insert(cluster_id, now + EXIT_DELAY);
                    self.set_cloud_status(cluster_id, SyncStatus::Pending);
                }
            }
        }
    }

    fn set_cloud_status(&self, cluster_id: ClusterId, status: SyncStatus) {
        let mut guard = self.station.clone().write_channel(AppChannel::CloudSync);
        if let Some(current) = guard.cloud_sync.statuses.get_mut(&cluster_id)
            && !matches!(current, SyncStatus::Conflict { .. })
        {
            *current = status;
        }
    }

    fn set_service_off(&self, off: bool) {
        let mut guard = self.station.clone().write_channel(AppChannel::CloudSync);
        if guard.cloud_sync.service_off != off {
            guard.cloud_sync.service_off = off;
        }
    }

    fn note_service_off<T>(&self, outcome: &LauncherResult<T>) {
        if outcome.as_ref().is_err_and(service_off) {
            self.set_service_off(true);
        }
    }

    pub async fn refresh_cloud_sync(&self) {
        let Some(engine) = cloud_engine() else { return };
        let Ok(state) = launcher::state() else { return };
        let mut fresh = off_ui(async move {
            match sync::current_account(&state).await {
                Ok(account) => match engine.statuses(&account).await {
                    Ok(statuses) => CloudSyncState {
                        signed_in: true,
                        service_off: false,
                        statuses,
                    },
                    Err(err) => {
                        tracing::warn!(error = %err, "could not read the cloud sync state");
                        report_unreadable(&state, &err);
                        CloudSyncState {
                            signed_in: true,
                            service_off: false,
                            statuses: HashMap::new(),
                        }
                    }
                },
                Err(_) => CloudSyncState::default(),
            }
        })
        .await;
        fresh.service_off = fresh.signed_in && self.station.peek().cloud_sync.service_off;
        let mut guard = self.station.clone().write_channel(AppChannel::CloudSync);
        if guard.cloud_sync != fresh {
            guard.cloud_sync = fresh;
        }
    }

    async fn full_cloud_sync(&self) {
        let Some(engine) = cloud_engine() else { return };
        let Ok(state) = launcher::state() else { return };
        self.refresh_cloud_sync().await;
        if !self.cloud_sync_on() {
            return;
        }
        let report = off_ui(async move {
            let account = sync::current_account(&state).await?;
            engine.sync_all(&state, &account).await
        })
        .await;
        match &report {
            Ok(_) => self.set_service_off(false),
            Err(_) => self.note_service_off(&report),
        }
        self.refresh_cloud_sync().await;
        match report {
            Ok(report) => self.report_full_sync(report).await,
            Err(err) if quiet(&err) => {}
            Err(err) => {
                tracing::warn!(error = %err, "cloud sync did not finish");
                if let (LauncherError::SyncError(err), Ok(state)) = (&err, launcher::state()) {
                    report_unreadable(&state, err);
                }
            }
        }
    }

    async fn report_full_sync(&self, report: SyncReport) {
        let Ok(state) = launcher::state() else { return };
        if !report.created.is_empty()
            || !report.pulled.is_empty()
            || !report.replaced.is_empty()
            || !report.failed.is_empty()
        {
            crate::hooks::invalidate_cluster_queries().await;
            crate::hooks::invalidate_cluster_content_queries().await;
        }
        let names = async |ids: &[ClusterId]| {
            let mut names = Vec::new();
            for id in ids {
                if let Ok(cluster) = state.clusters.get(*id).await {
                    names.push(cluster.name);
                }
            }
            names
        };

        let created = names(&report.created).await;
        if !created.is_empty() {
            self.notify(t("oneclient.actions.cloud_sync.added.title"))
                .body(tf(
                    "oneclient.actions.cloud_sync.added.body",
                    &[&listed(created.into_iter())],
                ))
                .send();
        }
        let conflicts = names(&report.conflicts).await;
        if !conflicts.is_empty() {
            self.notify(t("oneclient.actions.cloud_sync.conflict.title"))
                .body(tf(
                    "oneclient.actions.cloud_sync.conflict.body",
                    &[&listed(conflicts.into_iter())],
                ))
                .error()
                .send();
        }
        let interrupted = names(&report.interrupted).await;
        if !interrupted.is_empty() {
            self.report_interrupted(&listed(interrupted.into_iter()));
        }
        let removed = names(&report.removed).await;
        if !removed.is_empty() {
            self.notify(t("oneclient.actions.cloud_sync.removed.title"))
                .body(tf(
                    "oneclient.actions.cloud_sync.removed.body",
                    &[&listed(removed.into_iter())],
                ))
                .send();
        }
        for (old, new) in report.replaced {
            self.report_replaced(&state, old, new).await;
        }
        if !report.failed.is_empty() {
            tracing::warn!(failed = ?report.failed, "some instances could not sync");
            self.notify(t("oneclient.actions.cloud_sync.some_failed"))
                .body(
                    report
                        .failed
                        .iter()
                        .map(|(_, message)| message.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
                .error()
                .send();
        }
    }

    async fn report_replaced(&self, state: &LauncherState, old: ClusterId, new: ClusterId) {
        let name = state
            .clusters
            .get(new)
            .await
            .map(|cluster| cluster.name)
            .unwrap_or_else(|_| t("oneclient.actions.cloud_sync.replaced.unknown_new").into());
        let old_name = state
            .clusters
            .get(old)
            .await
            .map(|cluster| cluster.name)
            .unwrap_or_else(|_| t("oneclient.actions.cloud_sync.replaced.unknown_old").into());
        self.notify(t("oneclient.actions.cloud_sync.replaced.title"))
            .body(tf(
                "oneclient.actions.cloud_sync.replaced.body",
                &[&name, &old_name],
            ))
            .send();
    }

    async fn sync_cloud_cluster(&self, cluster_id: ClusterId) {
        let Ok(state) = launcher::state() else { return };
        if state.games.is_active(cluster_id)
            || super::modpack_job_running(cluster_id)
            || oneclient_core::clusters::is_resetting(cluster_id)
        {
            return;
        }
        let Ok(engine) = engine_or_err() else { return };
        self.set_cloud_status(cluster_id, SyncStatus::Syncing);
        let outcome = off_ui({
            let state = state.clone();
            async move {
                let account = sync::current_account(&state).await?;
                engine.sync_cluster(&state, &account, cluster_id).await
            }
        })
        .await;
        self.finish_cloud_sync(&state, cluster_id, outcome).await;
    }

    pub fn set_sync_left_out(&self, cluster_id: ClusterId, left_out: BTreeSet<String>) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let engine = match engine_or_err() {
                Ok(engine) => engine,
                Err(err) => {
                    actions.report_cloud_failure(&err.to_string());
                    return;
                }
            };
            actions.set_cloud_status(cluster_id, SyncStatus::Syncing);
            let outcome = off_ui({
                let state = state.clone();
                async move {
                    let account = sync::current_account(&state).await?;
                    engine
                        .set_left_out(&state, &account, cluster_id, left_out)
                        .await
                }
            })
            .await;
            actions.finish_cloud_sync(&state, cluster_id, outcome).await;
        });
    }

    async fn finish_cloud_sync(
        &self,
        state: &LauncherState,
        cluster_id: ClusterId,
        outcome: LauncherResult<SyncOutcome>,
    ) {
        self.note_service_off(&outcome);
        self.refresh_cloud_sync().await;
        let name = state
            .clusters
            .get(cluster_id)
            .await
            .map(|cluster| cluster.name)
            .unwrap_or_else(|_| t("oneclient.actions.cloud_sync.this_instance").into());
        match outcome {
            Ok(SyncOutcome::Pulled { .. } | SyncOutcome::Copied { .. }) => {
                crate::hooks::invalidate_cluster_queries().await;
                crate::hooks::invalidate_cluster_content_queries().await;
            }
            Ok(SyncOutcome::Replaced {
                old_cluster_id,
                cluster_id,
            }) => {
                crate::hooks::invalidate_cluster_queries().await;
                self.report_replaced(state, old_cluster_id, cluster_id)
                    .await;
            }
            Ok(SyncOutcome::Conflict {
                interrupted: true, ..
            }) => self.report_interrupted(&name),
            Ok(SyncOutcome::Conflict { .. }) => {
                self.notify(t("oneclient.actions.cloud_sync.conflict.title"))
                    .body(tf("oneclient.actions.cloud_sync.conflict.one", &[&name]))
                    .error()
                    .send();
            }
            Ok(SyncOutcome::RemovedFromCloud) => {
                self.notify(t("oneclient.actions.cloud_sync.removed.title"))
                    .body(tf("oneclient.actions.cloud_sync.removed.body", &[&name]))
                    .send();
            }
            Ok(SyncOutcome::Unchanged | SyncOutcome::Pushed { .. } | SyncOutcome::Deferred) => {}
            Err(err @ LauncherError::SharingError(SharingError::Incomplete(_))) => {
                crate::hooks::invalidate_cluster_queries().await;
                self.notify(tf("oneclient.actions.cloud_sync.incomplete", &[&name]))
                    .body(err.to_string())
                    .error()
                    .send();
            }
            Err(err) if quiet(&err) => {}
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "cloud sync failed");
            }
        }
    }

    pub fn set_cloud_sync(&self, cluster_id: ClusterId, enabled: bool) {
        if enabled {
            self.edit_settings(|settings| settings.cloud_sync = Some(true));
        }
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let engine = match engine_or_err() {
                Ok(engine) => engine,
                Err(err) => {
                    actions.report_cloud_failure(&err.to_string());
                    return;
                }
            };
            if enabled {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::CloudSync)
                    .cloud_sync
                    .statuses
                    .insert(cluster_id, SyncStatus::Syncing);
            }
            let done = off_ui({
                let state = state.clone();
                async move {
                    let account = sync::current_account(&state).await?;
                    if enabled {
                        engine.enable(&state, &account, cluster_id).await.map(Some)
                    } else {
                        engine.disable(&account, cluster_id).await.map(|()| None)
                    }
                }
            })
            .await;
            actions.note_service_off(&done);
            actions.refresh_cloud_sync().await;
            match done {
                Ok(Some(outcome)) => {
                    actions
                        .finish_cloud_sync(&state, cluster_id, Ok(outcome))
                        .await
                }
                Ok(None) => {}
                Err(err) if service_off(&err) => {}
                Err(err) => actions.report_cloud_failure(&err.to_string()),
            }
        });
    }

    pub fn sync_cluster_now(&self, cluster_id: ClusterId) {
        let actions = self.clone();
        spawn_global(async move { actions.sync_cloud_cluster(cluster_id).await });
    }

    pub fn resolve_cloud_conflict(&self, cluster_id: ClusterId, name: String) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let Ok(engine) = engine_or_err() else { return };
            let interrupted = matches!(
                actions.cloud_status(cluster_id),
                Some(SyncStatus::Conflict {
                    interrupted: true,
                    ..
                })
            );
            let prompt = conflict_prompt(&name, interrupted);
            let resolution = match actions.events().ask(prompt).await {
                Ok(Some(chosen)) => chosen.value,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(cluster_id, "conflict prompt failed: {err:#}");
                    return;
                }
            };
            if state.games.is_active(cluster_id) {
                actions.report_cloud_failure(t("oneclient.actions.cloud_sync.close_game_first"));
                return;
            }
            actions
                .station
                .clone()
                .write_channel(AppChannel::CloudSync)
                .cloud_sync
                .statuses
                .insert(cluster_id, SyncStatus::Syncing);
            let outcome = off_ui({
                let state = state.clone();
                async move {
                    let account = sync::current_account(&state).await?;
                    engine
                        .resolve(&state, &account, cluster_id, resolution)
                        .await
                }
            })
            .await;
            if let Err(err) = &outcome {
                actions.report_cloud_failure(&err.to_string());
            }
            if let Ok(SyncOutcome::Copied { .. }) = &outcome {
                actions
                    .notify(t("oneclient.actions.cloud_sync.kept_both.title"))
                    .body(tf("oneclient.actions.cloud_sync.kept_both.body", &[&name]))
                    .send();
            }
            actions.finish_cloud_sync(&state, cluster_id, outcome).await;
        });
    }

    pub(crate) async fn sync_before_launch(
        &self,
        state: &Arc<LauncherState>,
        cluster_id: ClusterId,
    ) -> Option<OwnedMutexGuard<()>> {
        self.cloud_status(cluster_id)?;
        let engine = engine_or_err().ok()?;
        self.set_cloud_status(cluster_id, SyncStatus::Syncing);
        let deadline = Instant::now() + BEFORE_LAUNCH_LIMIT;
        let work = tokio::spawn({
            let state = state.clone();
            let engine = engine.clone();
            async move {
                let account = sync::current_account(&state).await?;
                engine
                    .sync_cluster_by(&state, &account, cluster_id, deadline)
                    .await
            }
        });
        let outcome = match tokio::time::timeout_at(deadline, work).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(err)) => std::panic::resume_unwind(err.into_panic()),
            Err(_) => {
                tracing::warn!(
                    cluster_id,
                    "cloud sync took too long before launch; launching the local copy"
                );
                Err(SyncError::Unavailable("it took too long".into()).into())
            }
        };
        let hold = engine.hold(cluster_id).await;
        if let Ok(SyncOutcome::Conflict { interrupted, .. }) = &outcome {
            self.notify(t("oneclient.actions.cloud_sync.launch_local.title"))
                .body(if *interrupted {
                    t("oneclient.actions.cloud_sync.launch_local.interrupted")
                } else {
                    t("oneclient.actions.cloud_sync.launch_local.body")
                })
                .send();
            self.refresh_cloud_sync().await;
        } else {
            self.finish_cloud_sync(state, cluster_id, outcome).await;
        }
        Some(hold)
    }

    fn report_interrupted(&self, names: &str) {
        self.notify(t("oneclient.actions.cloud_sync.interrupted.title"))
            .body(tf(
                "oneclient.actions.cloud_sync.interrupted.body",
                &[&names],
            ))
            .error()
            .send();
    }

    fn report_cloud_failure(&self, message: &str) {
        self.notify(t("oneclient.actions.cloud_sync.failed"))
            .body(message.to_string())
            .error()
            .send();
    }
}

fn conflict_prompt(name: &str, interrupted: bool) -> Prompt<Resolution> {
    let local = (
        "cloud_sync.keep_local",
        t("oneclient.actions.cloud_sync.prompt.keep_local"),
        Resolution::KeepLocal,
    );
    let cloud = (
        "cloud_sync.keep_cloud",
        t("oneclient.actions.cloud_sync.prompt.keep_cloud"),
        Resolution::KeepCloud,
    );
    let (title, body, first, second) = if interrupted {
        (
            tf("oneclient.actions.cloud_sync.interrupted.prompt.title", &[&name]),
            t("oneclient.actions.cloud_sync.interrupted.prompt.body"),
            cloud,
            local,
        )
    } else {
        (
            tf("oneclient.actions.cloud_sync.prompt.title", &[&name]),
            t("oneclient.actions.cloud_sync.prompt.body"),
            local,
            cloud,
        )
    };
    Prompt::new(title, body)
        .option(Choice::primary(first.0, first.1), first.2)
        .option(Choice::new(second.0, second.1), second.2)
        .option(
            Choice::new(
                "cloud_sync.keep_both",
                t("oneclient.actions.cloud_sync.prompt.keep_both"),
            ),
            Resolution::KeepBoth,
        )
        .dismiss(t("oneclient.actions.cloud_sync.prompt.later"))
}
