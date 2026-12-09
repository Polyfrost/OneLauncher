//! Core operations go onto freya's UI-thread executor radio state is `!Send`
//!
//! Always `spawn_global` never `spawn` Freya's `spawn` cancels the task when
//! the calling component unmounts this work is app-scoped not component-scoped

mod cloud_sync;
pub use cloud_sync::{
    CloudSignal, cloud_engine, cloud_sync_signal, forget_deleted_cluster, load_sync_left_out,
};
mod external_import;
pub use external_import::{AlternativePick, ExternalImportJob};
mod modpacks;

pub(crate) use crate::utils::listed;
pub(crate) use modpacks::modpack_job_in_shared_dir;
pub use modpacks::{modpack_job_running, remember_reviewed_pack};
mod release_migration;
mod share;
pub use share::{
    add_collaborator, exporting, load_collaborators, load_embedded_files, load_is_shared,
    load_owner_check, load_setting_files, measure_share, remove_collaborator,
};

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use freya::prelude::spawn_global;
use freya::query::QueriesStorage;
use freya::radio::RadioStation;
use oneclient_cluster::profiles::list_named_profiles;
use oneclient_cluster::{
    Cluster, ClusterStage, GameSettingsProfile, PackageUpdateMode, ProfileUpdate,
};
use oneclient_common::domain::{ContentType, GraphicsBackend, ProviderId};
use oneclient_content::packages::{LiveSync, LocalImportReport};
use oneclient_core::BUNDLE_APPLY_BUDGET;
use oneclient_core::relocate::RelocationPlan;
use oneclient_core::settings::LauncherSettings;
use oneclient_core::settings::store::{save_current_settings_and_apply, save_global_profile};
use oneclient_db::models::ClusterId;
use oneclient_events::{Answer, Level};
use tokio::sync::mpsc;

use crate::components::IconType;
use crate::hooks::{GraphicsBackendQuery, PackageUpdatesQuery};
use crate::i18n::{t, tf};
use crate::install::IncompatibleMode;
use crate::launcher::off_ui;
use crate::notifications::{
    BundleChoices, ClusterUpdateSummary, NotificationAction, NotificationSpec, OptionalModRef,
    OptionalModsGroup, OptionalModsOutcome, PackageUpdateGroup, PendingPrompt,
};
use crate::state::{
    AppChannel, AppState, AsyncStatus, FlaggedInstallPrompt, IncompatibleInstallPrompt,
    MissingModInstall, PackageInstallKey, RelocationState,
};
use crate::{invalidate_java_queries, launcher};

pub static COPIES_REQUEST: Mutex<Option<(i64, Vec<String>)>> = Mutex::new(None);

/// Over-disabling is the cheaper mistake a dead button beats a second game
const LAUNCH_HOLD: Duration = Duration::from_secs(2);

/// Mirrors `oneclient_net`'s reachability probe not reqwest's per-request
/// timeouts which are minutes long This sits between Play and the game
const UPDATE_CHECK_BUDGET: Duration = Duration::from_secs(8);
const BUNDLE_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);
const BUNDLE_SYNC_BUDGET: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct BundleCheckLog {
    checked_at: HashMap<ClusterId, Instant>,
}

impl BundleCheckLog {
    fn due(&self, cluster_id: ClusterId, now: Instant) -> bool {
        self.checked_at
            .get(&cluster_id)
            .is_none_or(|last| now.duration_since(*last) >= BUNDLE_CHECK_INTERVAL)
    }

    fn record(&mut self, cluster_id: ClusterId, now: Instant) {
        self.checked_at.insert(cluster_id, now);
    }
}

#[derive(Debug, Clone, PartialEq)]
enum LaunchUpdatePlan {
    Nothing,
    Apply(Vec<oneclient_core::BrowserPackageUpdate>),
    Prompt(Vec<oneclient_core::BrowserPackageUpdate>),
}

/// Kept pure and separate from the work it describes so the three-way mode is
/// testable without a launcher database or provider
///
/// `pending` has already had declined versions filtered out by
/// `BrowserUpdateCheck::pending`
fn plan_launch_updates(
    mode: PackageUpdateMode,
    pending: Vec<oneclient_core::BrowserPackageUpdate>,
) -> LaunchUpdatePlan {
    if pending.is_empty() {
        return LaunchUpdatePlan::Nothing;
    }

    match mode {
        // The cache was already written skipping only affects what is shown
        PackageUpdateMode::Skip => LaunchUpdatePlan::Nothing,
        PackageUpdateMode::Automatic => LaunchUpdatePlan::Apply(pending),
        PackageUpdateMode::Prompt => LaunchUpdatePlan::Prompt(pending),
    }
}

/// Names the clusters that pinned `java_path` to this runtime by hand
fn clusters_pinned_to_java(
    profiles: &[GameSettingsProfile],
    clusters: &[Cluster],
    absolute_path: &str,
) -> Vec<String> {
    clusters
        .iter()
        .filter(|cluster| {
            cluster.setting_profile_name.as_deref().is_some_and(|name| {
                profiles.iter().any(|profile| {
                    profile.name == name && profile.java_path.as_deref() == Some(absolute_path)
                })
            })
        })
        .map(crate::utils::instance_display_name)
        .collect()
}

/// The pump alone owns the toast timers so adding or removing a toast has to
/// tell it to re-arm hover-pause is a timer property not component state
#[derive(Debug, Clone, PartialEq)]
pub enum PumpSignal {
    Reconcile,
    PauseToasts,
    ResumeToasts,
    Chat(super::chat::ChatJob),
    JoinInvite(i32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackageCheck {
    pub hash: String,
    pub name: String,
    pub modpack: Option<String>,
}

#[derive(Clone)]
pub struct Actions {
    station: RadioStation<AppState, AppChannel>,
    pump: mpsc::UnboundedSender<PumpSignal>,
    events: oneclient_events::EventBus,
    bundle_checks: Arc<Mutex<BundleCheckLog>>,
}

impl Actions {
    #[must_use]
    pub fn station(&self) -> RadioStation<AppState, AppChannel> {
        self.station
    }

    /// A channel handle, so a clone still feeds the pump set up at launch
    #[must_use]
    pub fn events(&self) -> oneclient_events::EventBus {
        self.events.clone()
    }

    #[must_use]
    pub fn new(
        station: RadioStation<AppState, AppChannel>,
        pump: mpsc::UnboundedSender<PumpSignal>,
        events: oneclient_events::EventBus,
    ) -> Self {
        Self {
            station,
            pump,
            events,
            bundle_checks: Arc::new(Mutex::new(BundleCheckLog::default())),
        }
    }

    pub(super) fn nudge(&self, signal: PumpSignal) {
        let _ = self.pump.send(signal);
    }

    fn bundle_check_due(&self, cluster_id: ClusterId) -> bool {
        self.bundle_checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .due(cluster_id, Instant::now())
    }

    fn record_bundle_checks(&self, cluster_ids: impl IntoIterator<Item = ClusterId>) {
        let now = Instant::now();
        let mut log = self
            .bundle_checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for cluster_id in cluster_ids {
            log.record(cluster_id, now);
        }
    }

    fn with_engine(&self, mutate: impl FnOnce(&mut AppState)) {
        {
            let mut guard = self
                .station
                .clone()
                .write_channel(AppChannel::Notifications);
            mutate(&mut guard);
        }
        self.nudge(PumpSignal::Reconcile);
    }

    fn set_settings_error(&self, error: Option<String>) {
        self.station
            .clone()
            .write_channel(AppChannel::Settings)
            .settings
            .error = error;
    }

    pub fn reload_settings(&self) {
        let station = self.station;
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            {
                let mut guard = station.clone().write_channel(AppChannel::Settings);
                guard.settings.status = AsyncStatus::Loading;
                guard.settings.error = None;
            }

            let loaded =
                oneclient_core::settings::store::load_settings(Some(&state.services.events)).await;
            let discord_enabled = loaded.discord_enabled;
            *state.settings.write() = loaded.clone();
            state.discord.set_enabled(discord_enabled);

            let mut guard = station.clone().write_channel(AppChannel::Settings);
            guard.settings.settings = loaded;
            guard.settings.status = AsyncStatus::Ready;
            guard.settings.error = None;
        });
    }

    pub fn save_settings(&self) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            {
                let mut guard = actions.station.clone().write_channel(AppChannel::Settings);
                guard.settings.saving = true;
                guard.settings.error = None;
            }

            let result = save_current_settings_and_apply(&state.services, &state.settings).await;

