use std::path::PathBuf;

use interfrost::api::minecraft::VersionInfo;
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;
use oneclient_java::HostTarget;
use oneclient_mc::MetadataStore;

use crate::clusters::Cluster;
use crate::game::NativesMode;
use crate::state::LauncherState;

pub(crate) fn native_java_ok(version_info: &VersionInfo) -> bool {
    oneclient_mc::natives_cover(
        &version_info.libraries,
        HostTarget::native().arch.os_arch(),
        HostTarget::fallback_arch().os_arch(),
    )
}

pub(crate) fn default_java_arch(version_info: &VersionInfo, major: Option<u32>) -> &'static str {
    let native_java_exists = !cfg!(windows) || major.is_none_or(|major| major >= 11);
    if native_java_exists && native_java_ok(version_info) {
        HostTarget::native().arch.os_arch()
    } else {
        HostTarget::fallback_arch().os_arch()
    }
}

pub(crate) fn natives_dir(version_name: &str) -> Option<PathBuf> {
    paths::natives_dir().ok().map(|dir| dir.join(version_name))
}

pub(crate) fn cached_version_name(metadata: &MetadataStore, cluster: &Cluster) -> Option<String> {
    let mc_version = oneclient_common::version::normalize_mc_version_input(&cluster.mc_version);

    if cluster.mc_loader == GameLoader::Vanilla {
        return Some(mc_version);
    }

    let loader = oneclient_mc::get_loader_version_cached(
        metadata,
        &mc_version,
        cluster.mc_loader,
        cluster.mc_loader_version.as_deref(),
    )
    .ok()??;

    Some(format!("{mc_version}-{}", loader.id))
}

pub(crate) fn natives_holder(
    state: &LauncherState,
    version_name: &str,
    exclude: Option<i64>,
) -> Option<i64> {
    let dir = natives_dir(version_name)?;
    state.games.natives_in_use_by(&dir, exclude)
}

pub(crate) fn natives_mode(
    state: &LauncherState,
    version_name: &str,
    exclude: Option<i64>,
) -> NativesMode {
    match natives_holder(state, version_name, exclude) {
        Some(holder) => {
            tracing::info!(
                version_name,
                holder,
                "natives are loaded by a running game; leaving them in place"
            );
            NativesMode::LeaveInPlace
        }
        None => NativesMode::Extract,
    }
}

pub(crate) async fn clear_last_session(state: &LauncherState, version_name: &str, cluster_id: i64) {
    if natives_mode(state, version_name, Some(cluster_id)) == NativesMode::LeaveInPlace {
        return;
    }
    let Some(dir) = natives_dir(version_name) else {
        return;
    };

    match oneclient_mc::clear_session_natives(&dir).await {
        Ok(0) => {}
        Ok(removed) => tracing::info!(
            cluster_id,
            path = %dir.display(),
            removed,
            "cleared natives the last session left behind"
        ),
        Err(err) => tracing::warn!(
            cluster_id,
            path = %dir.display(),
            "could not clear the last session's natives: {err}"
        ),
    }
}
