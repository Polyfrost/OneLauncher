use serde::{Deserialize, Serialize};

use oneclient_db::models::SettingProfileRow;

pub const GLOBAL_PROFILE_NAME: &str = "Global";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameSettingsProfile {
    pub name: String,
    pub java_path: Option<String>,
    pub resolution: Option<Resolution>,
    pub force_fullscreen: Option<bool>,
    pub mem_max: Option<u32>,
    pub launch_args: Option<String>,
    pub game_args: Option<String>,
    pub launch_env: Option<String>,
    pub hook_pre: Option<String>,
    pub hook_wrapper: Option<String>,
    pub hook_post: Option<String>,
    pub os_extra: Option<SettingsOsExtra>,
    /// Never applies to bundle content
    pub browser_update_mode: Option<PackageUpdateMode>,
    /// Copy mods into the instance instead of linking them from the cache
    pub copy_mod_files: Option<bool>,
}

// `Resolution` lives in oneclient_common the launch-argument builder needs it
// and cannot depend on the launcher settings
pub use oneclient_common::Resolution;
pub use oneclient_common::domain::PackageUpdateMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsOsExtra {
    #[cfg(target_os = "linux")]
    pub enable_gamemode: Option<bool>,
    #[cfg(target_os = "linux")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_mangohud: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(flatten)]
    pub unknown: serde_json::Map<String, serde_json::Value>,
}

impl Default for SettingsOsExtra {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            enable_gamemode: Some(true),
            #[cfg(target_os = "linux")]
            enable_mangohud: None,
            gpu: None,
            unknown: serde_json::Map::new(),
        }
    }
}

impl GameSettingsProfile {
    pub fn default_global_profile() -> Self {
        Self {
            name: GLOBAL_PROFILE_NAME.into(),
            java_path: None,
            resolution: None,
            force_fullscreen: Some(false),
            mem_max: None,
            launch_args: None,
            game_args: None,
            launch_env: None,
            hook_pre: None,
            hook_wrapper: None,
            hook_post: None,
            os_extra: Some(SettingsOsExtra::default()),
            browser_update_mode: Some(PackageUpdateMode::default()),
            copy_mod_files: Some(false),
        }
    }

    pub fn gpu(&self) -> Option<&str> {
        self.os_extra.as_ref()?.gpu.as_deref()
    }

    pub fn is_global(&self) -> bool {
        self.name == GLOBAL_PROFILE_NAME
    }

    pub fn merge_global(&mut self, global: &Self) {
        if self.java_path.is_none() {
            self.java_path = global.java_path.clone();
        }
        if self.resolution.is_none() {
            self.resolution = global.resolution;
        }
        if self.force_fullscreen.is_none() {
            self.force_fullscreen = global.force_fullscreen;
        }
        if self.mem_max.is_none() {
            self.mem_max = global.mem_max;
        }
        if self.launch_args.is_none() {
            self.launch_args = global.launch_args.clone();
        }
        if self.game_args.is_none() {
            self.game_args = global.game_args.clone();
        }
        if self.launch_env.is_none() {
            self.launch_env = global.launch_env.clone();
        }
        if self.hook_pre.is_none() {
            self.hook_pre = global.hook_pre.clone();
        }
        if self.hook_wrapper.is_none() {
            self.hook_wrapper = global.hook_wrapper.clone();
        }
        if self.hook_post.is_none() {
            self.hook_post = global.hook_post.clone();
        }
        match self.os_extra.as_mut() {
            None => self.os_extra = global.os_extra.clone(),
            Some(own) => own.gpu = global.gpu().map(str::to_owned),
        }
        if self.browser_update_mode.is_none() {
            self.browser_update_mode = global.browser_update_mode;
        }
        if self.copy_mod_files.is_none() {
            self.copy_mod_files = global.copy_mod_files;
        }
    }

    /// Hook commands and the launch environment saved by another OS are
    /// dropped so they inherit this install's global profile instead
    pub fn from_row(row: SettingProfileRow) -> crate::ClusterResult<Self> {
        let here = row
            .saved_on_os
            .as_deref()
            .is_none_or(|os| os == std::env::consts::OS);
        let here_only = |value: Option<String>| value.filter(|_| here);
        Ok(Self {
            name: row.name,
            java_path: row.java_path,
            resolution: row
                .resolution
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
            force_fullscreen: row.force_fullscreen.map(|v| v != 0),
            mem_max: row.mem_max.map(|v| v as u32),
            launch_args: row.launch_args,
            game_args: row.game_args,
            launch_env: here_only(row.launch_env),
            hook_pre: here_only(row.hook_pre),
            hook_wrapper: here_only(row.hook_wrapper),
            hook_post: here_only(row.hook_post),
            os_extra: row
                .os_extra
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
            // Unrecognised values inherit rather than error so a profile from a
            // newer build cannot make the cluster unloadable
            browser_update_mode: row
                .browser_update_mode
                .as_deref()
                .and_then(PackageUpdateMode::parse),
            copy_mod_files: row.copy_mod_files.map(|v| v != 0),
        })
    }