            let mut guard = actions.station.clone().write_channel(AppChannel::Settings);
            guard.settings.error = result.err().map(|err| err.to_string());
            guard.settings.saving = false;
            guard.settings.status = AsyncStatus::Ready;
        });
    }

    fn mutate_settings(
        &self,
        mutate: impl FnOnce(&mut LauncherSettings),
    ) -> Option<LauncherSettings> {
        let state = launcher::state().ok()?;
        let updated = {
            let mut lock = state.settings.write();
            mutate(&mut lock);
            lock.clone()
        };

        let mut guard = self.station.clone().write_channel(AppChannel::Settings);
        guard.settings.settings = updated.clone();
        guard.settings.status = AsyncStatus::Ready;
        Some(updated)
    }

    fn persist(&self) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) =
                save_current_settings_and_apply(&state.services, &state.settings).await
            {
                actions.set_settings_error(Some(err.to_string()));
            }
        });
    }

    pub fn refresh_settings_from_core(&self) {
        self.mutate_settings(|_| {});
    }

    pub fn edit_settings(&self, edit: impl FnOnce(&mut LauncherSettings)) {
        let Some(updated) = self.mutate_settings(edit) else {
            return;
        };
        if let Ok(state) = launcher::state() {
            state.discord.set_enabled(updated.discord_enabled);
        }
        self.persist();
    }

    /// Applies the net config before resyncing so the sync fetches the new channel
    pub fn set_nightly_bundles(&self, enabled: bool) {
        if self.mutate_settings(|s| s.nightly_bundles = enabled).is_none() {
            return;
        }
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) =
                save_current_settings_and_apply(&state.services, &state.settings).await
            {
                actions.set_settings_error(Some(err.to_string()));
                return;
            }
            actions.sync_bundles();
        });
    }

    /// Not persisted the next real save carries the seen versions along
    pub fn record_seen_version(&self, version: impl Into<String>) {
        let version = version.into();
        self.mutate_settings(|settings| {
            if !settings.seen_versions.iter().any(|v| v == &version) {
                settings.seen_versions.push(version);
            }
        });
    }

    pub fn set_seen_changelog_version(&self, version: impl Into<String>) {
        let version = version.into();
        let mut changed = false;
        let updated = self.mutate_settings(|settings| {
            if settings.seen_changelog_version.as_deref() != Some(version.as_str()) {
                settings.seen_changelog_version = Some(version);
                changed = true;
            }
        });

        if changed && updated.is_some() {
            self.persist();
        }
    }

    pub fn acknowledge_disable_warnings(&self, package_ids: &[String]) {
        if package_ids.is_empty() {
            return;
        }
        let mut changed = false;
        let updated = self.mutate_settings(|settings| {
            for id in package_ids {
                if !settings.acknowledged_disable_warnings.contains(id) {
                    settings.acknowledged_disable_warnings.push(id.clone());
                    changed = true;
                }
            }
        });

        if changed && updated.is_some() {
            self.persist();
        }
    }

    pub fn mark_onboarding_seen(&self) {
        if self
            .mutate_settings(|settings| settings.seen_onboarding = true)
            .is_some()
        {
            self.persist();
        }
    }

    pub fn skip_microsoft_java(&self) {
        if self
            .mutate_settings(|settings| settings.skip_microsoft_java = true)
            .is_some()
        {
            self.persist();
        }
    }

    pub fn reset_onboarding(&self) {
        if self
            .mutate_settings(|settings| {
                settings.seen_onboarding = false;
                settings.accepted_tos_version = 0;
                settings.accepted_privacy_version = 0;
                settings.seen_versions.clear();
            })
            .is_some()
        {
            self.persist();
        }
    }

    pub fn accept_tos(&self, terms_version: u32, privacy_version: u32) {
        let mut was_declined = false;

        if self
            .mutate_settings(|settings| {
                was_declined = settings.declined_tos;
                settings.accepted_tos_version = terms_version;
                settings.accepted_privacy_version = privacy_version;
                settings.declined_tos = false;
            })
            .is_none()
        {
            return;
        }

        self.persist();

        if was_declined {
            self.notify(t("oneclient.actions.tos_accepted.title"))
                .body(t("oneclient.actions.tos_accepted.body"))
                .icon(IconType::RefreshCw01)
                .send();
        }
    }

    pub fn decline_tos(&self) {
        oneclient_common::consent::decline();
        crate::view::chat::close_chat_window();
        {
            let mut guard = self.station.clone().write_channel(AppChannel::Social);
            guard.social_open = false;
            guard.social_popped_notice = false;
        }

        if self
            .mutate_settings(|settings| {
                settings.declined_tos = true;
                settings.accepted_tos_version = 0;
                settings.accepted_privacy_version = 0;
            })
            .is_some()
        {
            self.persist();
        }
    }

    pub fn save_global_profile(&self, profile: GameSettingsProfile) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) = save_global_profile(&state.settings, profile).await {
                tracing::error!("failed to save the global profile: {err:#}");
                return;
            }
            actions.mutate_settings(|_| {});
            super::invalidate_profile_queries().await;
        });
    }

    pub fn update_global_profile(&self, update: ProfileUpdate) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let mut global = state.settings.read().global_game_settings.clone();
            update.apply(&mut global);
            if let Err(err) = save_global_profile(&state.settings, global).await {
                tracing::error!("failed to update the global profile: {err:#}");
                return;
            }
            actions.mutate_settings(|_| {});
            super::invalidate_profile_queries().await;
        });
    }

    pub fn create_settings_profile(&self, name: impl Into<String>) {
        let name = name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let global = state.settings.read().global_game_settings.clone();
            match oneclient_cluster::profiles::create_settings_profile(
                &state.services.db,
                &global,
                &name,
            )
            .await
            {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to create settings profile: {err:#}"),
            }
        });
    }

    pub fn create_profile_from_global(
        &self,
        name: impl Into<String>,
        mem_max: Option<u32>,
        force_fullscreen: Option<bool>,
    ) {
        let name = name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let global = state.settings.read().global_game_settings.clone();
            match oneclient_cluster::profiles::create_profile_from_global(
                &state.services.db,
                &global,
                &name,
                mem_max,
                force_fullscreen,
            )
            .await
            {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to create profile: {err:#}"),
            }
        });
    }

    pub fn upsert_named_profile(&self, profile: GameSettingsProfile) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match oneclient_cluster::profiles::upsert_named_profile(&state.services.db, &profile)
                .await
            {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to save profile: {err:#}"),
            }
        });
    }

    pub fn update_named_profile(&self, name: impl Into<String>, update: ProfileUpdate) {
        let name = name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match oneclient_cluster::profiles::update_named_profile(
                &state.services.db,
                &name,
                update,
            )
            .await
            {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to update profile: {err:#}"),
            }
        });
    }

    pub fn delete_named_profile(&self, name: impl Into<String>) {
        let name = name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match oneclient_cluster::profiles::delete_named_profile(&state.services.db, &name).await
            {
                Ok(()) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to delete profile: {err:#}"),
            }
        });
    }

    pub fn update_cluster_profile(&self, cluster_id: ClusterId, update: ProfileUpdate) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match state.clusters.update_profile(cluster_id, update).await {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to update cluster profile: {err:#}"),
            }
        });
    }

    pub fn set_graphics_backend(&self, game_dir: PathBuf, backend: GraphicsBackend) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match oneclient_core::game::write_graphics_backend(&game_dir, backend).await {
                Ok(()) => QueriesStorage::<GraphicsBackendQuery>::invalidate_all().await,
                Err(err) => state
                    .services
                    .events
                    .notify(t("oneclient.actions.graphics_backend_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn save_game_options(&self, game_dir: PathBuf, edits: HashMap<String, String>) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            match oneclient_core::game::write_options(&state, &game_dir, &edits).await {
                Ok(()) => QueriesStorage::<GraphicsBackendQuery>::invalidate_all().await,
                Err(err) => state
                    .services
                    .events
                    .notify(t("oneclient.actions.game_options_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn export_game_options(&self, game_dir: PathBuf, edits: HashMap<String, String>) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(t("oneclient.clusters.export.save_file_ellipsis"))
                .set_file_name("options.txt")
                .add_filter("TXT", &["txt"])
                .save_file()
                .await
            else {
                return;
            };
            if let Err(err) =
                oneclient_core::game::export_options(&game_dir, &edits, file.path()).await
            {
                state
                    .services
                    .events
                    .notify(t("oneclient.actions.game_options_failed"))
                    .body(err.to_string())
                    .error()
                    .send();
            }
        });
    }

    pub fn create_and_assign_cluster_profile(
        &self,
        cluster_id: ClusterId,
        profile_name: impl Into<String>,
    ) {
        let profile_name = profile_name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let global = state.settings.read().global_game_settings.clone();
            match state
                .clusters
                .create_and_assign_profile(&global, cluster_id, &profile_name)
                .await
            {
                Ok(_) => super::invalidate_profile_queries().await,
                Err(err) => tracing::error!("failed to assign cluster profile: {err:#}"),
            }
        });
    }

    pub fn set_cluster_loader_version(&self, cluster_id: ClusterId, version: impl Into<String>) {
        let version = version.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) =
                oneclient_core::clusters::set_loader_version(&state, cluster_id, version).await
            {
                tracing::error!("failed to set loader version: {err:#}");
                return;
            }
            // Best effort on failure the cluster just will not re-download
            let _ = state
                .clusters
                .set_stage(cluster_id, ClusterStage::NotReady)
                .await;
            super::invalidate_cluster_queries().await;
        });
    }

    pub fn import_launcher(
        &self,
        source: oneclient_core::MigrationSource,
        folder_name: impl Into<String>,
        target: oneclient_core::ImportTarget,
    ) {
        let folder_name = folder_name.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            match off_ui({
                let state = state.clone();
                async move {
                    oneclient_core::import_migration_game_dir(&state, source, &folder_name, target)
                        .await
                }
            })
            .await
            {
                Ok(()) => {
                    events
                        .notify(t("oneclient.actions.migration_import.title"))
                        .body(tf(
                            "oneclient.actions.migration_import.body",
                            &[&source.display_name()],
                        ))
                        .send();
                    events.signal(oneclient_events::Signal::ClustersChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.import_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn install_java_runtime(&self, vendor: oneclient_java::JavaVendor, major: u32) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            match off_ui({
                let state = state.clone();
                async move { state.java.install_runtime_from(&vendor, major).await }
            })
            .await
            {
                Ok(_) => {
                    events.signal(oneclient_events::Signal::JavaChanged);
                    invalidate_java_queries().await
                }
                Err(err) => events
                    .notify(t("oneclient.actions.java.install_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn add_custom_java_runtime(&self, path: PathBuf) {
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            match state.java.add_custom_runtime(path).await {
                Ok(runtime) => {
                    events
                        .notify(t("oneclient.actions.java.added.title"))
                        .body(tf(
                            "oneclient.actions.java.added.body",
                            &[&runtime.major, &runtime.vendor],
                        ))
                        .send();
                    events.signal(oneclient_events::Signal::JavaChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.java.add_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn remove_java_runtime(&self, path: impl Into<String>) {
        let path = path.into();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();

            // Checks if the jdk is pinned to the cluster
            match (
                list_named_profiles(&state.services.db).await,
                state.clusters.list().await,
            ) {
                (Ok(profiles), Ok(clusters)) => {
                    let pinned = clusters_pinned_to_java(&profiles, &clusters, &path);
                    if !pinned.is_empty() {
                        events
                            .notify(t("oneclient.actions.java.remove_blocked.title"))
                            .body(tf(
                                "oneclient.actions.java.remove_blocked.body",
                                &[&pinned.join(", ")],
                            ))
                            .error()
                            .send();
                        return;
                    }
                }
                (Err(err), _) | (_, Err(err)) => {
                    tracing::error!("could not check whether the java runtime is in use: {err:#}");
                }
            }

            match state.java.remove_runtime(&path).await {
                Ok(()) => super::invalidate_java_queries().await,
                Err(err) => tracing::error!("failed to remove java runtime: {err:#}"),
            }
        });
    }

    pub fn toggle_notification_center(&self) {
        self.with_engine(|state| {
            state.center_open = state
                .notifications
                .toggle_center(&mut state.inbox, state.center_open);
        });
    }

    pub fn toggle_account_switcher(&self) {
        let open = self.station.peek().account_switcher_open;
        self.station
            .clone()
            .write_channel(AppChannel::AccountSwitcher)
            .account_switcher_open = !open;
    }

    pub fn open_account_switcher(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::AccountSwitcher)
            .account_switcher_open = true;
    }

    pub fn close_account_switcher(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::AccountSwitcher)
            .account_switcher_open = false;
    }

    pub fn toggle_control_center(&self) {
        let open = self.station.peek().control_center_open;
        self.station
            .clone()
            .write_channel(AppChannel::ControlCenter)
            .control_center_open = !open;
    }

    pub fn open_control_center(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::ControlCenter)
            .control_center_open = true;
    }

    pub fn close_control_center(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::ControlCenter)
            .control_center_open = false;
    }

    pub fn toggle_social(&self) {
        let open = self.station.peek().social_open;
        let mut guard = self.station.clone().write_channel(AppChannel::Social);
        guard.social_open = !open;
        guard.social_popped_notice = false;
    }

    pub fn close_social(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Social)
            .social_open = false;
    }

    pub fn pop_out_social(&self) {
        {
            let mut guard = self.station.clone().write_channel(AppChannel::Social);
            guard.social_open = false;
            guard.social_popped_notice = true;
        }
        crate::view::chat::open_chat_window();
    }

    pub fn dock_social(&self) {
        crate::view::chat::close_chat_window();
        let mut guard = self.station.clone().write_channel(AppChannel::Social);
        guard.social_open = true;
        guard.social_popped_notice = false;
    }

    pub fn dismiss_social_notice(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Social)
            .social_popped_notice = false;
    }

    pub fn close_notification_center(&self) {
        self.with_engine(|state| state.center_open = false);
    }

    pub fn clear_notification_inbox(&self) {
        self.with_engine(|state| {
            state.notifications.clear_inbox(&mut state.inbox);
        });
    }

    pub fn clear_chat_notices(&self) {
        self.with_engine(|state| {
            state.notifications.clear_chat_notices(&mut state.inbox);
        });
    }

    pub fn dismiss_toast(&self, entry_id: u64) {
        self.with_engine(|state| {
            state
                .notifications
                .dismiss_toast(&mut state.inbox, entry_id)
        });
    }

    pub fn mark_notification_read(&self, entry_id: u64) {
        self.with_engine(|state| state.notifications.mark_read(&mut state.inbox, entry_id));
    }

    pub fn dismiss_notification(&self, entry_id: u64) {
        self.with_engine(|state| {
            state
                .notifications
                .dismiss_notification(&mut state.inbox, entry_id);
        });
    }

    pub fn open_cluster_update(&self, summaries: Vec<ClusterUpdateSummary>, from_toast: bool) {
        self.with_engine(|state| {
            state.notifications.open_cluster_update(summaries, from_toast);
            state.center_open = false;
        });
    }

    pub fn close_cluster_update(&self) {
        self.with_engine(|state| state.notifications.close_cluster_update());
    }

    pub fn open_optional_mods(
        &self,
        groups: Vec<OptionalModsGroup>,
        done: Option<tokio::sync::oneshot::Sender<OptionalModsOutcome>>,
    ) {
        self.with_engine(move |state| state.notifications.open_optional_mods(groups, done));
    }

    pub fn close_bundle_choices(&self, chosen: Option<std::collections::HashSet<String>>) {
        self.with_engine(move |state| state.notifications.finish_bundle_choices(chosen));
    }

    pub fn close_optional_mods(&self, outcome: OptionalModsOutcome) {
        self.with_engine(move |state| state.notifications.finish_optional_mods(outcome));
    }

    pub fn record_skipped_optional_mods(&self, mods: Vec<(ClusterId, OptionalModRef)>) {
        if mods.is_empty() {
            return;
        }

        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            let content = state.services.content();

            for (cluster_id, package_ids) in group_by_cluster(&mods) {
                if let Err(err) =
                    oneclient_core::skip_optional_mods(cluster_id, &package_ids, &content).await
                {
                    tracing::warn!(
                        cluster_id,
                        error = %err,
                        "failed to record skipped optional mods, they will come back as new"
                    );
                }
            }
        });
    }

    /// Holds the launch until the mods are actually on disk Minecraft reads
    /// `mods/` once at startup, so finishing after the process starts is useless
    pub fn enable_optional_mods(&self, mods: Vec<(ClusterId, OptionalModRef)>) {
        if mods.is_empty() {
            self.close_optional_mods(OptionalModsOutcome::Launch);
            return;
        }

        // Off screen straight away, but the launch keeps waiting until the
        // install below is done, so the pause needs a progress notification of
        // its own the same way `apply_updates_for_launch` gives one
        self.with_engine(|state| state.notifications.hide_optional_mods());
        let actions = self.clone();

        spawn_global(async move {
            let Ok(state) = launcher::state() else {
                actions.close_optional_mods(OptionalModsOutcome::Launch);
                return;
            };
            let events = state.services.events.clone();
            let (installed, failed) = off_ui(async move {
                let content = state.services.content();
                let session = oneclient_events::GroupedProgressSession::start(
                    &state.services.events,
                    t("oneclient.actions.optional_mods.adding"),
                );
                let opt_in = session.child(
                    t("oneclient.actions.optional_mods.enabling"),
                    mods.len() as u64,
                    oneclient_events::TaskCategory::Packages,
                );
                opt_in.set_phase(oneclient_events::TaskPhase::Installing);

                let mut clusters: Vec<ClusterId> = Vec::new();
                let mut enabled: Vec<(ClusterId, OptionalModRef)> = Vec::new();
                let mut failed = 0usize;
                for (cluster_id, (bundle_name, package_id)) in &mods {
                    match oneclient_core::set_bundle_package_enabled(
                        *cluster_id,
                        bundle_name,
                        package_id,
                        true,
                        false,
                        &content,
                    )
                    .await
                    {
                        Ok(()) => {
                            if !clusters.contains(cluster_id) {
                                clusters.push(*cluster_id);
                            }
                            enabled.push((*cluster_id, (bundle_name.clone(), package_id.clone())));
                        }
                        Err(err) => {
                            failed += 1;
                            tracing::warn!(
                                cluster_id,
                                %bundle_name,
                                %package_id,
                                error = %err,
                                "failed to opt in to an optional mod"
                            );
                        }
                    }
                }

                opt_in.finish();

                let mut installed = 0usize;
                let mut applied: Vec<ClusterId> = Vec::new();
                for cluster_id in &clusters {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    match oneclient_core::apply_bundle_updates_with(
                        *cluster_id,
                        state.bundles.as_ref(),
                        &content,
                        Some(&session),
                        None,
                    )
                    .await
                    {
                        Ok(result) => {
                            installed += result.additions_applied.len();
                            failed +=
                                result.additions_failed.len() + result.downloads_failed.len();
                            applied.push(*cluster_id);
                        }
                        Err(err) => {
                            tracing::warn!(cluster_id, error = %err, "failed to install optional mods");
                        }
                    }
                }

                // An offer only counts as answered once its mod really was enabled
                // and installed otherwise the click is lost and never comes back
                enabled.retain(|(cluster_id, _)| applied.contains(cluster_id));
                for (cluster_id, package_ids) in group_by_cluster(&enabled) {
                    if let Err(err) =
                        oneclient_core::resolve_optional_mods(cluster_id, &package_ids, &content)
                            .await
                    {
                        tracing::warn!(cluster_id, error = %err, "failed to clear answered offers");
                    }
                }

                session.finish();
                (installed, failed)
            })
            .await;

            super::invalidate_cluster_queries().await;

            if installed > 0 {
                events
                    .notify(t("oneclient.actions.optional_mods.added.title"))
                    .body(if installed == 1 {
                        tf(
                            "oneclient.actions.optional_mods.added.body.one",
                            &[&installed],
                        )
                    } else {
                        tf(
                            "oneclient.actions.optional_mods.added.body.other",
                            &[&installed],
                        )
                    })
                    .send();
            }
            if failed > 0 {
                events
                    .notify(t("oneclient.actions.optional_mods.failed.title"))
                    .body(if failed == 1 {
                        tf(
                            "oneclient.actions.optional_mods.failed.body.one",
                            &[&failed],
                        )
                    } else {
                        tf(
                            "oneclient.actions.optional_mods.failed.body.other",
                            &[&failed],
                        )
                    })
                    .error()
                    .send();
            }

            actions.close_optional_mods(OptionalModsOutcome::Launch);
        });
    }

    pub fn proceed_package_updates(&self, chosen: Vec<oneclient_core::BrowserPackageUpdate>) {
        self.with_engine(move |state| state.notifications.proceed_package_updates(chosen));
    }

    pub fn close_package_updates(&self) {
        self.with_engine(|state| state.notifications.close_package_updates());
    }

    /// Hovering any toast pauses every toast including ones arriving while
    /// hovering hence a pump signal rather than a state flag
    pub fn pause_toasts(&self) {
        self.nudge(PumpSignal::PauseToasts);
    }

    pub fn resume_toasts(&self) {
        self.nudge(PumpSignal::ResumeToasts);
    }

    pub fn answer_prompt(&self, answer: Answer) {
        self.reply_to_prompt(Some(answer));
    }

    pub fn dismiss_prompt(&self) {
        self.reply_to_prompt(None);
    }

    fn reply_to_prompt(&self, answer: Option<Answer>) {
        let taken = self
            .station
            .clone()
            .write_channel(AppChannel::Notifications)
            .prompt
            .take();

        if let Some(PendingPrompt {
            reply_tx: Some(reply_tx),
            ..
        }) = taken
        {
            let _ = reply_tx.send(answer);
        }
    }

    pub fn notify(&self, title: impl Into<String>) -> NotificationBuilder {
        NotificationBuilder {
            actions: self.clone(),
            spec: NotificationSpec {
                title: title.into(),
                body: String::new(),
                level: Level::Info,
                icon: None,
                progress: None,
                actions: Vec::new(),
                toast_only: false,
            },
        }
    }

    pub fn push_notification(&self, spec: NotificationSpec) {
        self.with_engine(|state| {
            state.notifications.push_custom(&mut state.inbox, spec);
        });
    }

    pub fn send_test_progress(&self, current: u64, total: u64) {
        let Ok(state) = launcher::state() else { return };
        let id = uuid::Uuid::from_u128(0x0CE0_0CE0_0CE0_0CE0_0CE0_0CE0_0CE0_0CE0);
        state
            .services
            .events
            .progress(id, t("oneclient.actions.test_progress"), current, total);
    }

    pub fn launch_cluster(&self, cluster_id: ClusterId) {
        self.launch_with(cluster_id, None);
    }

    pub fn launch_cluster_for_invite(&self, cluster_id: ClusterId, invite_id: i32) {
        self.launch_with(
            cluster_id,
            Some(crate::invite_join::join_jvm_arg(invite_id)),
        );
    }

    fn launch_with(&self, cluster_id: ClusterId, extra_jvm_arg: Option<String>) {
        if let Some((title, body)) = cluster_busy(cluster_id) {
            self.notify(title).body(body).send();
            return;
        }
        if self.station.peek().game.is_checking_updates(cluster_id) {
            self.notify(t("oneclient.actions.launch.checking_updates.title"))
                .body(t("oneclient.actions.launch.checking_updates.body"))
                .send();
            return;
        }

        let claimed = self
            .station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .begin_launch(cluster_id);
        if !claimed {
            return;
        }

        let station = self.station;
        let actions = self.clone();
        spawn_global(async move {
            let started = Instant::now();
            match cluster_busy_elsewhere(cluster_id).await {
                Some((title, body)) => actions.notify(title).body(body).send(),
                None => launch(&actions, cluster_id, extra_jvm_arg).await,
            }

            // An instant failure would hand the button back inside the same
            // click burst so hold it for the floor either way
            if let Some(remaining) = LAUNCH_HOLD.checked_sub(started.elapsed()) {
                tokio::time::sleep(remaining).await;
            }
            station
                .clone()
                .write_channel(AppChannel::Game)
                .game
                .finish_launch(cluster_id);
        });
    }

    fn claim_update_check(&self, cluster_id: ClusterId) -> Option<UpdateCheckClaim> {
        if let Some((title, body)) = cluster_busy(cluster_id) {
            self.notify(title).body(body).send();
            return None;
        }
        if exporting(cluster_id) {
            self.notify(t("oneclient.actions.update_check.exporting.title"))
                .body(t("oneclient.actions.update_check.exporting.body"))
                .send();
            return None;
        }
        if self.station.peek().installs.cluster_installing(cluster_id)
            || cluster_writing(cluster_id)
        {
            self.notify(t("oneclient.actions.update_check.installing.title"))
                .body(t("oneclient.actions.update_check.installing.body"))
                .send();
            return None;
        }

        self.station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .begin_update_check(cluster_id)
            .then(|| UpdateCheckClaim::take(cluster_id))
    }

    pub fn check_cluster_updates(&self, cluster_id: ClusterId) {
        let Some(claim) = self.claim_update_check(cluster_id) else {
            return;
        };

        let station = self.station;
        let actions = self.clone();
        spawn_global(async move {
            match cluster_busy_elsewhere(cluster_id).await {
                Some((title, body)) => actions.notify(title).body(body).send(),
                None => {
                    let check = match launcher::state() {
                        Ok(state) => actions.run_update_checks(&state, cluster_id, true).await,
                        Err(_) => None,
                    };
                    match check {
                        Some(check) if check.failed => actions
                            .notify(t("oneclient.actions.update_check.failed.title"))
                            .body(t("oneclient.actions.update_check.failed.body"))
                            .error()
                            .send(),
                        Some(check) if !check.found => actions
                            .notify(t("oneclient.actions.update_check.none.title"))
                            .body(t("oneclient.actions.update_check.none.body"))
                            .send(),
                        _ => {}
                    }
                }
            }

            station
                .clone()
                .write_channel(AppChannel::Game)
                .game
                .finish_update_check(cluster_id);
            drop(claim);
        });
    }

    pub fn check_package_updates(&self, cluster_id: ClusterId, packages: Vec<PackageCheck>) {
        if packages.is_empty() {
            return;
        }
        let Some(claim) = self.claim_update_check(cluster_id) else {
            return;
        };

        let station = self.station;
        let actions = self.clone();
        spawn_global(async move {
            match cluster_busy_elsewhere(cluster_id).await {
                Some((title, body)) => actions.notify(title).body(body).send(),
                None => actions.run_package_check(cluster_id, packages).await,
            }

            station
                .clone()
                .write_channel(AppChannel::Game)
                .game
                .finish_update_check(cluster_id);
            drop(claim);
        });
    }

    async fn run_package_check(&self, cluster_id: ClusterId, packages: Vec<PackageCheck>) {
        let Ok(state) = launcher::state() else { return };
        let hashes: Vec<String> = packages
            .iter()
            .map(|package| package.hash.clone())
            .collect();
        let content = state.services.content();
        let check = off_ui(async move {
            oneclient_core::refresh_browser_package_updates_for(cluster_id, &hashes, &content).await
        })
        .await;
        QueriesStorage::<PackageUpdatesQuery>::invalidate_all().await;

        let check = match check {
            Ok(check) => check,
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "package update check failed");
                self.notify(t("oneclient.actions.update_check.failed.title"))
                    .body(t("oneclient.actions.update_check.failed.body"))
                    .error()
                    .send();
                return;
            }
        };

        let managed = check.managed.len();
        if managed > 0 {
            let managed_package = match check.managed.as_slice() {
                [hash] => packages.iter().find(|package| &package.hash == hash),
                _ => None,
            };
            let body = match managed_package {
                Some(package) => match &package.modpack {
                    Some(pack) => tf(
                        "oneclient.actions.package_check.managed.body.one",
                        &[&package.name, pack],
                    ),
                    None => tf(
                        "oneclient.actions.package_check.managed.body.bundle",
                        &[&package.name],
                    ),
                },
                None => tf(
                    "oneclient.actions.package_check.managed.body.other",
                    &[&managed],
                ),
            };
            self.notify(t("oneclient.actions.package_check.managed.title"))
                .body(body)
                .send();
        }

        let unchecked = check.unchecked.len();
        if unchecked > 0 {
            let unchecked_package = match check.unchecked.as_slice() {
                [hash] => packages.iter().find(|package| &package.hash == hash),
                _ => None,
            };
            let body = match unchecked_package {
                Some(package) => tf(
                    "oneclient.actions.package_check.unchecked.body.one",
                    &[&package.name],
                ),
                None => tf(
                    "oneclient.actions.package_check.unchecked.body.other",
                    &[&unchecked],
                ),
            };
            self.notify(t("oneclient.actions.package_check.unchecked.title"))
                .body(body)
                .send();
        }
        let checked = packages.len().saturating_sub(unchecked + managed);
        if checked == 0 {
            return;
        }

        let updates = check.updates;
        if updates.is_empty() {
            let body = match packages.as_slice() {
                [package] => tf("oneclient.actions.package_check.none.one", &[&package.name]),
                _ => tf("oneclient.actions.package_check.none.other", &[&checked]),
            };
            self.notify(t("oneclient.actions.update_check.none.title"))
                .body(body)
                .send();
            return;
        }

        let Some(group) =
            crate::install::package_update_group(cluster_id, &updates, &state.services).await
        else {
            return;
        };
        let chosen = self.prompt_package_updates(group).await;
        if !chosen.is_empty() {
            self.apply_updates_for_launch(&state, &chosen).await;
        }
    }

    pub(super) fn refuse_during_update_check(&self, cluster_id: ClusterId) -> bool {
        let checking = update_check_running(cluster_id);
        if checking {
            self.notify(t("oneclient.actions.update_check.busy.title"))
                .body(t("oneclient.actions.update_check.busy.body"))
                .error()
                .send();
        }
        checking
    }

    pub fn kill_cluster(&self, cluster_id: ClusterId) {
        let Ok(state) = launcher::state() else { return };
        if !state.games.kill(cluster_id) {
            tracing::debug!(cluster_id, "kill requested but no tracked process");
        }
    }

    pub fn dismiss_game_error(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .error = None;
    }

    pub fn dismiss_game_crash(&self, cluster_id: ClusterId) {
        self.station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .clear_crash(cluster_id);
    }

    pub fn repair_cluster(&self, cluster_id: ClusterId) {
        self.dismiss_game_crash(cluster_id);
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            oneclient_core::game::repair_cluster(&state, cluster_id).await;
        });
    }

    pub fn install_missing_mod(
        &self,
        cluster_id: ClusterId,
        mod_id: String,
        name: String,
        range: Option<oneclient_events::VersionRange>,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        {
            let mut channel = self.station.clone().write_channel(AppChannel::Installs);
            let installs = &mut channel.installs;
            if !matches!(
                installs.missing_mod_install(cluster_id, &mod_id),
                MissingModInstall::Idle | MissingModInstall::Finished(_)
            ) {
                return;
            }
            installs.begin_missing_lookup(cluster_id, &mod_id);
        }

        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .end_missing_lookup(cluster_id, &mod_id, None);
                return;
            };

            let found = off_ui({
                let state = state.clone();
                let name = name.clone();
                let mod_id = mod_id.clone();
                let range = range.clone();
                async move {
                    let provider = state.services.packages.get(ProviderId::Modrinth)?;
                    oneclient_content::packages::find_mod_for_cluster(
                        provider,
                        &mod_id,
                        Some(&name),
                        range.as_ref(),
                        cluster_id,
                        &state.services.content(),
                    )
                    .await
                }
            })
            .await;

            let project_id = found
                .as_ref()
                .ok()
                .and_then(|target| target.as_ref())
                .map(|target| target.project_id.clone());

            match found {
                Ok(Some(target)) => actions.start_install(
                    cluster_id,
                    ProviderId::Modrinth,
                    target.project_id,
                    target.version_id,
                    None,
                    false,
                    IncompatibleMode::Refuse,
                ),
                Ok(None) => state
                    .services
                    .events
                    .notify(tf("oneclient.actions.missing_mod.title", &[&name]))
                    .body(if range.is_some() {
                        tf("oneclient.actions.missing_mod.no_match_range", &[&name])
                    } else {
                        tf("oneclient.actions.missing_mod.no_match", &[&name])
                    })
                    .error()
                    .send(),
                Err(err) => state
                    .services
                    .events
                    .notify(t("oneclient.actions.install_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }

            actions
                .station
                .clone()
                .write_channel(AppChannel::Installs)
                .installs
                .end_missing_lookup(cluster_id, &mod_id, project_id);
        });
    }

    pub fn import_local_file(
        &self,
        cluster_id: ClusterId,
        content_type: ContentType,
        path: PathBuf,
    ) {
        self.import_local_files(cluster_id, vec![(path, content_type)]);
    }

    pub fn import_local_files(&self, cluster_id: ClusterId, files: Vec<(PathBuf, ContentType)>) {
        if files.is_empty() || self.refuse_during_update_check(cluster_id) {
            return;
        }

        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            let imported = off_ui({
                let state = state.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    let report = oneclient_content::packages::PackageStore::import_local_files(
                        &files,
                        cluster_id,
                        &state.services.content(),
                    )
                    .await?;

                    let mut deferred = false;
                    for row in &report.imported {
                        let live = oneclient_content::packages::PackageStore::sync_live_content(
                            cluster_id,
                            row,
                            &state.services.content(),
                        )
                        .await
                        .unwrap_or(LiveSync::Skipped);

                        deferred |= live == LiveSync::Deferred;
                    }
                    Ok::<_, oneclient_content::ContentError>((report, deferred))
                }
            })
            .await;

            match imported {
                Ok((report, deferred)) => {
                    notify_import(
                        &events,
                        &report,
                        deferred && state.games.is_active(cluster_id),
                    );
                    let imported: Vec<String> =
                        report.imported.iter().map(|row| row.hash.clone()).collect();
                    let duplicates = off_ui({
                        let state = state.clone();
                        async move { oneclient_core::game::shadowed_bundle_mods(&state, cluster_id).await }
                    })
                    .await;
                    let copied = imported.iter().any(|hash| {
                        duplicates.copies.contains_key(hash)
                            || duplicates.copies.values().flatten().any(|copy| copy == hash)
                    });
                    // Set before the refetch so the mods list sees it when the new copies arrive
                    if copied {
                        *COPIES_REQUEST
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Some((cluster_id, imported));
                    }
                    super::invalidate_cluster_queries().await;
                    if copied {
                        let mods = crate::routes::Route::ClusterMods { cluster_id };
                        // Looked up now since closing the window mid-import drops its router
                        if let Some(router) = crate::layout::window_router() {
                            crate::routes::push_from_global_task(&router, &mods);
                        }
                    }
                }
                Err(err) => events
                    .notify(t("oneclient.actions.import_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn install_package(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: impl Into<String>,
        version_id: impl Into<String>,
        world: Option<String>,
        incompatible: IncompatibleMode,
    ) {
        // The browser's own install: the toast offers Undo for a new package
        self.start_install_with(
            cluster_id,
            provider,
            project_id.into(),
            version_id.into(),
            world,
            false,
            incompatible,
            true,
        );
    }

    pub fn install_flagged_anyway(&self, prompt: FlaggedInstallPrompt) {
        self.dismiss_flagged_install();
        self.start_install_with(
            prompt.cluster_id,
            prompt.provider,
            prompt.project_id,
            prompt.version_id,
            None,
            true,
            prompt.incompatible,
            true,
        );
    }

    pub fn install_incompatible_anyway(&self, prompt: IncompatibleInstallPrompt) {
        self.dismiss_incompatible_install();
        self.start_install_with(
            prompt.cluster_id,
            prompt.provider,
            prompt.project_id,
            prompt.version_id,
            prompt.world,
            prompt.allow_flagged,
            IncompatibleMode::Allow,
            true,
        );
    }

    pub fn dismiss_incompatible_install(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .incompatible = None;
    }

    pub fn dismiss_flagged_install(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .flagged = None;
    }

    /// Installs started by the launcher itself, never offered an Undo
    #[allow(clippy::too_many_arguments)]
    fn start_install(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: String,
        version_id: String,
        world: Option<String>,
        allow_flagged: bool,
        incompatible: IncompatibleMode,
    ) {
        self.start_install_with(
            cluster_id,
            provider,
            project_id,
            version_id,
            world,
            allow_flagged,
            incompatible,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn start_install_with(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: String,
        version_id: String,
        world: Option<String>,
        allow_flagged: bool,
        incompatible: IncompatibleMode,
        offer_undo: bool,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let request = PackageInstallKey {
            cluster_id,
            provider,
            project_id: project_id.clone(),
            version_id: version_id.clone(),
            world: world.clone(),
        };
        if !self
            .station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .begin_package_request(&request)
        {
            return;
        }

        let actions = self.clone();
        spawn_global(async move {
            let finish = |actions: &Actions| {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .finish_package_request(&request);
            };

            let Ok(state) = launcher::state() else {
                finish(&actions);
                return;
            };

            let install = match off_ui({
                let state = state.clone();
                let project_id = project_id.clone();
                let version_id = version_id.clone();
                let world = world.clone();
                async move {
                    crate::install::install_package_with(
                        &state,
                        provider,
                        &project_id,
                        &version_id,
                        cluster_id,
                        world,
                        allow_flagged,
                        incompatible,
                        offer_undo,
                    )
                    .await
                }
            })
            .await
            {
                Ok(install) => install,
                Err(crate::install::InstallBlocked::Incompatible { name }) => {
                    let mut station = actions.station;
                    let mut app = station.write_channel(AppChannel::Installs);
                    app.installs.incompatible = Some(IncompatibleInstallPrompt {
                        cluster_id,
                        provider,
                        project_id: project_id.clone(),
                        version_id: version_id.clone(),
                        name,
                        allow_flagged,
                        world: world.clone(),
                    });
                    app.installs.finish_package_request(&request);
                    return;
                }
                Err(crate::install::InstallBlocked::Flagged(flagged)) => {
                    let mut station = actions.station;
                    let mut app = station.write_channel(AppChannel::Installs);
                    app.installs.flagged = Some(FlaggedInstallPrompt {
                        cluster_id,
                        provider,
                        project_id: project_id.clone(),
                        version_id: version_id.clone(),
                        name: flagged.name,
                        mc_version: flagged.mc_version,
                        explanation: flagged.explanation,
                        alternatives: flagged.alternatives,
                        incompatible,
                    });
                    app.installs.finish_package_request(&request);
                    return;
                }
            };

            actions
                .settle_install(&state, cluster_id, install, world)
                .await;

            finish(&actions);
        });
    }

    pub(super) async fn settle_install(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        install: crate::install::PackageInstall,
        world: Option<String>,
    ) {
        let undo = if install.undo.is_some()
            && matches!(
                oneclient_db::dao::cluster::get_by_id(&state.services.db, cluster_id).await,
                Ok(None)
            ) {
            None
        } else {
            install.undo.as_ref()
        };
        // Replaces the download's progress notification in place rather
        // than arriving as a second one
        let spec = match &install.result {
            Ok(name) => NotificationSpec {
                title: t("oneclient.actions.installed").to_string(),
                body: crate::install::install_body(
                    name,
                    &install.dependencies,
                    &install.missing_dependencies,
                    install.live_deferred,
                ),
                level: Level::Info,
                icon: Some(IconType::Download01),
                progress: None,
                actions: undo
                    .into_iter()
                    .map(|undo| NotificationAction {
                        label: t("oneclient.actions.undo.label").to_string(),
                        kind: crate::notifications::NotificationActionKind::UndoInstall(
                            undo.clone(),
                        ),
                    })
                    .collect(),
                // An install that can be undone stays in Notifications with its Undo after the
                // toast goes, until the undo is used
                toast_only: undo.is_none(),
            },
            Err(err) => NotificationSpec {
                title: t("oneclient.actions.install_failed").to_string(),
                body: err.to_string(),
                level: Level::Error,
                icon: None,
                progress: None,
                actions: Vec::new(),
                toast_only: false,
            },
        };

        let session_id = install.session_id.unwrap_or_else(uuid::Uuid::nil);
        self.with_engine(|app| {
            app.notifications
                .finish_grouped_as_actions(&mut app.inbox, session_id, Some(spec));
        });

        if install.result.is_ok() {
            // Before the refresh below so the version list never renders
            // the moment where both copies read as active
            if let Err(err) = oneclient_content::packages::reconcile_duplicate_activity(
                cluster_id,
                &state.services.content(),
            )
            .await
            {
                tracing::warn!(%err, "failed to resolve duplicate package versions");
            }

            super::invalidate_cluster_content_queries().await;
            if let Some(world) = world {
                super::invalidate_world_contents(cluster_id, world).await;
            }

            state
                .services
                .events
                .signal(oneclient_events::Signal::ClustersChanged);
        }
    }

    /// Takes back the links a Browse install added, with a retry when removal fails.
    pub fn undo_install(&self, undo: crate::install::InstallUndo, _toast_id: Option<u64>) {
        let cluster_id = undo.cluster_id;
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let Ok(state) = launcher::state() else { return };
        // Before anything is marked busy so a repeat press has no effect at all
        if !undo.claim() {
            return;
        }
        let actions = self.clone();
        // Off screen while it runs; the center entry stays until the undo succeeds
        self.with_engine(|app| app.notifications.hide_undo_toasts(&app.inbox, &undo));

        {
            let mut channel = self.station.clone().write_channel(AppChannel::Installs);
            for package in &undo.packages {
                channel
                    .installs
                    .begin(cluster_id, package.provider, package.project_id.clone());
            }
        }

        spawn_global(async move {
            let finish = |actions: &Actions| {
                let mut channel = actions.station.clone().write_channel(AppChannel::Installs);
                for package in &undo.packages {
                    channel
                        .installs
                        .finish(cluster_id, package.provider, &package.project_id);
                }
            };

            let report = off_ui({
                let state = state.clone();
                let undo = undo.clone();
                async move { crate::install::undo_install(&state, &undo).await }
            })
            .await;

            if !report.removed.is_empty() {
                super::invalidate_cluster_content_queries().await;
                state
                    .services
                    .events
                    .signal(oneclient_events::Signal::ClustersChanged);
            }

            finish(&actions);
            actions.notify_undo(&report, undo);
        });
    }

    fn notify_undo(&self, report: &crate::install::UndoReport, undo: crate::install::InstallUndo) {
        if let Some(err) = &report.error {
            self.with_engine(|app| {
                // The instance or notification may have been removed while Undo was running.
                if !app.inbox.iter().any(|entry| entry.offers_undo(&undo)) {
                    return;
                }
                undo.release();
                app.notifications.push_custom(
                    &mut app.inbox,
                    NotificationSpec {
                        title: t("oneclient.actions.undo.failed").to_string(),
                        body: err.clone(),
                        level: Level::Error,
                        icon: None,
                        progress: None,
                        actions: vec![NotificationAction {
                            label: t("oneclient.actions.undo.label").to_string(),
                            kind: crate::notifications::NotificationActionKind::UndoInstall(undo),
                        }],
                        toast_only: true,
                    },
                );
            });
            return;
        }

        // Spent either way: done, or nothing left to take back
        self.with_engine(|app| app.notifications.consume_undo(&mut app.inbox, &undo));

        if !report.target_removed {
            self.notify(t("oneclient.actions.undo.nothing.title"))
                .body(tf("oneclient.actions.undo.nothing.body", &[&report.target]))
                .toast_only()
                .send();
            return;
        }

        let dependencies = report.removed.len() - 1;
        let mut body = match dependencies {
            0 => tf("oneclient.actions.undo.done.body", &[&report.target]),
            1 => tf(
                "oneclient.actions.undo.done.with_dependencies.one",
                &[&report.target, &1],
            ),
            count => tf(
                "oneclient.actions.undo.done.with_dependencies.other",
                &[&report.target, &count],
            ),
        };
        if !report.kept.is_empty() {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.undo.done.kept",
                &[&report.kept.join(", ")],
            ));
        }

        self.notify(t("oneclient.actions.undo.done.title"))
            .body(body)
            .icon(IconType::Trash01)
            .toast_only()
            .send();
    }

    pub(super) fn consume_cluster_undos(&self, cluster_id: ClusterId) {
        self.with_engine(|app| {
            app.notifications
                .consume_cluster_undos(&mut app.inbox, cluster_id);
        });
    }

    /// Shares the installs channel with [`Self::install_package`] so every row's
    /// button reads as busy while one is being acted on
    ///
    /// Recorded as a bundle override when a bundle owns the artifact otherwise
    /// the next sync puts the version straight back
    pub fn remove_package_version(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: impl Into<String>,
        hash: impl Into<String>,
        display_name: impl Into<String>,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let (project_id, hash, display_name) =
            (project_id.into(), hash.into(), display_name.into());
        let actions = self.clone();

        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .begin(cluster_id, provider, project_id.clone());

        spawn_global(async move {
            let finish = |actions: &Actions| {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .finish(cluster_id, provider, &project_id);
            };

            let Ok(state) = launcher::state() else {
                finish(&actions);
                return;
            };

            let _mutation = oneclient_content::packages::package_mutation_guard().await;
            let events = state.services.events.clone();
            match oneclient_core::delete_artifact(cluster_id, &hash, &state.services.content())
                .await
            {
                Ok(()) => {
                    events
                        .notify(t("oneclient.actions.removed"))
                        .body(display_name)
                        .send();

                    // The row's next state is read off the cluster's content
                    // so refresh that before the busy flag drops
                    super::invalidate_cluster_content_queries().await;
                    events.signal(oneclient_events::Signal::ClustersChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.remove_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }

            finish(&actions);
        });
    }

    pub fn install_bundle(
        &self,
        cluster_id: ClusterId,
        bundle_name: impl Into<String>,
        skip_compatibility: bool,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let bundle_name = bundle_name.into();
        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            match off_ui({
                let state = state.clone();
                let bundle_name = bundle_name.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    oneclient_core::install_bundle(
                        cluster_id,
                        &bundle_name,
                        skip_compatibility,
                        state.bundles.as_ref(),
                        &state.services.content(),
                    )
                    .await
                }
            })
            .await
            {
                Ok(_) => {
                    events
                        .notify(t("oneclient.actions.installed"))
                        .body(tf("oneclient.actions.bundle_added", &[&bundle_name]))
                        .send();
                    events.signal(oneclient_events::Signal::ClustersChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.install_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn apply_bundle_updates(&self, cluster_id: ClusterId) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let actions = self.clone();
        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let result = match off_ui({
                let state = state.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    oneclient_core::apply_bundle_updates(
                        cluster_id,
                        state.bundles.as_ref(),
                        &state.services.content(),
                        None,
                    )
                    .await
                }
            })
            .await
            {
                Ok(result) => result,
                Err(err) => {
                    state
                        .services
                        .events
                        .notify(t("oneclient.actions.update_failed"))
                        .body(err.to_string())
                        .error()
                        .send();
                    return;
                }
            };

            if result.settled() {
                actions.record_bundle_checks([cluster_id]);
            }

            let failures: Vec<String> = result
                .failures()
                .chain(&result.downloads_failed)
                .cloned()
                .collect();
            if !failures.is_empty() {
                state
                    .services
                    .events
                    .notify(t("oneclient.actions.bundle_update.some_failed"))
                    .body(failures.join("\n"))
                    .error()
                    .send();
            }

            super::invalidate_cluster_queries().await;
            if let Some(spec) =
                crate::install::cluster_update_notification(cluster_id, &result, &state.services)
                    .await
            {
                // The offers are queued by the sync itself and raised at launch
                // this path only reports what changed
                actions.push_notification(spec);
            }
        });
    }

    /// App-scoped on purpose: the copy has to outlive the settings page, which
    /// unmounts as soon as the router swaps to the move screen
    pub fn relocate(&self, plan: RelocationPlan) {
        let state = match launcher::state() {
            Ok(state) => state,
            Err(err) => {
                tracing::error!("move skipped, launcher not ready: {err:#}");
                self.write_relocation(RelocationState {
                    plan: Some(plan),
                    result: Some(Err(tf("oneclient.actions.relocate.not_ready", &[&err]))),
                    ..RelocationState::default()
                });
                return;
            }
        };

        self.write_relocation(RelocationState {
            plan: Some(plan.clone()),
            ..RelocationState::default()
        });

        let mut station = self.station;
        spawn_global(async move {
            let (progress, mut seen) = tokio::sync::watch::channel((0, 0));
            let mut copy = std::pin::pin!(off_ui(async move {
                oneclient_core::relocate::relocate(&state, &plan, |copied, total| {
                    let _ = progress.send((copied, total));
                })
                .await
            }));

            let mut show_progress = |(copied, total)| {
                let mut guard = station.write_channel(AppChannel::Relocation);
                guard.relocation.copied = copied;
                guard.relocation.total = total;
            };
            let result = loop {
                tokio::select! {
                    result = &mut copy => break result,
                    Ok(()) = seen.changed() => show_progress(*seen.borrow_and_update()),
                }
            };
            show_progress(*seen.borrow());

            if let Err(message) = &result {
                tracing::error!("moving the data folder failed: {message}");
            }

            let moved = result.is_ok();
            station
                .write_channel(AppChannel::Relocation)
                .relocation
                .result = Some(result);

            if moved {
                super::invalidate_leftovers_queries().await;
            }
        });
    }

    /// Leaves the move screen, which only the user can do and only once the
    /// copy has settled
    pub fn end_relocation(&self) {
        self.write_relocation(RelocationState::default());
    }

    fn write_relocation(&self, relocation: RelocationState) {
        self.station
            .clone()
            .write_channel(AppChannel::Relocation)
            .relocation = relocation;
    }

    /// `syncing_bundles` gates every launch button so the readiness check must
    /// happen before the flag is raised not inside the task
    /// Lets the signed-out bar show at startup instead of on the first launch
    pub fn check_sessions() {
        let state = match launcher::state() {
            Ok(state) => state,
            Err(err) => {
                tracing::error!("session check skipped, launcher not ready: {err:#}");
                return;
            }
        };

        spawn_global(async move {
            let signed_out = off_ui(async move { state.auth.check_expired_sessions().await }).await;
            if signed_out {
                super::invalidate_auth_queries(None).await;
            }
        });
    }

    pub fn sync_bundles(&self) {
        let state = match launcher::state() {
            Ok(state) => state,
            Err(err) => {
                tracing::error!("bundle sync skipped, launcher not ready: {err:#}");
                return;
            }
        };

        let actions = self.clone();
        self.station
            .clone()
            .write_channel(AppChannel::Launcher)
            .launcher
            .syncing_bundles = true;

        spawn_global(async move {
            off_ui(async move {
                if let Err(err) = state.bundles.sync(&state.services.content()).await {
                    tracing::error!("bundle catalog sync failed: {err:#}");
                }
                if let Err(err) = oneclient_core::clusters::apply_remote_migrations(&state).await {
                    tracing::error!("cluster migrations failed: {err:#}");
                }
                if let Err(err) = oneclient_core::clusters::ensure_from_bundles(&state).await {
                    tracing::error!("bundle cluster provisioning failed: {err:#}");
                }
            })
            .await;

            actions
                .station
                .clone()
                .write_channel(AppChannel::Launcher)
                .launcher
                .syncing_bundles = false;
            super::invalidate_cluster_queries().await;
        });
    }

    async fn resolve_bundle_updates_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<UpdateCheck> {
        if !manual && !self.bundle_check_due(cluster_id) {
            tracing::debug!(cluster_id, "bundle update check skipped, checked recently");
            return Some(UpdateCheck::default());
        }

        let content = state.services.content();

        if let Ok(false) = oneclient_core::cluster_has_bundle_content(cluster_id, &content).await {
            tracing::debug!(cluster_id, "bundle update check skipped, no bundle content");
            return Some(UpdateCheck::default());
        }

        self.station
            .clone()
            .write_channel(AppChannel::Launcher)
            .launcher
            .syncing_bundles = true;

        let sync = {
            let bundles = state.bundles.clone();
            let content = content.clone();
            let budget = update_budget(manual, BUNDLE_SYNC_BUDGET);
            off_ui(async move { tokio::time::timeout(budget, bundles.sync(&content)).await })
        };
        let synced = match sync.await {
            Ok(Ok(_)) => true,
            Ok(Err(err)) => {
                tracing::warn!(
                    cluster_id,
                    error = %err,
                    "bundle catalog sync failed, launching against the cached catalog"
                );
                false
            }
            Err(_elapsed) => {
                tracing::debug!(cluster_id, "bundle catalog sync exceeded its launch budget");
                false
            }
        };

        self.station
            .clone()
            .write_channel(AppChannel::Launcher)
            .launcher
            .syncing_bundles = false;

        // Bundle content is forced, so the update mode never gates it and the
        // modal never lists it
        // A failed update leaves the cluster half updated, e.g. a mod that
        // needs a newer library next to the old library, so one retry then
        // refuse to launch rather than hand Fabric a set that cannot load
        let mut changed = false;
        let mut incomplete = !synced;
        let mut failures = Vec::new();
        let started = Instant::now();
        let budget_left =
            || (!manual).then(|| BUNDLE_APPLY_BUDGET.saturating_sub(started.elapsed()));
        for attempt in 1..=2 {
            let deadline = (!manual).then(|| Instant::now() + BUNDLE_APPLY_BUDGET);
            failures = match off_ui({
                let state = state.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    oneclient_core::apply_bundle_updates(
                        cluster_id,
                        state.bundles.as_ref(),
                        &state.services.content(),
                        deadline,
                    )
                    .await
                }
            })
            .await
            {
                Ok(result) => {
                    if synced && result.settled() {
                        self.record_bundle_checks([cluster_id]);
                    }

                    changed |= !result.updates_applied.is_empty()
                        || !result.additions_applied.is_empty()
                        || !result.removals_applied.is_empty();

                    if !result.stopped_early {
                        result.failures().cloned().collect()
                    } else if attempt == 1 {
                        incomplete = true;
                        tracing::warn!(
                            cluster_id,
                            failed = result.downloads_failed.len(),
                            "bundle updates could not be downloaded in full; launching on the current content, they go at the next launch"
                        );
                        Vec::new()
                    } else {
                        result.downloads_failed
                    }
                }
                Err(err) if attempt == 1 => {
                    tracing::warn!(
                        cluster_id,
                        error = %err,
                        "bundle update failed, launching anyway"
                    );
                    return Some(UpdateCheck {
                        found: changed,
                        failed: true,
                        bundle_budget: budget_left(),
                    });
                }
                Err(err) => vec![format!("{err:#}")],
            };

            if failures.is_empty() {
                break;
            }
            tracing::warn!(
                cluster_id,
                attempt,
                failed = failures.len(),
                "bundle updates failed before launch"
            );
        }

        if changed {
            super::invalidate_cluster_queries().await;
        }

        if failures.is_empty() {
            if manual && changed {
                self.notify(t("oneclient.actions.update_check.bundles_updated.title"))
                    .body(t("oneclient.actions.update_check.bundles_updated.body"))
                    .send();
            }
            return Some(UpdateCheck {
                found: changed,
                failed: incomplete,
                bundle_budget: budget_left(),
            });
        }

        let details = failures.join("\n");
        let (title, body) = if manual {
            (
                t("oneclient.actions.update_check.mods_failed.title"),
                tf(
                    "oneclient.actions.update_check.mods_failed.body",
                    &[&failures.len(), &details],
                ),
            )
        } else {
            (
                t("oneclient.actions.launch_updates_failed.title"),
                tf(
                    "oneclient.actions.launch_updates_failed.body",
                    &[&failures.len(), &details],
                ),
            )
        };
        state
            .services
            .events
            .notify(title)
            .body(body)
            .error()
            .send();
        None
    }

    /// The check runs and the cache is written whatever the mode says keeping
    /// the package manager's "Update available" markers honest
    ///
    /// Returns once the launch may proceed nothing is still downloading then
    /// Never fails the launch every error logs and lets the game start
    async fn resolve_package_updates_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<bool> {
        let content = state.services.content();

        // Bounded a hanging network would otherwise hold the launch for
        // reqwest's much longer timeouts
        let budget = update_budget(manual, UPDATE_CHECK_BUDGET);
        let check = match off_ui(async move {
            tokio::time::timeout(
                budget,
                oneclient_core::refresh_browser_package_updates(cluster_id, &content),
            )
            .await
        })
        .await
        {
            Ok(Ok(check)) => check,
            Ok(Err(err)) => {
                tracing::warn!(
                    cluster_id,
                    error = %err,
                    "browser package update check failed, launching anyway"
                );
                return None;
            }
            Err(_elapsed) => {
                tracing::debug!(
                    cluster_id,
                    "browser package update check exceeded its launch budget"
                );
                return None;
            }
        };

        let pending = check.pending();
        let mode = match self.cluster_update_mode(state, cluster_id).await {
            PackageUpdateMode::Skip if manual => PackageUpdateMode::Prompt,
            mode => mode,
        };

        match plan_launch_updates(mode, pending) {
            LaunchUpdatePlan::Nothing => Some(false),
            LaunchUpdatePlan::Apply(updates) => self
                .apply_updates_for_launch(state, &updates)
                .await
                .then_some(true),
            LaunchUpdatePlan::Prompt(updates) => {
                let group =
                    crate::install::package_update_group(cluster_id, &updates, &state.services)
                        .await?;
                let chosen = self.prompt_package_updates(group).await;
                (chosen.is_empty() || self.apply_updates_for_launch(state, &chosen).await)
                    .then_some(true)
            }
        }
    }

    async fn run_update_checks(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<UpdateCheck> {
        let loader = crate::loader_update::offer_before_launch(self, cluster_id, manual).await;
        self.resolve_bundle_choices_before_launch(state, cluster_id)
            .await;
        let bundles = self
            .resolve_bundle_updates_before_launch(state, cluster_id, manual)
            .await?;
        let packages = self
            .resolve_package_updates_before_launch(state, cluster_id, manual)
            .await;
        Some(UpdateCheck {
            found: loader == Some(true) || bundles.found || packages == Some(true),
            failed: loader.is_none() || bundles.failed || packages.is_none(),
            bundle_budget: bundles.bundle_budget,
        })
    }

    /// Anything unreadable falls back to the default rather than blocking the
    /// launch on a settings lookup
    async fn cluster_update_mode(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
    ) -> PackageUpdateMode {
        let global = state.settings.read().global_game_settings.clone();

        let Ok(cluster) = state.clusters.get(cluster_id).await else {
            return PackageUpdateMode::default();
        };

        state
            .clusters
            .resolve_settings(&global, &cluster)
            .await
            .ok()
            .and_then(|profile| profile.browser_update_mode)
            .unwrap_or_default()
    }

    /// One grouped progress notification so the pre-launch pause shows something
    async fn apply_updates_for_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        updates: &[oneclient_core::BrowserPackageUpdate],
    ) -> bool {
        let state = state.clone();
        let updates = updates.to_vec();
        let total = updates.len();
        let (applied, session_id) = off_ui(async move {
            let content = state.services.content();
            let session = oneclient_events::GroupedProgressSession::start(
                &state.services.events,
                t("oneclient.actions.package_updates.updating"),
            );
            session.expect(
                oneclient_events::TaskCategory::Packages,
                updates.len() as u64,
                updates.len() as u64,
            );

            let mut applied = 0usize;
            for update in &updates {
                let child = session.child(
                    update.display_name.clone(),
                    1,
                    oneclient_events::TaskCategory::Packages,
                );
                match oneclient_core::apply_browser_package_update(update, Some(&child), &content)
                    .await
                {
                    Ok(_) => applied += 1,
                    // Not a reason to hold the game back the cache row survives
                    // so the next launch offers it again
                    Err(err) => tracing::warn!(
                        package = %update.display_name,
                        error = %err,
                        "automatic package update failed"
                    ),
                }
                child.finish();
            }

            (applied, session.detach())
        })
        .await;
        let spec = (applied > 0).then(|| NotificationSpec {
            title: t("oneclient.actions.package_updates.updated.title").to_string(),
            body: if applied == 1 {
                tf(
                    "oneclient.actions.package_updates.updated.body.one",
                    &[&applied],
                )
            } else {
                tf(
                    "oneclient.actions.package_updates.updated.body.other",
                    &[&applied],
                )
            },
            level: Level::Info,
            icon: Some(IconType::DownloadCloud02),
            progress: None,
            actions: Vec::new(),
            toast_only: true,
        });

        self.with_engine(|app| {
            app.notifications
                .finish_grouped_as_actions(&mut app.inbox, session_id, spec);
        });

        super::invalidate_cluster_queries().await;

        if applied > 0 {
            super::invalidate_cluster_queries().await;
        }

        applied == total
    }

    async fn resolve_bundle_choices_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
    ) {
        let bundles = match off_ui({
            let state = state.clone();
            async move {
                oneclient_content::bundles::pending_bundle_choices(
                    cluster_id,
                    state.bundles.as_ref(),
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            Ok(bundles) if !bundles.is_empty() => bundles,
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "could not read the bundles to ask about, launching anyway");
                return;
            }
        };

        let choices_for: Vec<String> = bundles.iter().map(|a| a.manifest.name.clone()).collect();
        let held = match oneclient_db::dao::cluster_bundle::list_bundle_tracked(
            &state.services.db,
            cluster_id,
        )
        .await
        {
            Ok(tracked) => tracked
                .into_iter()
                .filter_map(|row| row.bundle_name)
                .collect(),
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "could not read what the cluster holds, launching without asking about bundles");
                return;
            }
        };
        let choices = BundleChoices {
            held,
            cluster_name: crate::install::cluster_display_name(cluster_id, &state.services).await,
            bundles: bundles
                .iter()
                .map(|a| {
                    (
                        a.manifest.name.clone(),
                        crate::utils::bundle_display_name(a),
                    )
                })
                .collect(),
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        self.with_engine(move |state| {
            state.notifications.open_bundle_choices(choices, done);
            state.center_open = false;
        });
        let Ok(Some(chosen)) = wait.await else { return };

        let choices: Vec<_> = choices_for
            .iter()
            .map(|name| (name.clone(), chosen.contains(name)))
            .collect();
        if let Err(err) = off_ui({
            let state = state.clone();
            async move {
                oneclient_content::bundles::set_bundle_choices(
                    cluster_id,
                    &choices,
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            tracing::warn!(cluster_id, error = %err, "could not record the bundle choices");
        }
    }

    async fn resolve_optional_mods_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
    ) -> OptionalModsOutcome {
        let pending = match off_ui({
            let state = state.clone();
            async move {
                oneclient_core::pending_optional_mods(
                    cluster_id,
                    state.bundles.as_ref(),
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(
                    cluster_id,
                    error = %err,
                    "could not read queued optional mods, launching anyway"
                );
                return OptionalModsOutcome::Launch;
            }
        };

        // `pending_optional_mods` already drops everything the player turned
        // down, so an empty list here means there is nothing left to ask
        let Some(group) =
            crate::install::pending_optional_group(cluster_id, &pending, &state.services).await
        else {
            return OptionalModsOutcome::Launch;
        };

        let (done, wait) = tokio::sync::oneshot::channel();
        self.with_engine(move |state| {
            state
                .notifications
                .open_optional_mods(vec![group], Some(done));
            state.center_open = false;
        });

        wait.await.unwrap_or(OptionalModsOutcome::Launch)
    }

    async fn prompt_package_updates(
        &self,
        group: PackageUpdateGroup,
    ) -> Vec<oneclient_core::BrowserPackageUpdate> {
        let (done, wait) = tokio::sync::oneshot::channel();

        self.with_engine(move |state| {
            state
                .notifications
                .open_package_updates(vec![group], Some(done));
            state.center_open = false;
        });

        wait.await.unwrap_or_default()
    }

    pub fn apply_package_update(&self, update: oneclient_core::BrowserPackageUpdate) {
        if self.refuse_during_update_check(update.cluster_id) {
            return;
        }
        let actions = self.clone();
        let write = ClusterWrite::take(update.cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };

            let (result, session_id) = off_ui({
                let update = update.clone();
                async move {
                    let session = oneclient_events::GroupedProgressSession::start(
                        &state.services.events,
                        tf(
                            "oneclient.actions.package_update.updating",
                            &[&update.display_name],
                        ),
                    );
                    let child = session.child(
                        update.display_name.clone(),
                        1,
                        oneclient_events::TaskCategory::Packages,
                    );

                    let result = oneclient_core::apply_browser_package_update(
                        &update,
                        Some(&child),
                        &state.services.content(),
                    )
                    .await;

                    child.finish();
                    (result, session.detach())
                }
            })
            .await;

            let spec = match &result {
                Ok(_) => NotificationSpec {
                    title: t("oneclient.actions.package_update.updated.title").to_string(),
                    body: tf(
                        "oneclient.actions.package_update.updated.body",
                        &[&update.display_name, &update.latest_version_name],
                    ),
                    level: Level::Info,
                    icon: Some(IconType::DownloadCloud02),
                    progress: None,
                    actions: Vec::new(),
                    toast_only: true,
                },
                Err(err) => NotificationSpec {
                    title: t("oneclient.actions.update_failed").to_string(),
                    body: err.to_string(),
                    level: Level::Error,
                    icon: None,
                    progress: None,
                    actions: Vec::new(),
                    toast_only: false,
                },
            };

            actions.with_engine(|app| {
                app.notifications
                    .finish_grouped_as_actions(&mut app.inbox, session_id, Some(spec));
            });

            // A failed update stays in the list so the user can retry
            if result.is_ok() {
                actions.with_engine(|app| {
                    app.notifications
                        .resolve_package_update(update.cluster_id, &update.hash);
                });
                super::invalidate_cluster_queries().await;
            }
        });
    }

    /// The package stays marked out of date only the modal stops asking and
    /// only for this version
    pub fn skip_package_update(&self, cluster_id: ClusterId, hash: impl Into<String>) {
        let hash = hash.into();
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) = oneclient_core::skip_browser_package_update(
                cluster_id,
                &hash,
                &state.services.content(),
            )
            .await
            {
                tracing::warn!(error = %err, "failed to record a skipped package update");
            }

            actions.with_engine(|app| {
                app.notifications.resolve_package_update(cluster_id, &hash);
            });
            super::invalidate_cluster_queries().await;
        });
    }
}

