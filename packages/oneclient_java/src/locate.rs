use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use futures_util::StreamExt;

use crate::checker::{JavaCheckInfo, check_java_runtime};
use crate::data::java_executable_relative_path;
use crate::platform::runs_natively;
use crate::service::{below_patch_floor, parse_major_version};
use oneclient_common::constants::JAVA_BIN;

pub type LocatedJava = (PathBuf, JavaCheckInfo);

const PROBE_CONCURRENCY: usize = 4;

#[derive(Default)]
pub(crate) struct ProbeCache(Mutex<HashMap<PathBuf, (SystemTime, JavaCheckInfo)>>);

impl ProbeCache {
    pub(crate) fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    async fn probe(&self, path: PathBuf) -> Option<LocatedJava> {
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        let known = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&path)
            .filter(|(seen, _)| Some(*seen) == modified)
            .map(|(_, info)| info.clone());
        if let Some(info) = known {
            return Some((path, info));
        }

        let Ok(info) = check_java_runtime(path.display().to_string()).await else {
            tracing::warn!("java installation at '{}' is not valid", path.display());
            return None;
        };
        if let Some(modified) = modified {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.clone(), (modified, info.clone()));
        }
        Some((path, info))
    }
}

/// Best first
#[tracing::instrument(level = "debug", skip_all)]
pub(crate) async fn locate_java(probes: &ProbeCache) -> Vec<LocatedJava> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for path in internal_locate_java() {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }

    let mut valid: Vec<LocatedJava> =
        futures_util::stream::iter(paths.into_iter().map(|path| probes.probe(path)))
            .buffered(PROBE_CONCURRENCY)
            .filter_map(std::future::ready)
            .collect()
            .await;

    valid.sort_by(|(_, a), (_, b)| compare_candidates(a, b));

    tracing::debug!(count = valid.len(), "located Java runtimes");

    valid
}

/// `major` is a filter not a ranking input
/// a newer JDK never stands in for the requested major
#[must_use]
pub fn best_for_major(candidates: &[LocatedJava], major: u32) -> Option<&LocatedJava> {
    candidates
        .iter()
        .filter(|(_, info)| parse_major_version(&info.version).is_ok_and(|found| found == major))
        .min_by(|(_, a), (_, b)| compare_candidates(a, b))
}

/// Best first a build without known GC bugs beats one with them, then a
/// native build beats an emulated one, then a JDK beats a JRE, then the newer
/// version wins
fn compare_candidates(a: &JavaCheckInfo, b: &JavaCheckInfo) -> Ordering {
    below_patch_floor(&a.version)
        .cmp(&below_patch_floor(&b.version))
        .then_with(|| runs_natively(&b.os_arch).cmp(&runs_natively(&a.os_arch)))
        .then_with(|| b.is_jdk.cmp(&a.is_jdk))
        .then_with(|| version_key(b).cmp(&version_key(a)))
}

/// Numeric so `21.0.10` sorts above `21.0.9`
fn version_key(info: &JavaCheckInfo) -> (u32, Vec<u32>) {
    let major = parse_major_version(&info.version).unwrap_or(0);
    let parts = info
        .version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse::<u32>().ok())
        .collect();

    (major, parts)
}

