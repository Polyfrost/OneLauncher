use std::path::PathBuf;

use interfrost::api::minecraft::VersionInfo;
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;
use oneclient_java::HostTarget;
use oneclient_mc::MetadataStore;
use polyio::Checksum;

use crate::LauncherResult;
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

/// Built for macOS 10.9, unlike current LWJGL versions, whose bindings accept it
const MOJAVE_OPENAL_JAR: &str = "org/lwjgl/lwjgl-openal/3.3.3/lwjgl-openal-3.3.3-natives-macos.jar";
const MOJAVE_OPENAL_SHA1: &str = "8df8338bfa77f2ebabef4e58964bd04d24805cbf";
const MOJAVE_OPENAL_SIZE: u64 = 519_824;
const OPENAL_ENTRY: &str = "macos/x64/org/lwjgl/openal/libopenal.dylib";

pub(crate) async fn openal_override(state: &LauncherState) -> Option<String> {
    if !oneclient_java::is_macos_before_catalina() {
        return None;
    }
    match mojave_openal(state).await {
        Ok(path) => Some(format!("-Dorg.lwjgl.openal.libname={}", path.display())),
        Err(err) => {
            tracing::warn!(error = %err, "no OpenAL for this macOS version; the game may have no sound");
            None
        }
    }
}

async fn mojave_openal(state: &LauncherState) -> LauncherResult<PathBuf> {
    let jar = paths::libraries_dir()?.join(MOJAVE_OPENAL_JAR);
    let library = jar.with_file_name("libopenal.dylib");
    if library.is_file() {
        return Ok(library);
    }

    oneclient_net::download_verified(
        state.java.net(),
        state.java.events(),
        &format!("https://libraries.minecraft.net/{MOJAVE_OPENAL_JAR}"),
        &jar,
        Some(&Checksum::sha1(MOJAVE_OPENAL_SHA1)),
        MOJAVE_OPENAL_SIZE,
        None,
    )
    .await?;
    let (_, bytes) = polyio::read_zip_file_entries(&jar, |name| name == OPENAL_ENTRY)
        .await?
        .pop()
        .ok_or_else(|| std::io::Error::other("the LWJGL jar has no OpenAL library"))?;
    polyio::write_atomic(&library, bytes).await?;
    Ok(library)
}