fn group_by_cluster(mods: &[(ClusterId, OptionalModRef)]) -> Vec<(ClusterId, Vec<String>)> {
    let mut grouped: Vec<(ClusterId, Vec<String>)> = Vec::new();

    for (cluster_id, (_bundle_name, package_id)) in mods {
        match grouped.iter_mut().find(|(id, _)| id == cluster_id) {
            Some((_, package_ids)) => package_ids.push(package_id.clone()),
            None => grouped.push((*cluster_id, vec![package_id.clone()])),
        }
    }

    grouped
}

fn update_budget(manual: bool, launch_budget: Duration) -> Duration {
    if manual { Duration::MAX } else { launch_budget }
}

fn cluster_busy(cluster_id: ClusterId) -> Option<(&'static str, &'static str)> {
    if modpack_job_running(cluster_id) {
        return Some((
            t("oneclient.actions.launch.modpack_running.title"),
            t("oneclient.actions.launch.modpack_running.body"),
        ));
    }
    if oneclient_core::clusters::is_resetting(cluster_id) {
        return Some((
            t("oneclient.actions.launch.resetting.title"),
            t("oneclient.actions.launch.resetting.body"),
        ));
    }
    if oneclient_core::verify::is_verifying(cluster_id) {
        return Some((
            t("oneclient.actions.launch.verifying.title"),
            t("oneclient.actions.launch.verifying.body"),
        ));
    }
    None
}