#[cfg(target_os = "windows")]
#[tracing::instrument(level = "debug")]
fn internal_locate_java() -> Vec<PathBuf> {
    let mut java_homes = Vec::new();

    let windows_paths = {
        let mut paths = vec![
            PathBuf::from(r"C:\Program Files\Java"),
            PathBuf::from(r"C:\Program Files (x86)\Java"),
            PathBuf::from(r"C:\Program Files\Eclipse Adoptium"),
            PathBuf::from(r"C:\Program Files\Amazon Corretto"),
            PathBuf::from(r"C:\Program Files\Zulu"),
            PathBuf::from(r"C:\Program Files\OpenJDK"),
            PathBuf::from(r"C:\Program Files\Microsoft"),
            PathBuf::from(r"C:\ProgramData\chocolatey\lib"),
        ];
        if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            paths.push(profile.join(".jdks"));
            paths.push(profile.join(".gradle").join("jdks"));
            paths.push(profile.join(".m2").join("wrapper").join("dists"));
            paths.push(profile.join("scoop").join("apps"));
        }
        paths
    };

    for base_path in windows_paths {
        if let Ok(entries) = std::fs::read_dir(base_path) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    let java_exe = entry.path().join(java_executable_relative_path());
                    if java_exe.exists() {
                        java_homes.push(java_exe);
                    }
                }
            }
        }
    }

    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        let java_exe = PathBuf::from(java_home).join(java_executable_relative_path());
        if java_exe.exists() {
            java_homes.push(java_exe);
        }
    }

    if let Ok(path) = std::env::var("PATH") {
        for path_entry in path.split(';') {
            let java_exe = PathBuf::from(path_entry).join(JAVA_BIN);
            if java_exe.exists() && !java_homes.contains(&java_exe) {
                java_homes.push(java_exe);
            }
        }
    }

    java_homes
}

#[cfg(target_os = "macos")]
#[tracing::instrument(level = "debug")]
fn internal_locate_java() -> Vec<PathBuf> {
    let mut found = Vec::new();

    let macos_paths = {
        let mut paths = vec![
            PathBuf::from("/Library/Java/JavaVirtualMachines"),
            PathBuf::from("/System/Library/Java/JavaVirtualMachines"),
            PathBuf::from("/System/Library/Frameworks/JavaVM.framework/Versions/Current/Commands"),
            PathBuf::from("/Library/Internet Plug-Ins/JavaAppletPlugin.plugin/Contents/Home"),
            PathBuf::from("/opt/homebrew/Cellar"),
            PathBuf::from("/opt/homebrew/opt"),
            PathBuf::from("/usr/local/Cellar"),
            PathBuf::from("/usr/local/opt"),
        ];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            paths.push(
                home.join("Library")
                    .join("Java")
                    .join("JavaVirtualMachines"),
            );
            paths.push(home.join(".jdks"));
            paths.push(home.join(".sdkman").join("candidates").join("java"));
        }
        paths
    };

    for path in macos_paths {
        if let Ok(children) = std::fs::read_dir(path) {
            for child in children.flatten() {
                let java_exe = child.path().join(java_executable_relative_path());
                if java_exe.exists() {
                    found.push(java_exe);
                }
            }
        }
    }

    find_java_in_path(found)
}

#[cfg(target_os = "linux")]
#[tracing::instrument(level = "debug")]
fn internal_locate_java() -> Vec<PathBuf> {
    let mut found = Vec::new();

    let linux_paths = {
        let mut paths = vec![
            PathBuf::from("/usr/lib/jvm"),
            PathBuf::from("/usr/lib64/jvm"),
            PathBuf::from("/usr/lib32/jvm"),
            PathBuf::from("/usr/java"),
            PathBuf::from("/opt/jdk"),
            PathBuf::from("/opt/jdks"),
            PathBuf::from("/app/jdk"),
        ];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            paths.push(home.join(".jdks"));
            paths.push(home.join(".gradle").join("jdks"));
            paths.push(home.join(".sdkman").join("candidates").join("java"));
        }
        paths
    };

    for path in linux_paths {
        if let Ok(children) = std::fs::read_dir(path) {
            for child in children.flatten() {
                let java_exe = child.path().join(java_executable_relative_path());
                if java_exe.exists() {
                    found.push(java_exe);
                }
            }
        }
    }

    find_java_in_path(found)
}

