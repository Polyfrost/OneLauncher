use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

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

#[tracing::instrument(level = "debug")]
fn internal_locate_java() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut add = |java: PathBuf| {
        if !found.contains(&java) {
            found.push(java);
        }
    };

    for root in search_roots() {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                if let Some(java) = java_in_home(&entry.path()) {
                    add(java);
                }
            }
        }
    }

    if let Some(java) = std::env::var_os("JAVA_HOME").and_then(|home| java_in_home(home.as_ref())) {
        add(java);
    }

    if let Some(path) = std::env::var_os("PATH") {
        java_on_path(&path).for_each(add);
    }

    found
}

/// Where the executable sits below an installation, `None` if it holds no Java
fn java_in_home(home: &Path) -> Option<PathBuf> {
    /// Tried after the usual place for this system
    const LAYOUTS: [&str; 3] = [
        // SDKMAN, and a JAVA_HOME on macOS
        "bin",
        // Scoop
        "current/bin",
        // Homebrew
        "libexec/openjdk.jdk/Contents/Home/bin",
    ];

    std::iter::once(home.join(java_executable_relative_path()))
        .chain(LAYOUTS.iter().map(|dir| home.join(dir).join(JAVA_BIN)))
        .find(|java| java.is_file())
}

/// `split_paths` rather than a plain split since Windows entries may be quoted
fn java_on_path(path: &OsStr) -> impl Iterator<Item = PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(JAVA_BIN))
        .filter(|java| java.is_file())
}

#[cfg(target_os = "windows")]
fn search_roots() -> Vec<PathBuf> {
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
}

#[cfg(target_os = "macos")]
fn search_roots() -> Vec<PathBuf> {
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
}

#[cfg(target_os = "linux")]
fn search_roots() -> Vec<PathBuf> {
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

    fn install(root: &Path, bin: &str) -> PathBuf {
        let dir = root.join(bin);
        std::fs::create_dir_all(&dir).unwrap();
        let java = dir.join(JAVA_BIN);
        std::fs::write(&java, b"").unwrap();
        java
    }

    #[test]
    fn each_package_manager_layout_is_found() {
        for bin in [
            "bin",
            "current/bin",
            "libexec/openjdk.jdk/Contents/Home/bin",
        ] {
            let home = polyio::testing::ScratchDir::new("java-layout");
            let java = install(home.path(), bin);
            assert_eq!(java_in_home(home.path()), Some(java), "{bin}");
        }

        let empty = polyio::testing::ScratchDir::new("java-layout-empty");
        assert_eq!(java_in_home(empty.path()), None);
    }

    #[test]
    fn java_is_found_through_every_path_entry() {
        let first = polyio::testing::ScratchDir::new("java-path-a");
        let second = polyio::testing::ScratchDir::new("java-path-b");
        let java = install(second.path(), "bin");

        let path = std::env::join_paths([first.join("bin"), second.join("bin")]).unwrap();
        assert_eq!(java_on_path(&path).collect::<Vec<_>>(), [java]);
    }

    #[cfg(windows)]
    #[test]
    fn a_quoted_path_entry_is_unquoted() {
        let home = polyio::testing::ScratchDir::new("java-path-quoted");
        let java = install(home.path(), "bin");

        let path = format!("\"{}\";C:\\nowhere", home.join("bin").display());
        assert_eq!(java_on_path(path.as_ref()).collect::<Vec<_>>(), [java]);
    }
}