async fn cluster_busy_elsewhere(cluster_id: ClusterId) -> Option<(&'static str, &'static str)> {
    if let Some(reason) = super::sync_actions::sync_launch_block(cluster_id).await {
        return Some((t("oneclient.actions.launch.syncing"), reason));
    }
    modpacks::modpack_job_in_shared_dir(cluster_id)
        .await
        .then_some((
            t("oneclient.actions.launch.shared_modpack.title"),
            t("oneclient.actions.launch.shared_modpack.body"),
        ))
}

#[derive(Clone, Copy, Default)]
struct UpdateCheck {
    found: bool,
    failed: bool,
    bundle_budget: Option<Duration>,
}

static UPDATE_CHECKS: Mutex<BTreeSet<ClusterId>> = Mutex::new(BTreeSet::new());

struct UpdateCheckClaim(ClusterId);

impl UpdateCheckClaim {
    fn take(cluster_id: ClusterId) -> Self {
        UPDATE_CHECKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster_id);
        Self(cluster_id)
    }
}

impl Drop for UpdateCheckClaim {
    fn drop(&mut self) {
        UPDATE_CHECKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

static CLUSTER_WRITES: Mutex<BTreeMap<ClusterId, usize>> = Mutex::new(BTreeMap::new());

struct ClusterWrite(ClusterId);

impl ClusterWrite {
    fn take(cluster_id: ClusterId) -> Self {
        *CLUSTER_WRITES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(cluster_id)
            .or_default() += 1;
        Self(cluster_id)
    }
}

impl Drop for ClusterWrite {
    fn drop(&mut self) {
        let mut writes = CLUSTER_WRITES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = writes.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                writes.remove(&self.0);
            }
        }
    }
}

