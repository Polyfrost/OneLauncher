use std::cmp::Ordering;
use std::path::PathBuf;

use crate::checker::{JavaCheckInfo, check_java_runtime};
use crate::data::java_executable_relative_path;
use crate::error::JavaResult;
use crate::platform::runs_natively;
use crate::service::{below_patch_floor, parse_major_version};
use oneclient_common::constants::JAVA_BIN;

pub type LocatedJava = (PathBuf, JavaCheckInfo);

/// Best first
#[tracing::instrument(level = "debug")]
pub async fn locate_java() -> JavaResult<Vec<LocatedJava>> {
    let paths = internal_locate_java();
    let mut valid: Vec<LocatedJava> = Vec::new();

    for path in paths {
        if valid.iter().any(|(existing, _)| existing == &path) {
            continue;
        }

        let Ok(info) = check_java_runtime(path.display().to_string()).await else {
            tracing::warn!("java installation at '{}' is not valid", path.display());
            continue;
        };
        valid.push((path, info));
    }

    valid.sort_by(|(_, a), (_, b)| compare_candidates(a, b));

    tracing::debug!(count = valid.len(), "located Java runtimes");

    Ok(valid)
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

    if let Some(path) = std::env::var_os("PATH") {
        for java_exe in java_on_path(&path) {
            if !java_homes.contains(&java_exe) {
                java_homes.push(java_exe);
            }
        }
    }

    java_homes
}

/// `split_paths` takes the quotes off an entry, a plain split leaves them on
#[cfg(target_os = "windows")]
fn java_on_path(path: &std::ffi::OsStr) -> impl Iterator<Item = PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(JAVA_BIN))
        .filter(|java| java.exists())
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
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        // The folder holding `bin` on macOS too, not the bundle around it
        let java = PathBuf::from(home).join("bin").join(JAVA_BIN);
        if java.is_file() && !found.contains(&java) {
            found.push(java);
        }
    }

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

    fn ranked(mut candidates: Vec<LocatedJava>) -> Vec<String> {
        candidates.sort_by(|(_, a), (_, b)| compare_candidates(a, b));
        candidates
            .into_iter()
            .map(|(path, _)| path.display().to_string())
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn a_quoted_path_entry_is_unquoted() {
        let home = polyio::testing::ScratchDir::new("java-path-quoted");
        let java = home.join(JAVA_BIN);
        std::fs::write(&java, b"").unwrap();

        let path = format!("C:\\nowhere;\"{}\"", home.path().display());
        assert_eq!(java_on_path(path.as_ref()).collect::<Vec<_>>(), [java]);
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
