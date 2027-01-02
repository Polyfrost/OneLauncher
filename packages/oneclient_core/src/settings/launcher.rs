use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use oneclient_cluster::GameSettingsProfile;

pub const INSTANCE_CONTENT_VIEW_KEY: &str = "cluster.content";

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
    pub hide_title_bar_buttons: bool,
    /// Windows only: `None` detects whether the GPU needs the frame-style workaround,
    /// `Some(true)`/`Some(false)` forces it on or off
    pub window_frame_fix: Option<bool>,
    pub animations_enabled: bool,
    pub high_contrast: bool,
    pub controller_navigation: bool,
    pub fullscreen_workspaces: bool,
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
        self.migrate_instance_content_views();
        self.settings_version = CURRENT_SETTINGS_VERSION;
    }

    fn migrate_instance_content_views(&mut self) {
        // Prefer the old package view when settings for different pages disagree.
        let old_keys = [
            "cluster.packages",
            "cluster.worlds",
            "cluster.datapacks",
            "cluster.screenshots",
        ];
        if !self.view_states.contains_key(INSTANCE_CONTENT_VIEW_KEY)
            && let Some(layout) = old_keys
                .into_iter()
                .find_map(|key| self.view_states.get(key).map(|view| view.layout))
        {
            self.set_view_state(
                INSTANCE_CONTENT_VIEW_KEY,
                ViewState {
                    layout,
                    ..ViewState::default()
                },
            );
        }

        // New Mods edits must never count as a legacy shared preference.
        let Some(packages) = self.view_states.get("cluster.packages").cloned() else {
            return;
        };
        let sort = packages.sort.clone();
        self.view_states
            .entry("cluster.mods".into())
            .or_insert(packages);
        if let Some(sort) = sort {
            for key in ["cluster.shaders", "cluster.textures"] {
                self.view_states
                    .entry(key.to_string())
                    .or_insert_with(|| ViewState {
                        sort: Some(sort.clone()),
                        ..ViewState::default()
                    });
            }
        }
    }

    fn forget_stored_default_memory(&mut self, default_mb: u32) {
        let mem_max = &mut self.global_game_settings.mem_max;
        if mem_max.is_some_and(|mb| is_stored_default(mb, default_mb)) {
            *mem_max = None;
        }
    }
}

fn pre_v3_stored_default(total_mb: u32) -> u32 {
    oneclient_common::default_mem_max_for_total(total_mb).max(PRE_V3_MIN_DEFAULT_MEM_MAX)
}

fn is_stored_default(mb: u32, default_mb: u32) -> bool {
    mb == LEGACY_DEFAULT_MEM_MAX || mb == default_mb
}

/// Whether an instance's own memory looks like a default an older launcher copied into it and is
/// more than this machine gets today. The user may have picked the same number, so only ask.
#[must_use]
pub fn is_outdated_default_memory(mb: u32, total_mb: u32) -> bool {
    is_stored_default(mb, pre_v3_stored_default(total_mb))
        && mb > oneclient_common::default_mem_max_for_total(total_mb)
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
            hide_title_bar_buttons: false,
            window_frame_fix: None,
            animations_enabled: true,
            high_contrast: false,
            controller_navigation: true,
            fullscreen_workspaces: true,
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

    #[test]
    fn only_a_copied_default_above_todays_is_outdated() {
        assert!(is_outdated_default_memory(4096, 3987));
        assert!(is_outdated_default_memory(2048, 3987));
        assert!(!is_outdated_default_memory(3072, 3987));
        assert!(!is_outdated_default_memory(1536, 3987));
        assert!(is_outdated_default_memory(4096, 7900));
        assert!(!is_outdated_default_memory(4096, 16290));
    }
}