fn cluster_writing(cluster_id: ClusterId) -> bool {
    CLUSTER_WRITES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains_key(&cluster_id)
}

#[must_use]
pub fn update_check_running(cluster_id: ClusterId) -> bool {
    UPDATE_CHECKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&cluster_id)
}

async fn launch(actions: &Actions, cluster_id: ClusterId, extra_jvm_arg: Option<String>) {
    let Ok(state) = launcher::state() else { return };
    let events = state.services.events.clone();

    events.game_stage(cluster_id, oneclient_events::LaunchStage::Checking);

    let current = match state.auth.default_account().await {
        Ok(Some(current)) => current,
        Ok(None) => {
            events.game_failed(
                cluster_id,
                t("oneclient.actions.launch.no_account").to_string(),
            );
            return;
        }
        Err(err) => {
            events.game_failed(cluster_id, format!("{err:#}"));
            return;
        }
    };

    let chosen = if extra_jvm_arg.is_some() {
        Ok(Some(current))
    } else {
        crate::account_prompt::choose_before_launch(actions, &state, cluster_id, current).await
    };
    let chosen = match chosen {
        Ok(Some(chosen)) => chosen,
        Ok(None) => {
            events.game_stage(cluster_id, oneclient_events::LaunchStage::Exited);
            return;
        }
        Err(err) => {
            events.game_failed(cluster_id, format!("{err:#}"));
            return;
        }
    };

    let was_signed_out = chosen.needs_sign_in();

    let account = match state.auth.account_for_launch(chosen.id).await {
        Ok(account) => account,
        Err(err) => {
            events.game_failed(cluster_id, format!("{err:#}"));
            return;
        }
    };

    // The renewal may have just signed the account out or back in the accounts
    // page and the status bar must pick that up while the game still starts
    if account.needs_sign_in() != was_signed_out {
        super::invalidate_auth_queries(None).await;
    }

    crate::microsoft_java::offer_for_pinned_cluster(actions, cluster_id).await;

    let _cloud_hold = actions.sync_before_launch(&state, cluster_id).await;
    actions.share_update_before_launch(&state, cluster_id).await;

    let content = state.services.content();
    tokio::spawn(async move {
        if let Err(err) = oneclient_content::packages::refresh_bad_mods(&content).await {
            tracing::warn!(%err, "bad mods list refresh failed, keeping the last one");
        }
        if let Err(err) = oneclient_content::packages::refresh_bad_modpacks(&content).await {
            tracing::warn!(%err, "bad modpacks list refresh failed, keeping the last one");
        }
    });

    // Before the game process never after Minecraft reads its mods once at
    // startup
    let Some(check) = actions.run_update_checks(&state, cluster_id, false).await else {
        events.game_stage(cluster_id, oneclient_events::LaunchStage::Exited);
        return;
    };

    // After the updates so the player never faces two modals at once
    if actions
        .resolve_optional_mods_before_launch(&state, cluster_id)
        .await
        == OptionalModsOutcome::Cancel
    {
        events.game_stage(cluster_id, oneclient_events::LaunchStage::Exited);
        return;
    }

    off_ui(async move {
        let extra = extra_jvm_arg.as_deref();
        if let Err(err) = oneclient_core::launch_cluster_with(
            &state,
            cluster_id,
            &account,
            true,
            extra,
            check.bundle_budget,
        )
        .await
        {
            // A missing file is the one failure the launcher can fix itself and a
            // path inside our metadata folder gives the user nothing to act on
            if err.indicates_missing_files() {
                repair_and_relaunch(&state, cluster_id, &account, err, extra).await;
                return;
            }

            events.game_failed(cluster_id, format!("{err:#}"));
        }
    })
    .await;
}