#[cfg(unix)]
fn find_java_in_path(mut found: Vec<PathBuf>) -> Vec<PathBuf> {
    if let Ok(path) = std::env::var("PATH") {
        for path_entry in path.split(':') {
            let java = PathBuf::from(path_entry).join(JAVA_BIN);
            if java.exists() && java.is_file() && !found.contains(&java) {
                found.push(java);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(path: &str, version: &str, is_jdk: bool) -> LocatedJava {
        (
            PathBuf::from(path),
            JavaCheckInfo {
                version: version.to_string(),
                vendor: String::from("Test"),
                os_arch: String::from("x64"),
                is_jdk,
            },
        )
    }

    #[tokio::test]
    async fn an_unchanged_java_is_not_probed_again() {
        let dir = async_tempfile::TempDir::new().await.unwrap();
        let path = dir.dir_path().join("java");
        std::fs::write(&path, b"").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let (_, info) = candidate("/jre", "21.0.3", false);

        let probes = ProbeCache::default();
        probes
            .0
            .lock()
            .unwrap()
            .insert(path.clone(), (modified, info.clone()));
        assert_eq!(
            probes.probe(path.clone()).await,
            Some((path.clone(), info.clone()))
        );

        probes
            .0
            .lock()
            .unwrap()
            .insert(path.clone(), (SystemTime::UNIX_EPOCH, info));
        assert_eq!(probes.probe(path.clone()).await, None);
        assert_eq!(probes.0.lock().unwrap()[&path].0, SystemTime::UNIX_EPOCH);
    }

    fn ranked(mut candidates: Vec<LocatedJava>) -> Vec<String> {
        candidates.sort_by(|(_, a), (_, b)| compare_candidates(a, b));
        candidates
            .into_iter()
            .map(|(path, _)| path.display().to_string())
            .collect()
    }

    #[test]
    fn patch_levels_are_compared_as_numbers() {
        let ranking = ranked(vec![
            candidate("/jdk-21.0.9", "21.0.9", true),
            candidate("/jdk-21.0.10", "21.0.10", true),
        ]);

        assert_eq!(ranking, vec!["/jdk-21.0.10", "/jdk-21.0.9"]);
    }

    #[test]
    fn a_native_jre_beats_a_newer_emulated_jdk() {
        use crate::platform::{HostArch, HostTarget};

        let native = HostTarget::native().arch;
        let other = match native {
            HostArch::X86_64 => HostArch::Aarch64,
            _ => HostArch::X86_64,
        };
        let mut native_jre = candidate("/native", "25.0.5", false);
        native_jre.1.os_arch = native.os_arch().to_string();
        let mut emulated_jdk = candidate("/emulated", "25.0.6", true);
        emulated_jdk.1.os_arch = other.os_arch().to_string();

        assert_eq!(
            ranked(vec![emulated_jdk, native_jre]),
            vec!["/native", "/emulated"]
        );
    }

    #[test]
    fn a_fixed_jre_beats_a_jdk_with_known_gc_bugs() {
        let ranking = ranked(vec![
            candidate("/jdk-25.0.2", "25.0.2", true),
            candidate("/jre-25.0.5", "25.0.5", false),
        ]);

        assert_eq!(ranking, vec!["/jre-25.0.5", "/jdk-25.0.2"]);
    }

    #[test]
    fn the_requested_major_still_wins_over_a_newer_kit() {
        let candidates = vec![
            candidate("/jdk-21", "21.0.3", true),
            candidate("/jre-8", "1.8.0_412", false),
        ];

        let (path, _) = best_for_major(&candidates, 8).expect("a java 8 candidate");
        assert_eq!(path, &PathBuf::from("/jre-8"));
    }

    #[test]
    fn the_kit_wins_among_candidates_of_the_requested_major() {
        let candidates = vec![
            candidate("/jre-17-newer", "17.0.11", false),
            candidate("/jdk-17", "17.0.2", true),
            candidate("/jdk-21", "21.0.3", true),
        ];

        let (path, _) = best_for_major(&candidates, 17).expect("a java 17 candidate");
        assert_eq!(path, &PathBuf::from("/jdk-17"));
    }

    #[test]
    fn a_major_nobody_satisfies_has_no_best() {
        let candidates = vec![candidate("/jdk-21", "21.0.3", true)];

        assert!(best_for_major(&candidates, 8).is_none());
    }
}
