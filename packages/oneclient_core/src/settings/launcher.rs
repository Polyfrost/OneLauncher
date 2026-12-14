use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use oneclient_cluster::GameSettingsProfile;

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

/// Newest game log lines kept in memory for the live log view, `0` keeps the
/// whole session. The full log is always on disk either way
pub const DEFAULT_LIVE_LOG_LINES: usize = 20_000;

/// Launcher UI scale in percent, applied on top of the OS display scale
pub const MIN_UI_SCALE: u32 = 75;
pub const MAX_UI_SCALE: u32 = 150;
pub const DEFAULT_UI_SCALE: u32 = 100;
pub const UI_SCALE_STEP: u32 = 5;

/// Every scale the settings page offers, from [`MIN_UI_SCALE`] to [`MAX_UI_SCALE`]
pub fn ui_scale_steps() -> impl Iterator<Item = u32> {
    (MIN_UI_SCALE..=MAX_UI_SCALE).step_by(UI_SCALE_STEP as usize)
}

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
    pub ui_scale: u32,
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
    pub data_dir: Option<PathBuf>,
    pub previous_data_dir: Option<PathBuf>,
}

impl LauncherSettings {
    pub fn view_state(&self, key: &str) -> ViewState {
        self.view_states.get(key).cloned().unwrap_or_default()
    }

    /// The UI scale in percent on the [`ui_scale_steps`] grid, even if the file was edited by hand
    #[must_use]
    pub fn ui_scale_percent(&self) -> u32 {
        let clamped = self.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        (clamped + UI_SCALE_STEP / 2) / UI_SCALE_STEP * UI_SCALE_STEP
    }

    #[must_use]
    pub fn ui_scale_factor(&self) -> f64 {
        f64::from(self.ui_scale_percent()) / 100.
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
            self.forget_stored_default_memory(oneclient_common::default_mem_max());
        }
        self.settings_version = CURRENT_SETTINGS_VERSION;
    }

    fn forget_stored_default_memory(&mut self, default_mb: u32) {
        let mem_max = &mut self.global_game_settings.mem_max;
        if matches!(*mem_max, Some(mb) if mb == LEGACY_DEFAULT_MEM_MAX || mb == default_mb) {
            *mem_max = None;
        }
    }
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
            ui_scale: DEFAULT_UI_SCALE,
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
    fn ui_scale_defaults_to_100_percent() {
        let settings = LauncherSettings::default();
        assert_eq!(settings.ui_scale, 100);
        assert!((settings.ui_scale_factor() - 1.).abs() < f64::EPSILON);

        let old_file: LauncherSettings =
            serde_json::from_str(r#"{"start_maximized":true}"#).unwrap();
        assert_eq!(old_file.ui_scale, DEFAULT_UI_SCALE);
    }

    #[test]
    fn ui_scale_factor_is_clamped() {
        let scaled = |ui_scale| {
            LauncherSettings {
                ui_scale,
                ..LauncherSettings::default()
            }
            .ui_scale_factor()
        };
        assert!((scaled(0) - 0.75).abs() < f64::EPSILON);
        assert!((scaled(125) - 1.25).abs() < f64::EPSILON);
        assert!((scaled(400) - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn off_grid_ui_scale_snaps_to_a_step() {
        let percent = |ui_scale| {
            LauncherSettings {
                ui_scale,
                ..LauncherSettings::default()
            }
            .ui_scale_percent()
        };
        assert_eq!(percent(103), 105);
        assert_eq!(percent(102), 100);
        assert_eq!(percent(149), 150);
        assert_eq!(percent(76), 75);
        assert_eq!(percent(10), MIN_UI_SCALE);
        assert_eq!(percent(1000), MAX_UI_SCALE);
        let steps: Vec<u32> = ui_scale_steps().collect();
        assert!((0..300).all(|value| steps.contains(&percent(value))));
    }

    #[test]
    fn ui_scale_steps_cover_the_range() {
        let steps: Vec<u32> = ui_scale_steps().collect();
        assert_eq!(steps.first(), Some(&MIN_UI_SCALE));
        assert_eq!(steps.last(), Some(&MAX_UI_SCALE));
        assert!(steps.contains(&DEFAULT_UI_SCALE));
        assert_eq!(steps.len(), 16);
    }
}