/// Only ever one retry if the game still will not start after a full rehash and
/// repair the problem is not missing files
async fn repair_and_relaunch(
    state: &std::sync::Arc<oneclient_core::LauncherState>,
    cluster_id: ClusterId,
    account: &oneclient_auth::MinecraftAccount,
    original: oneclient_core::LauncherError,
    extra_jvm_arg: Option<&str>,
) {
    let events = state.services.events.clone();

    tracing::warn!(
        cluster_id,
        "launch failed on a missing file; repairing: {original:#}"
    );
    events
        .notify(t("oneclient.actions.repair.started.title"))
        .body(t("oneclient.actions.repair.started.body"))
        .send();

    let report = match oneclient_core::verify_cluster_files(state, cluster_id).await {
        Ok(report) => report,
        Err(repair_err) => {
            tracing::error!(cluster_id, "repair failed: {repair_err:#}");
            // Lead with the original failure the repair failure explains why
            // it was not fixed
            events.game_failed(
                cluster_id,
                tf(
                    "oneclient.actions.repair.failed",
                    &[&format!("{original:#}"), &format!("{repair_err:#}")],
                ),
            );
            return;
        }
    };

    events
        .notify(t("oneclient.actions.repair.complete"))
        .body(report.summary())
        .send();

    if let Err(err) =
        oneclient_core::launch_cluster_with(state, cluster_id, account, true, extra_jvm_arg, None)
            .await
    {
        tracing::error!(cluster_id, "launch failed again after repair: {err:#}");
        events.game_failed(cluster_id, format!("{err:#}"));
    }
}

