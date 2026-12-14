use std::path::{Path, PathBuf};

use interfrost::api::minecraft::VersionInfo;
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;
use oneclient_java::{HostArch, HostTarget};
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

pub(crate) async fn mods_need_fallback_java(cluster: &Cluster) -> bool {
    let native = HostTarget::native().arch;
    let fallback = HostTarget::fallback_arch();
    if native == fallback {
        return false;
    }
    let Ok(dir) = paths::cluster_mods_dir(&cluster.folder_name) else {
        return false;
    };
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "jar")
            && imgui_only_for(&path, native, fallback).await
        {
            tracing::info!(
                jar = %path.display(),
                "mod ships its ImGui native only for {}; using that Java",
                fallback.os_arch()
            );
            return true;
        }
    }
    false
}

fn is_imgui_dll(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    file.contains("imgui") && file.ends_with(".dll")
}

async fn imgui_only_for(jar: &Path, native: HostArch, fallback: HostArch) -> bool {
    let Ok(mut cursor) = polyio::ZipEntryCursor::open(jar, is_imgui_dll).await else {
        return false;
    };
    let names = cursor.names().cloned().collect::<Vec<_>>();
    let mut has_fallback = false;
    for name in names {
        let Ok(bytes) = cursor.read(&name).await else {
            continue;
        };
        match pe_arch(&bytes) {
            Some(arch) if arch == native => return false,
            Some(arch) if arch == fallback => has_fallback = true,
            _ => {}
        }
    }
    has_fallback
}

fn pe_arch(dll: &[u8]) -> Option<HostArch> {
    let pe = usize::try_from(u32::from_le_bytes(dll.get(0x3C..0x40)?.try_into().ok()?)).ok()?;
    if dll.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes(dll.get(pe + 4..pe + 6)?.try_into().ok()?) {
        0x8664 => Some(HostArch::X86_64),
        0xAA64 => Some(HostArch::Aarch64),
        0x014C => Some(HostArch::X86),
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pe(machine: u16) -> Vec<u8> {
        let mut dll = vec![0; 0x100];
        dll[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        dll[0x80..0x84].copy_from_slice(b"PE\0\0");
        dll[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        dll
    }

    #[test]
    fn reads_the_dll_machine() {
        assert_eq!(pe_arch(&pe(0x8664)), Some(HostArch::X86_64));
        assert_eq!(pe_arch(&pe(0xAA64)), Some(HostArch::Aarch64));
        assert_eq!(pe_arch(&[0; 0x40]), None);
        assert_eq!(pe_arch(b"MZ"), None);
    }

    #[test]
    fn matches_imgui_natives_by_file_name() {
        assert!(is_imgui_dll(
            "io/imgui/java/native-bin/imgui-moulberry92-java64.dll"
        ));
        assert!(is_imgui_dll(
            "com/moulberry/imgui-natives/imgui-moulberry90-java64.dll"
        ));
        assert!(!is_imgui_dll(
            "io/imgui/java/native-bin/libimgui-moulberry92-java64.so"
        ));
        assert!(!is_imgui_dll("natives/lwjgl.dll"));
    }
}