    pub fn into_row(&self) -> crate::ClusterResult<SettingProfileRow> {
        Ok(SettingProfileRow {
            name: self.name.clone(),
            java_path: self.java_path.clone(),
            resolution: self
                .resolution
                .map(|res| serde_json::to_string(&res))
                .transpose()?,
            force_fullscreen: self.force_fullscreen.map(i64::from),
            mem_max: self.mem_max.map(i64::from),
            launch_args: self.launch_args.clone(),
            game_args: self.game_args.clone(),
            launch_env: self.launch_env.clone(),
            hook_pre: self.hook_pre.clone(),
            hook_wrapper: self.hook_wrapper.clone(),
            hook_post: self.hook_post.clone(),
            os_extra: self
                .os_extra
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            browser_update_mode: self
                .browser_update_mode
                .map(|mode| mode.as_str().to_string()),
            copy_mod_files: self.copy_mod_files.map(i64::from),
            saved_on_os: Some(std::env::consts::OS.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_mod_files_survives_storage_and_inherits() {
        let mut global = GameSettingsProfile::default_global_profile();
        global.copy_mod_files = Some(true);
        let mut profile = GameSettingsProfile::default_global_profile();

        for value in [None, Some(false), Some(true)] {
            profile.copy_mod_files = value;
            let restored = GameSettingsProfile::from_row(profile.into_row().unwrap()).unwrap();
            assert_eq!(restored.copy_mod_files, value);
        }

        profile.copy_mod_files = None;
        profile.merge_global(&global);
        assert_eq!(profile.copy_mod_files, Some(true));
    }

    #[test]
    fn empty_command_override_is_not_refilled_from_global() {
        let mut global = GameSettingsProfile::default_global_profile();
        global.launch_args = Some("-Xss4M".into());
        let mut profile = GameSettingsProfile::default_global_profile();

        crate::profiles::ProfileUpdate {
            launch_args: oneclient_common::Patch::Set(String::new()),
            ..Default::default()
        }
        .apply(&mut profile);
        let mut restored = GameSettingsProfile::from_row(profile.into_row().unwrap()).unwrap();
        restored.merge_global(&global);
        assert_eq!(restored.launch_args.as_deref(), Some(""));

        crate::profiles::ProfileUpdate {
            launch_args: oneclient_common::Patch::Clear,
            ..Default::default()
        }
        .apply(&mut restored);
        restored.merge_global(&global);
        assert_eq!(restored.launch_args.as_deref(), Some("-Xss4M"));
    }

    #[test]
    fn os_extra_keeps_the_keys_this_build_has_no_field_for() {
        let stored = r#"{"enable_gamemode":true,"use_discrete_gpu":true,"some_other_os_flag":7}"#;

        let extra: SettingsOsExtra = serde_json::from_str(stored).unwrap();
        let written = serde_json::to_value(&extra).unwrap();
        let original: serde_json::Value = serde_json::from_str(stored).unwrap();

        assert_eq!(written, original);
    }

    #[test]
    fn commands_saved_on_another_os_inherit_this_global() {
        let mut global = GameSettingsProfile::default_global_profile();
        global.hook_wrapper = Some("here-wrapper".into());
        let mut profile = GameSettingsProfile::default_global_profile();
        profile.name = "Shared".into();
        profile.java_path = Some("/opt/java/bin/java".into());
        profile.mem_max = Some(4096);
        profile.launch_env = Some("__NV_PRIME_RENDER_OFFLOAD=1".into());
        profile.hook_pre = Some("./pre.sh".into());
        profile.hook_wrapper = Some("prime-run".into());
        profile.hook_post = Some("./post.sh".into());
        let mut row = profile.into_row().unwrap();
        assert_eq!(row.saved_on_os.as_deref(), Some(std::env::consts::OS));

        for saved_on_os in [None, Some(std::env::consts::OS.to_string())] {
            row.saved_on_os = saved_on_os;
            assert_eq!(GameSettingsProfile::from_row(row.clone()).unwrap(), profile);
        }

        row.saved_on_os = Some("some-other-os".into());
        let mut foreign = GameSettingsProfile::from_row(row).unwrap();
        assert_eq!(
            (
                &foreign.launch_env,
                &foreign.hook_pre,
                &foreign.hook_wrapper,
                &foreign.hook_post
            ),
            (&None, &None, &None, &None)
        );
        assert_eq!(foreign.java_path, profile.java_path);
        assert_eq!(foreign.mem_max, Some(4096));

        foreign.merge_global(&global);
        assert_eq!(foreign.hook_wrapper.as_deref(), Some("here-wrapper"));
    }

    #[test]
    fn gpu_always_follows_global() {
        let mut global = GameSettingsProfile::default_global_profile();
        global.os_extra.as_mut().unwrap().gpu = Some("integrated".into());
        let mut profile = GameSettingsProfile::default_global_profile();
        profile.os_extra.as_mut().unwrap().gpu = Some("dedicated".into());

        profile.merge_global(&global);
        assert_eq!(profile.gpu(), Some("integrated"));
    }
}