fn notify_import(events: &oneclient_events::EventBus, report: &LocalImportReport, deferred: bool) {
    let failed = report.failed.len();

    let Some(mut body) = (match report.imported.as_slice() {
        [] => None,
        [only] => Some(tf(
            "oneclient.actions.local_import.added.one",
            &[&only.file_name],
        )),
        rows => Some(tf(
            "oneclient.actions.local_import.added.other",
            &[&rows.len()],
        )),
    }) else {
        let reason = report.failed.first().map_or_else(
            || t("oneclient.actions.local_import.nothing_read").to_string(),
            |(_, err)| err.to_string(),
        );

        events
            .notify(t("oneclient.actions.import_failed"))
            .body(reason)
            .error()
            .send();
        return;
    };

    if failed > 0 {
        body = tf(
            "oneclient.actions.local_import.with_failed",
            &[&body, &failed],
        );
    }

    if deferred {
        body = tf("oneclient.actions.local_import.deferred", &[&body]);
    }

    if failed == 0 {
        events
            .notify(t("oneclient.actions.imported"))
            .body(body)
            .send();
        return;
    }

    events
        .notify(t("oneclient.actions.imported"))
        .body(body)
        .error()
        .send();
}

#[must_use = "the notification is not raised until `.send()` is called"]
pub struct NotificationBuilder {
    actions: Actions,
    spec: NotificationSpec,
}

