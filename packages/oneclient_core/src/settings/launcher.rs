use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use oneclient_cluster::GameSettingsProfile;
use oneclient_cluster::profiles::{list_named_profiles, upsert_named_profile};
use oneclient_db::DbPool;
use oneclient_db::dao::applied_migration as migration_dao;

use crate::LauncherResult;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewLayout {
    #[default]
    Grid,
    List,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LaunchBehaviour {
    #[default]
    KeepVisible,
    HideWhilePlaying,
    CloseLauncher,
}

impl LaunchBehaviour {
    pub const ALL: [Self; 3] = [
        Self::KeepVisible,
        Self::HideWhilePlaying,
        Self::CloseLauncher,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::KeepVisible => "Keep visible",
            Self::HideWhilePlaying => "Hide while playing",
            Self::CloseLauncher => "Close completely",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ViewState {
    pub layout: ViewLayout,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub filters: BTreeMap<String, String>,
}

pub const CURRENT_SETTINGS_VERSION: u32 = 3;

const LEGACY_DEFAULT_MEM_MAX: u32 = 4096;

const PRE_V3_MIN_DEFAULT_MEM_MAX: u32 = 2048;

/// Newest game log lines kept in memory for the live log view, `0` keeps the
/// whole session. The full log is always on disk either way
pub const DEFAULT_LIVE_LOG_LINES: usize = 20_000;

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct LauncherSettings {
    pub settings_version: u32,
    pub log_debug: bool,
    pub auto_update: bool,
    pub crash_reporting: bool,
    pub discord_enabled: bool,
    pub max_concurrent_requests: usize,
    pub global_game_settings: GameSettingsProfile,
    pub allow_parallel_running_clusters: bool,
    pub launch_behaviour: LaunchBehaviour,
    pub open_game_log_on_launch: bool,
    pub live_log_lines: usize,
    pub run_in_background: bool,
    pub show_tray_icon: bool,
    pub dynamic_background_enabled: bool,
    pub start_maximized: bool,
    /// Windows only: `None` detects whether the GPU needs the frame-style workaround,
    /// `Some(true)`/`Some(false)` forces it on or off
    pub window_frame_fix: Option<bool>,
    pub animations_enabled: bool,
    pub theme: String,
    pub accent_color: Option<String>,
    pub language: Option<String>,
    pub view_states: BTreeMap<String, ViewState>,
    pub seen_onboarding: bool,
    pub skip_microsoft_java: bool,
    pub microsoft_java_migrated: bool,
    pub accepted_tos_version: u32,
    pub accepted_privacy_version: u32,
    pub declined_tos: bool,
    pub seen_versions: Vec<String>,
    pub seen_changelog_version: Option<String>,
    pub acknowledged_disable_warnings: Vec<String>,
    pub pending_release_migrations: Vec<String>,
    pub modrinth_api_key: Option<String>,
    pub curseforge_api_key: Option<String>,
    pub custom_api_endpoint: Option<String>,
    pub custom_meta_url_base: Option<String>,
    pub custom_plus_endpoint: Option<String>,
    pub nightly_bundles: bool,
    pub cloud_sync: Option<bool>,
    pub data_dir: Option<PathBuf>,
    pub previous_data_dir: Option<PathBuf>,
}

impl LauncherSettings {
    pub fn view_state(&self, key: &str) -> ViewState {
        self.view_states.get(key).cloned().unwrap_or_default()
    }

    pub fn set_view_state(&mut self, key: impl Into<String>, state: ViewState) {
        self.view_states.insert(key.into(), state);
    }
}

impl LauncherSettings {
    /// Brings a file written by an older launcher up to the current defaults
    pub fn migrate(&mut self) {
        if self.settings_version < 2 {
            // Had no toggle so a saved `false` was never the user's choice
            // dedicated clusters plus one shared cluster may now run together
            self.allow_parallel_running_clusters = true;
        }
        if self.settings_version < 3 {
            self.forget_stored_default_memory(pre_v3_stored_default(
                oneclient_common::total_ram_mb(),
            ));
        }
        self.settings_version = CURRENT_SETTINGS_VERSION;
    }

    fn forget_stored_default_memory(&mut self, default_mb: u32) {
        let mem_max = &mut self.global_game_settings.mem_max;
        if is_stored_default_memory(*mem_max, default_mb) {
            *mem_max = None;
        }
    }
}

fn is_stored_default_memory(mem_max: Option<u32>, default_mb: u32) -> bool {
    matches!(mem_max, Some(mb) if mb == LEGACY_DEFAULT_MEM_MAX || mb == default_mb)
}

fn pre_v3_stored_default(total_mb: u32) -> u32 {
    oneclient_common::default_mem_max_for_total(total_mb).max(PRE_V3_MIN_DEFAULT_MEM_MAX)
}

const PROFILE_MEMORY_REPAIR_ID: &str = "forget-stored-default-profile-mem-max";

pub(crate) async fn forget_stored_default_profile_memory(db: &DbPool) -> LauncherResult<()> {
    forget_stored_default_profile_memory_for(
        db,
        pre_v3_stored_default(oneclient_common::total_ram_mb()),
    )
    .await
}

async fn forget_stored_default_profile_memory_for(
    db: &DbPool,
    default_mb: u32,
) -> LauncherResult<()> {
    if migration_dao::is_applied(db, PROFILE_MEMORY_REPAIR_ID).await? {
        return Ok(());
    }

    for mut profile in list_named_profiles(db).await? {
        if profile.is_global() || !is_stored_default_memory(profile.mem_max, default_mb) {
            continue;
        }
        tracing::info!(
            profile = %profile.name,
            mem_max = ?profile.mem_max,
            "clearing a stored default heap so the profile follows global"
        );
        profile.mem_max = None;
        upsert_named_profile(db, &profile).await?;
    }

    migration_dao::mark_applied(db, PROFILE_MEMORY_REPAIR_ID).await?;
    Ok(())
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            settings_version: CURRENT_SETTINGS_VERSION,
            log_debug: false,
            auto_update: true,
            crash_reporting: true,
            discord_enabled: true,
            max_concurrent_requests: 25,
            global_game_settings: GameSettingsProfile::default_global_profile(),
            allow_parallel_running_clusters: true,
            launch_behaviour: LaunchBehaviour::default(),
            open_game_log_on_launch: true,
            live_log_lines: DEFAULT_LIVE_LOG_LINES,
            // Mac apps stay in the Dock when their window closes
            run_in_background: cfg!(target_os = "macos"),
            show_tray_icon: true,
            dynamic_background_enabled: true,
            start_maximized: false,
            window_frame_fix: None,
            animations_enabled: true,
            theme: "dark".to_string(),
            accent_color: None,
            language: None,
            view_states: BTreeMap::new(),
            seen_onboarding: false,
            skip_microsoft_java: false,
            microsoft_java_migrated: false,
            accepted_tos_version: 0,
            accepted_privacy_version: 0,
            declined_tos: false,
            seen_versions: Vec::new(),
            seen_changelog_version: None,
            acknowledged_disable_warnings: Vec::new(),
            pending_release_migrations: Vec::new(),
            modrinth_api_key: None,
            curseforge_api_key: None,
            custom_api_endpoint: None,
            custom_meta_url_base: None,
            custom_plus_endpoint: None,
            nightly_bundles: false,
            cloud_sync: None,
            data_dir: None,
            previous_data_dir: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn migrated(mem_max: Option<u32>, default_mb: u32) -> Option<u32> {
        let mut settings = LauncherSettings::default();
        settings.global_game_settings.mem_max = mem_max;
        settings.forget_stored_default_memory(default_mb);
        settings.global_game_settings.mem_max
    }

    #[test]
    fn only_a_stored_default_heap_is_cleared() {
        assert_eq!(migrated(Some(4096), 3072), None);
        assert_eq!(migrated(Some(3072), 3072), None);
        assert_eq!(migrated(Some(6144), 3072), Some(6144));
    }

    #[test]
    fn a_pre_v3_small_machine_default_is_cleared() {
        assert_eq!(pre_v3_stored_default(3987), 2048);
        assert_eq!(migrated(Some(2048), pre_v3_stored_default(3987)), None);
        assert_eq!(
            migrated(Some(1536), pre_v3_stored_default(3987)),
            Some(1536)
        );
        assert_eq!(pre_v3_stored_default(16290), 4096);
    }

    async fn profile_with_memory(db: &DbPool, name: &str, mem_max: Option<u32>) {
        let mut profile = GameSettingsProfile::default_global_profile();
        profile.name = name.into();
        profile.mem_max = mem_max;
        upsert_named_profile(db, &profile).await.unwrap();
    }

    async fn stored_memory(db: &DbPool) -> Vec<(String, Option<u32>)> {
        list_named_profiles(db)
            .await
            .unwrap()
            .into_iter()
            .map(|profile| (profile.name, profile.mem_max))
            .collect()
    }

    #[tokio::test]
    async fn only_stored_default_profile_heaps_are_cleared_once() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let db = &state.services.db;
        let default_mb = pre_v3_stored_default(3987);

        profile_with_memory(db, "a-stored-default", Some(2048)).await;
        profile_with_memory(db, "b-legacy-default", Some(4096)).await;
        profile_with_memory(db, "c-user-lower", Some(1536)).await;
        profile_with_memory(db, "d-user-higher", Some(3072)).await;
        profile_with_memory(db, "e-inherits", None).await;

        forget_stored_default_profile_memory_for(db, default_mb)
            .await
            .unwrap();
        assert_eq!(
            stored_memory(db).await,
            vec![
                ("a-stored-default".into(), None),
                ("b-legacy-default".into(), None),
                ("c-user-lower".into(), Some(1536)),
                ("d-user-higher".into(), Some(3072)),
                ("e-inherits".into(), None),
            ]
        );

        profile_with_memory(db, "a-stored-default", Some(2048)).await;
        forget_stored_default_profile_memory_for(db, default_mb)
            .await
            .unwrap();
        assert_eq!(
            stored_memory(db).await[0],
            ("a-stored-default".into(), Some(2048))
        );
    }
}
