//! Core operations go onto freya's UI-thread executor radio state is `!Send`
//!
//! Always `spawn_global` never `spawn` Freya's `spawn` cancels the task when
//! the calling component unmounts this work is app-scoped not component-scoped

mod cloud_sync;
pub use cloud_sync::{
    CloudSignal, cloud_engine, cloud_sync_signal, forget_deleted_cluster, load_sync_left_out,
};
mod external_import;
pub use external_import::{AlternativePick, ExternalImportJob, imports_to_confirm, imports_unfinished};
mod modpacks;
mod packages;

pub(crate) use crate::utils::listed;
pub use modpacks::remember_reviewed_pack;
use oneclient_core::busy::{ClusterWrite, ImportSlot, UpdateCheckClaim, cluster_writing};
pub use oneclient_core::busy::{exporting, modpack_job_running, update_check_running};
mod release_migration;
mod share;
mod undo;
mod updates;
pub use share::{
    add_collaborator, load_collaborators, load_embedded_files, load_is_shared, load_owner_check,
    load_setting_files, measure_share, remove_collaborator,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use freya::prelude::spawn_global;
use freya::query::QueriesStorage;
use freya::radio::RadioStation;
use oneclient_cluster::{ClusterStage, GameSettingsProfile, ProfileUpdate};
use oneclient_common::domain::{ContentType, GraphicsBackend, ProviderId};
use oneclient_content::packages::{LiveSync, LocalImportReport, ModLookup};
use oneclient_core::BUNDLE_APPLY_BUDGET;
use oneclient_core::relocate::RelocationPlan;
use oneclient_core::settings::LauncherSettings;
use oneclient_core::settings::store::{save_current_settings_and_apply, save_global_profile};
use oneclient_db::models::ClusterId;
use oneclient_events::{Answer, Choice, Level, Prompt};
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
/// How often a folder copy looks whether the import before it is done
const IMPORT_RETRY: Duration = Duration::from_millis(500);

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
        }
    }

    pub(super) fn nudge(&self, signal: PumpSignal) {
        let _ = self.pump.send(signal);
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
        if self
            .mutate_settings(|s| s.nightly_bundles = enabled)
            .is_none()
        {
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
            match oneclient_core::game::write_graphics_backend(&state, &game_dir, backend).await {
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
        // Started once this copy is over: both can write to the shared folder
        then: Vec<ExternalImportJob>,
    ) {
        let folder_name = folder_name.into();
        let actions = self.clone();
        let upcoming = external_import::UpcomingImport::new();
        spawn_global(async move {
            // Until the imports after it have started
            let _upcoming = upcoming;
            let Ok(state) = launcher::state() else { return };
            // A game started now could open a world that is still being copied,
            // and another import finishing meanwhile must not allow one
            external_import::FOLDER_COPY_WAITING.store(true, Ordering::Release);
            actions.set_importing(true);
            let slot = loop {
                match ImportSlot::claim() {
                    Ok(slot) => break slot,
                    Err(_) => tokio::time::sleep(IMPORT_RETRY).await,
                }
            };
            external_import::FOLDER_COPY_WAITING.store(false, Ordering::Release);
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
            drop(slot);
            actions.set_importing(oneclient_core::busy::import_running());
            // Setup's own imports go before a modpack that queued up meanwhile
            if then.is_empty() {
                actions.resume_imports();
            } else {
                actions.import_external_instances(then);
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

            let blocked = match oneclient_core::clusters::java_runtime_in_use(&state, &path).await {
                Ok(Some(oneclient_core::clusters::JavaInUse::Global)) => {
                    Some(t("oneclient.actions.java.remove_blocked.global").to_string())
                }
                Ok(Some(oneclient_core::clusters::JavaInUse::Clusters(pinned))) => Some(tf(
                    "oneclient.actions.java.remove_blocked.body",
                    &[&pinned.join(", ")],
                )),
                Ok(None) => None,
                Err(err) => {
                    tracing::error!("could not check whether the java runtime is in use: {err:#}");
                    None
                }
            };
            if let Some(body) = blocked {
                events
                    .notify(t("oneclient.actions.java.remove_blocked.title"))
                    .body(body)
                    .error()
                    .send();
                return;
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
        if !self.station.peek().center_open {
            return;
        }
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
            state
                .notifications
                .open_cluster_update(&state.inbox, summaries, from_toast);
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
            oneclient_core::install::skip_optional_mods(&state, &mods).await;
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
                let outcome = oneclient_core::install::enable_optional_mods(
                    &state,
                    &mods,
                    t("oneclient.actions.optional_mods.adding"),
                    t("oneclient.actions.optional_mods.enabling"),
                )
                .await;
                (outcome.installed, outcome.failed)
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
        if self.station.peek().game.is_checking_updates(cluster_id)
            || oneclient_core::busy::update_check_running(cluster_id)
        {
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

        let claim = oneclient_core::busy::LaunchClaim::take(cluster_id);
        let station = self.station;
        let actions = self.clone();
        spawn_global(async move {
            let _claim = claim;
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

        let Some(claim) = UpdateCheckClaim::take(cluster_id) else {
            self.refuse_during_update_check(cluster_id);
            return None;
        };
        let begun = self
            .station
            .clone()
            .write_channel(AppChannel::Game)
            .game
            .begin_update_check(cluster_id);
        if begun {
            return Some(claim);
        }
        let playing = {
            let game = &self.station.peek().game;
            game.is_running(cluster_id)
                || game.is_active(cluster_id)
                || game.is_launch_pending(cluster_id)
        };
        if playing {
            self.notify(t("oneclient.actions.update_check.running.title"))
                .body(t("oneclient.actions.update_check.running.body"))
                .send();
        } else {
            self.notify(t("oneclient.actions.update_check.busy.title"))
                .body(t("oneclient.actions.update_check.busy.body"))
                .send();
        }
        None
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
            let prefetch_state = state.clone();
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

            off_ui(async move {
                oneclient_core::game::prefetch_bundle_updates_for_last_played(&prefetch_state)
                    .await;
            })
            .await;
        });
    }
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
    use oneclient_core::busy::Busy;
    let state = launcher::state().ok()?;
    match oneclient_core::busy::launch_block(&state, cluster_id).await? {
        Busy::Syncing => Some((
            t("oneclient.actions.launch.syncing"),
            t("oneclient.sync_actions.launch_block.this"),
        )),
        Busy::SharedSync => Some((
            t("oneclient.actions.launch.syncing"),
            t("oneclient.sync_actions.launch_block.other"),
        )),
        Busy::Importing => Some((
            t("oneclient.app.launch.importing"),
            t("oneclient.actions.launch.importing.body"),
        )),
        Busy::SharedModpackJob => Some((
            t("oneclient.actions.launch.shared_modpack.title"),
            t("oneclient.actions.launch.shared_modpack.body"),
        )),
        _ => cluster_busy(cluster_id),
    }
}

#[derive(Clone, Copy, Default)]
struct UpdateCheck {
    found: bool,
    failed: bool,
    bundle_budget: Option<Duration>,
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

    tokio::spawn(oneclient_core::game::refresh_bad_lists(
        state.services.content(),
    ));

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
        if let Err(err) = oneclient_core::launch_cluster_or_repair(
            &state,
            cluster_id,
            &account,
            true,
            extra_jvm_arg.as_deref(),
            check.bundle_budget,
            &LAUNCH_TEXT,
        )
        .await
        {
            let message = err
                .downcast_ref::<oneclient_core::LauncherError>()
                .map_or_else(|| format!("{err:#}"), |err| format!("{err:#}"));
            events.game_failed(cluster_id, message);
        }
    })
    .await;
}

const LAUNCH_TEXT: oneclient_core::LaunchText = oneclient_core::LaunchText {
    started_title: || t("oneclient.actions.repair.started.title").to_string(),
    started_body: || t("oneclient.actions.repair.started.body").to_string(),
    complete_title: || t("oneclient.actions.repair.complete").to_string(),
    failed: |original, repair| tf("oneclient.actions.repair.failed", &[&original, &repair]),
    bundles_late_title: || t("oneclient.actions.launch_mods_late.title").to_string(),
    bundles_late_body: |names| tf("oneclient.actions.launch_mods_late.body", &[&names]),
    bundles_late_wait: || t("oneclient.actions.launch_updates_slow.wait").to_string(),
    bundles_late_play: || t("oneclient.actions.launch_updates_slow.play").to_string(),
    bundles_missing_title: || t("oneclient.actions.launch_mods_missing.title").to_string(),
    bundles_missing_body: |names| tf("oneclient.actions.launch_mods_missing.body", &[&names]),
};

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