impl NotificationBuilder {
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.spec.body = body.into();
        self
    }

    pub fn level(mut self, level: Level) -> Self {
        self.spec.level = level;
        self
    }

    pub fn info(self) -> Self {
        self.level(Level::Info)
    }

    pub fn error(self) -> Self {
        self.level(Level::Error)
    }

    pub fn icon(mut self, icon: IconType) -> Self {
        self.spec.icon = Some(icon);
        self
    }

    pub fn progress(mut self, current: u64, total: u64) -> Self {
        self.spec.progress = Some((current, total));
        self
    }

    pub fn action(mut self, action: NotificationAction) -> Self {
        self.spec.actions.push(action);
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = NotificationAction>) -> Self {
        self.spec.actions = actions.into_iter().collect();
        self
    }

    /// Marks the notice as ephemeral: it shows as a toast but never sticks
    /// around in the notification center
    pub fn toast_only(mut self) -> Self {
        self.spec.toast_only = true;
        self
    }

    pub fn send(self) {
        self.actions.push_notification(self.spec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_common::domain::ProviderId;

    fn update(hash: &str) -> oneclient_core::BrowserPackageUpdate {
        oneclient_core::BrowserPackageUpdate {
            cluster_id: 1,
            hash: hash.into(),
            provider: ProviderId::Modrinth,
            project_id: "sodium".into(),
            installed_version_id: "v1".into(),
            installed_version_name: "1.0".into(),
            latest_version_id: "v2".into(),
            latest_version_name: "2.0".into(),
            display_name: "Sodium".into(),
            skipped: false,
        }
    }

    #[test]
    fn skip_mode_launches_without_asking_or_installing() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::Skip, vec![update("a")]),
            LaunchUpdatePlan::Nothing,
        );
    }

    #[test]
    fn automatic_mode_installs_without_asking() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::Automatic, vec![update("a")]),
            LaunchUpdatePlan::Apply(vec![update("a")]),
        );
    }

    #[test]
    fn prompt_mode_is_the_default_and_asks() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::default(), vec![update("a")]),
            LaunchUpdatePlan::Prompt(vec![update("a")]),
        );
    }

    #[test]
    fn a_cluster_that_was_never_checked_is_due() {
        assert!(BundleCheckLog::default().due(1, Instant::now()));
    }

    #[test]
    fn a_relaunch_inside_the_window_reuses_the_last_check() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(!log.due(1, now));
        assert!(!log.due(1, now + BUNDLE_CHECK_INTERVAL / 2));
    }

    #[test]
    fn the_window_reopens_once_the_interval_has_passed() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(log.due(1, now + BUNDLE_CHECK_INTERVAL));
        assert!(log.due(1, now + BUNDLE_CHECK_INTERVAL * 2));
    }

    #[test]
    fn clusters_are_throttled_independently() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(!log.due(1, now));
        assert!(log.due(2, now));
    }

    #[test]
    fn nothing_pending_never_opens_a_modal() {
        for mode in PackageUpdateMode::ALL.iter().copied() {
            assert_eq!(
                plan_launch_updates(mode, Vec::new()),
                LaunchUpdatePlan::Nothing,
                "{mode:?} must not hold a launch up over an empty list",
            );
        }
    }

    const JDK_25: &str = r"C:\jdk-25\bin\javaw.exe";

    fn profile(name: &str, java_path: Option<&str>) -> GameSettingsProfile {
        GameSettingsProfile {
            name: name.into(),
            java_path: java_path.map(Into::into),
            ..GameSettingsProfile::default_global_profile()
        }
    }

    fn cluster(id: i64, name: &str, profile_name: Option<&str>, user_created: bool) -> Cluster {
        Cluster {
            id,
            name: name.into(),
            folder_name: name.into(),
            setting_profile_name: profile_name.map(Into::into),
            mc_version: "26.2".into(),
            mc_loader: oneclient_common::domain::GameLoader::Fabric,
            mc_loader_version: None,
            stage: ClusterStage::default(),
            created_at: None,
            last_played: None,
            overall_played: Duration::ZERO,
            linked_modpack_hash: None,
            kind: oneclient_db::models::ClusterKind::OneClient,
            user_created,
            description: None,
            tags: Vec::new(),
            cover_path: None,
            dir_target: Default::default(),
            takes_bundles: false,
        }
    }

    #[test]
    fn a_runtime_nobody_pinned_is_free_to_go() {
        let profiles = vec![profile("26.2 Fabric", None)];
        let clusters = vec![cluster(1, "26.2 Fabric", Some("26.2 Fabric"), false)];

        assert!(clusters_pinned_to_java(&profiles, &clusters, JDK_25).is_empty());
    }

    #[test]
    fn a_pinned_runtime_is_reported_under_its_cluster_name() {
        let profiles = vec![profile("26.2 Fabric", Some(JDK_25))];
        let clusters = vec![cluster(1, "26.2 Fabric", Some("26.2 Fabric"), false)];

        assert_eq!(
            clusters_pinned_to_java(&profiles, &clusters, JDK_25),
            vec!["26.2 OneClient Fabric".to_string()],
        );
    }

    #[test]
    fn only_the_runtime_being_removed_counts() {
        let profiles = vec![
            profile("21 pinned", Some(r"C:\jdk-21\bin\javaw.exe")),
            profile("25 pinned", Some(JDK_25)),
        ];
        let clusters = vec![
            cluster(1, "Old pack", Some("21 pinned"), true),
            cluster(2, "New pack", Some("25 pinned"), true),
        ];

        assert_eq!(
            clusters_pinned_to_java(&profiles, &clusters, JDK_25),
            vec!["New pack".to_string()],
        );
    }

    #[test]
    fn every_cluster_holding_the_runtime_is_named() {
        let profiles = vec![profile("a", Some(JDK_25)), profile("b", Some(JDK_25))];
        let clusters = vec![
            cluster(1, "Alpha", Some("a"), true),
            cluster(2, "Beta", Some("b"), true),
        ];

        assert_eq!(
            clusters_pinned_to_java(&profiles, &clusters, JDK_25),
            vec!["Alpha".to_string(), "Beta".to_string()],
        );
    }

    #[test]
    fn the_profile_of_a_deleted_cluster_does_not_hold_the_runtime() {
        let profiles = vec![
            profile("1.8.9 Forge", Some(JDK_25)),
            profile("26.2 Fabric", None),
        ];
        let clusters = vec![cluster(1, "26.2 Fabric", Some("26.2 Fabric"), false)];

        assert!(clusters_pinned_to_java(&profiles, &clusters, JDK_25).is_empty());
        assert!(clusters_pinned_to_java(&profiles, &[], JDK_25).is_empty());
    }

    #[test]
    fn every_cluster_sharing_a_pinned_profile_is_named() {
        let profiles = vec![profile("shared", Some(JDK_25))];
        let clusters = vec![
            cluster(1, "Alpha", Some("shared"), true),
            cluster(2, "Beta", Some("shared"), true),
        ];

        assert_eq!(
            clusters_pinned_to_java(&profiles, &clusters, JDK_25),
            vec!["Alpha".to_string(), "Beta".to_string()],
        );
    }
}
