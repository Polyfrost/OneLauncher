mod launcher;

pub mod data_dir;

pub use launcher::{
    DEFAULT_LIVE_LOG_LINES, INSTANCE_CONTENT_VIEW_KEY, LaunchBehaviour, LauncherSettings,
    ViewLayout, ViewState, is_outdated_default_memory,
};
pub use oneclient_cluster::{
    GameSettingsProfile, PackageUpdateMode, ProfileUpdate, SettingsOsExtra,
};
pub use oneclient_common::Resolution;

pub mod store;

/// Pushed down by the composition layer on every settings change so the HTTP
/// client never reaches back into global settings (and thus into its own owner)
#[must_use]
pub fn net_config(settings: &LauncherSettings) -> oneclient_net::NetConfig {
    oneclient_net::NetConfig {
        nightly_bundles: settings.nightly_bundles,
        ..oneclient_net::NetConfig::default().with_overrides(
            settings.curseforge_api_key.as_deref(),
            settings.modrinth_api_key.as_deref(),
            settings.custom_api_endpoint.as_deref(),
            settings.custom_meta_url_base.as_deref(),
            settings.custom_plus_endpoint.as_deref(),
        )
    }
}
