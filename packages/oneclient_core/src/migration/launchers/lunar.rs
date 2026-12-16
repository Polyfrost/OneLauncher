//! Lunar Client keeps the user's own mods outside any game folder, one folder
//! per game version: `profiles/<profile>/mods/fabric-1.21.11`, the older
//! `profiles/lunar/1.21/mods/fabric-1.21.4` and `offline/multiver/mods/...`.
//! Each such folder becomes its own instance holding only those mods, so the
//! mods of one version never end up next to another version's

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;
use oneclient_common::version::parse_mc_version;

use super::import::list_mod_files_in;
use super::{ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings};

const DEFAULT_PROFILE: &str = "lunar";
const PACK_MANIFEST: &str = "cached-install.mrpack.manifest.json";
const OPTIONS: &str = "options.txt";

const DATA_VERSIONS: &[(&str, u32)] = &[
    ("1.14.4", 1976),
    ("1.15", 2225),
    ("1.16", 2566),
    ("1.16.2", 2578),
    ("1.16.5", 2586),
    ("1.17", 2724),
    ("1.17.1", 2730),
    ("1.18", 2860),
    ("1.18.2", 2975),
    ("1.19", 3105),
    ("1.19.1", 3117),
    ("1.19.2", 3120),
    ("1.19.3", 3218),
    ("1.19.4", 3337),
    ("1.20", 3463),
    ("1.20.1", 3465),
    ("1.20.2", 3578),
    ("1.20.4", 3700),
    ("1.20.5", 3837),
    ("1.20.6", 3839),
    ("1.21", 3953),
    ("1.21.1", 3955),
    ("1.21.2", 4080),
    ("1.21.3", 4082),
    ("1.21.4", 4189),
    ("1.21.5", 4325),
    ("1.21.6", 4435),
    ("1.21.7", 4438),
    ("1.21.8", 4440),
    ("1.21.9", 4554),
    ("1.21.10", 4556),
    ("1.21.11", 4671),
    ("26.1", 4786),
    ("26.1.2", 4790),
    ("26.2", 4903),
    ("26.3", 5023),
    ("26.4", 5136),
];

/// `%USERPROFILE%\.lunarclient` on Windows, `~/.lunarclient` elsewhere
pub fn default_roots() -> Vec<PathBuf> {
    let Some(home) = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf()) else {
        return Vec::new();
    };
    let candidates = [
        Some(".lunarclient"),
        cfg!(target_os = "linux").then_some(".var/app/com.lunarclient.LunarClient/.lunarclient"),
    ];
    candidates
        .into_iter()
        .flatten()
        .map(|path| home.join(path))
        .filter(|root| looks_like_root(root))
        .collect()
}

pub fn looks_like_root(root: &Path) -> bool {
    root.is_dir()
        && (root
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".lunarclient"))
            || root.join("offline").join("multiver").is_dir())
}

/// Only lists folders; nothing under `root` is written, moved or removed
#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    let mut mods_dirs = Vec::new();
    for (profile, profile_dir) in subdirs(&child(root, "profiles").await).await {
        if let Some(mods) = child_dir(&profile_dir, "mods").await {
            mods_dirs.push((profile.clone(), Some(profile_dir.clone()), mods));
        }
        for (name, nested) in subdirs(&profile_dir).await {
            if name.eq_ignore_ascii_case("mods") {
                continue;
            }
            if let Some(mods) = child_dir(&nested, "mods").await {
                mods_dirs.push((profile.clone(), None, mods));
            }
            if let Some(mods) = pack_version_mods(&nested).await {
                mods_dirs.push((name, None, mods));
            }
        }
    }
    if let Some(offline) = child_dir(&child(root, "offline").await, "multiver").await
        && let Some(mods) = child_dir(&offline, "mods").await
    {
        mods_dirs.push((DEFAULT_PROFILE.to_string(), None, mods));
    }

    let mut instances = Vec::new();
    for (profile, profile_dir, mods) in mods_dirs {
        let settings_dir = mods.parent().unwrap_or(root).to_path_buf();
        let options_version = read_options_version(&settings_dir).await;
        if let Some(profile_dir) = profile_dir
            && let Some(pack) = installed_pack(&profile_dir).await
            && !list_mod_files_in(&mods, 0).await.is_empty()
        {
            let name = instance_name(pack.name.as_deref().unwrap_or(&profile), &pack.mc_version);
            let settings =
                settings_files(&settings_dir, options_version, &pack.mc_version, true).await;
            let mut instance = instance(
                root,
                mods.clone(),
                name,
                pack.mc_version,
                pack.loader,
                pack.loader_version,
            );
            instance.settings_files = settings;
            instances.push(instance);
        }
        for (folder, dir) in subdirs(&mods).await {
            let Some((loader, mc_version)) = version_folder(&folder) else {
                continue;
            };
            if list_mod_files_in(&dir, 0).await.is_empty() {
                continue;
            }
            let name = instance_name(&profile, &mc_version);
            let settings = settings_files(&settings_dir, options_version, &mc_version, false).await;
            let mut instance = instance(root, dir, name, mc_version, loader, None);
            instance.settings_files = settings;
            instances.push(instance);
        }
    }
    instances.sort_by(|a, b| a.id.cmp(&b.id));
    tracing::info!(instances = instances.len(), "detected Lunar Client");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::LunarClient,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

fn instance(
    root: &Path,
    dir: PathBuf,
    name: String,
    mc_version: String,
    loader: GameLoader,
    loader_version: Option<String>,
) -> ExternalInstance {
    let id = dir
        .strip_prefix(root)
        .unwrap_or(&dir)
        .to_string_lossy()
        .replace('\\', "/");
    ExternalInstance {
        launcher: ExternalLauncher::LunarClient,
        id,
        name,
        game_dir: dir,
        mc_version,
        loader,
        loader_version,
        icon: None,
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings: ExternalSettings::default(),
        linked_pack: None,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        settings_files: Vec::new(),
    }
}

async fn read_options_version(settings_dir: &Path) -> Option<u32> {
    let options = polyio::read_to_string(settings_dir.join(OPTIONS))
        .await
        .ok()?;
    Some(options_version(&options))
}

fn options_version(options: &str) -> u32 {
    options
        .lines()
        .find_map(|line| line.strip_prefix("version:"))
        .and_then(|version| version.trim().parse().ok())
        .unwrap_or(0)
}

fn options_fit(options_version: u32, mc_version: &str) -> bool {
    let Some(target) = version_order(mc_version) else {
        return false;
    };
    let data_version = DATA_VERSIONS
        .iter()
        .filter(|(release, _)| version_order(release).is_some_and(|order| order <= target))
        .map(|(_, data_version)| *data_version)
        .max()
        .unwrap_or(0);
    options_version <= data_version
}

fn version_order(mc_version: &str) -> Option<(u32, u32, u32)> {
    let parsed = parse_mc_version(mc_version)?;
    Some((
        parsed.major,
        parsed.minor.unwrap_or(0),
        parsed.patch.unwrap_or(0),
    ))
}

async fn settings_files(
    settings_dir: &Path,
    options_version: Option<u32>,
    mc_version: &str,
    is_pack: bool,
) -> Vec<PathBuf> {
    let fits = match options_version {
        Some(version) => options_fit(version, mc_version),
        None => is_pack,
    };
    if !fits {
        return Vec::new();
    }
    let mut files = Vec::new();
    if options_version.is_some() {
        files.push(settings_dir.join(OPTIONS));
    }
    if let Some(config) = child_dir(settings_dir, "config").await {
        files.push(config);
    }
    files
}

#[derive(serde::Deserialize)]
struct CachedInstall {
    manifest: PackManifest,
}

#[derive(serde::Deserialize)]
struct PackManifest {
    name: Option<String>,
    #[serde(default)]
    dependencies: HashMap<String, String>,
}

struct InstalledPack {
    name: Option<String>,
    mc_version: String,
    loader: GameLoader,
    loader_version: Option<String>,
}

async fn installed_pack(profile_dir: &Path) -> Option<InstalledPack> {
    let mut newest = None;
    for (_, version_dir) in subdirs(&child(profile_dir, "versions").await).await {
        let path = version_dir.join(PACK_MANIFEST);
        let Ok(modified) = tokio::fs::metadata(&path).await.and_then(|m| m.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, path));
        }
    }
    let manifest = polyio::read_json::<CachedInstall>(newest?.1)
        .await
        .ok()?
        .manifest;

    let mut mc_version = None;
    let mut loader = None;
    for (key, value) in manifest.dependencies {
        if key.eq_ignore_ascii_case("minecraft") {
            mc_version = Some(value);
        } else if let Ok(parsed) = key.replace('-', "").parse::<GameLoader>()
            && parsed.is_modded()
        {
            loader = Some((parsed, value));
        }
    }
    let mc_version = mc_version.filter(|v| parse_mc_version(v).is_some())?;
    let (loader, loader_version) = loader?;
    Some(InstalledPack {
        name: manifest.name.filter(|name| !name.trim().is_empty()),
        mc_version,
        loader,
        loader_version: Some(loader_version),
    })
}

async fn pack_version_mods(pack_dir: &Path) -> Option<PathBuf> {
    let mut versions = Vec::new();
    for (name, dir) in subdirs(&child(pack_dir, "versions").await).await {
        if let Some(mods) = child_dir(&dir, "mods").await {
            versions.push((name.parse::<u64>().ok(), name, mods));
        }
    }
    versions
        .into_iter()
        .max_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
        .map(|(_, _, mods)| mods)
}

/// `fabric-1.21.11`, in any case; `fabric-latest` and the like name no version
fn version_folder(name: &str) -> Option<(GameLoader, String)> {
    let (loader, version) = name.split_once('-')?;
    let loader: GameLoader = loader.parse().ok()?;
    let numeric = version
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    (loader.is_modded() && numeric && parse_mc_version(version).is_some())
        .then(|| (loader, version.to_string()))
}

/// The default profile, and the older per-version folders, are named after
/// a version rather than by the user
fn instance_name(profile: &str, mc_version: &str) -> String {
    let unnamed = profile.eq_ignore_ascii_case(DEFAULT_PROFILE)
        || profile.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if unnamed {
        format!("Lunar Client {mc_version}")
    } else {
        format!("{profile} ({mc_version})")
    }
}

/// `name` matched without regard to case, as Windows and macOS do; the
/// plain join when there is no such entry
async fn child(dir: &Path, name: &str) -> PathBuf {
    subdirs(dir)
        .await
        .into_iter()
        .find(|(entry, _)| entry.eq_ignore_ascii_case(name))
        .map_or_else(|| dir.join(name), |(_, path)| path)
}

async fn child_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    Some(child(dir, name).await).filter(|path| path.is_dir())
}

async fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return found;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            found.push((entry.file_name().to_string_lossy().into_owned(), path));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::import::{hash_mod_files, instance_mod_files};
    use super::*;

    async fn touch(path: PathBuf) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&path, path.to_string_lossy().as_bytes().to_vec())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn every_version_folder_is_its_own_instance() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path().join(".lunarclient");
        for file in [
            "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.11/sodium.jar",
            "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.11/old.jar.disabled",
            "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.11/dependencies/lib.jar",
            "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.4/iris.jar",
            "profiles/swills-optimized-1.21.11-lc/mods/stray.jar",
            "profiles/swills-optimized-1.21.11-lc/options.txt",
            "profiles/lunar/1.21/Mods/FABRIC-1.21.4/lithium.jar",
            "profiles/26/mods/fabric-26.2/sodium.jar",
            "profiles/lunar/1.8/mods/fabric-latest/a.jar",
            "profiles/lunar/1.8/mods/fabric-1.21.x/a.jar",
            "profiles/lunar/1.8/mods/backup/a.jar",
            "profiles/empty/mods/fabric-1.20.1/readme.txt",
            "offline/multiver/mods/fabric-1.20.1/modmenu.jar",
            "offline/multiver/options.txt",
        ] {
            touch(root.join(file)).await;
        }

        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.launcher, ExternalLauncher::LunarClient);
        let found: Vec<(&str, &str, &str, GameLoader)> = detection
            .instances
            .iter()
            .map(|i| {
                (
                    i.id.as_str(),
                    i.name.as_str(),
                    i.mc_version.as_str(),
                    i.loader,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "offline/multiver/mods/fabric-1.20.1",
                    "Lunar Client 1.20.1",
                    "1.20.1",
                    GameLoader::Fabric
                ),
                (
                    "profiles/26/mods/fabric-26.2",
                    "Lunar Client 26.2",
                    "26.2",
                    GameLoader::Fabric
                ),
                (
                    "profiles/lunar/1.21/Mods/FABRIC-1.21.4",
                    "Lunar Client 1.21.4",
                    "1.21.4",
                    GameLoader::Fabric
                ),
                (
                    "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.11",
                    "swills-optimized-1.21.11-lc (1.21.11)",
                    "1.21.11",
                    GameLoader::Fabric
                ),
                (
                    "profiles/swills-optimized-1.21.11-lc/mods/fabric-1.21.4",
                    "swills-optimized-1.21.11-lc (1.21.4)",
                    "1.21.4",
                    GameLoader::Fabric
                ),
            ]
        );
        for instance in &detection.instances {
            assert_eq!(instance.game_dir, root.join(&instance.id));
        }
    }

    #[tokio::test]
    async fn only_the_version_folders_own_jars_are_read() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path().join(".lunarclient");
        let version = root.join("profiles/p/mods/fabric-1.21.11");
        for file in ["sodium.jar", "old.jar.disabled", "dependencies/lib.jar"] {
            touch(version.join(file)).await;
        }
        touch(root.join("profiles/p/mods/fabric-1.21.4/iris.jar")).await;

        let detection = detect_at(&root).await.unwrap().unwrap();
        let instance = detection
            .instances
            .iter()
            .find(|i| i.mc_version == "1.21.11")
            .unwrap();
        let mut names: Vec<(String, bool)> = hash_mod_files(instance_mod_files(instance).await)
            .await
            .into_iter()
            .map(|jar| (jar.name, jar.enabled))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                ("old.jar".to_string(), false),
                ("sodium.jar".to_string(), true)
            ]
        );
    }

    #[tokio::test]
    async fn a_modpack_profile_keeps_its_jars_in_mods() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path().join(".lunarclient");
        let profile = root.join("profiles/fabulously-optimized");
        touch(profile.join("mods/sodium.jar")).await;
        touch(profile.join("mods/fabric-1.21.4/iris.jar")).await;
        let manifest = |mc: &str| {
            serde_json::json!({
                "version": "x",
                "manifest": {
                    "name": "Fabulously Optimized",
                    "dependencies": {"minecraft": mc, "fabric-loader": "0.19.5"}
                }
            })
            .to_string()
        };
        let old = profile.join("versions/14.0.0").join(PACK_MANIFEST);
        touch(old.clone()).await;
        polyio::write(&old, manifest("1.21.11")).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let new = profile.join("versions/15.0.0").join(PACK_MANIFEST);
        touch(new.clone()).await;
        polyio::write(&new, manifest("26.3")).await.unwrap();

        let detection = detect_at(&root).await.unwrap().unwrap();
        let found: Vec<(&str, &str, &str, Option<&str>)> = detection
            .instances
            .iter()
            .map(|i| {
                (
                    i.id.as_str(),
                    i.name.as_str(),
                    i.mc_version.as_str(),
                    i.loader_version.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "profiles/fabulously-optimized/mods",
                    "Fabulously Optimized (26.3)",
                    "26.3",
                    Some("0.19.5")
                ),
                (
                    "profiles/fabulously-optimized/mods/fabric-1.21.4",
                    "fabulously-optimized (1.21.4)",
                    "1.21.4",
                    None
                ),
            ]
        );
        let pack = &detection.instances[0];
        let names: Vec<String> = hash_mod_files(instance_mod_files(pack).await)
            .await
            .into_iter()
            .map(|jar| jar.name)
            .collect();
        assert_eq!(names, ["sodium.jar"]);
    }

    #[tokio::test]
    async fn a_curseforge_pack_uses_its_newest_version_folder() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path().join(".lunarclient");
        for file in [
            "profiles/curseforge/all-the-mods-10-atm10/versions/7558573/mods/neoforge-1.21.1/a.jar",
            "profiles/curseforge/all-the-mods-10-atm10/versions/998/mods/neoforge-1.21.1/old.jar",
            "profiles/curseforge/all-the-mods-10-atm10/logs/latest.log",
        ] {
            touch(root.join(file)).await;
        }

        let detection = detect_at(&root).await.unwrap().unwrap();
        let found: Vec<(&str, &str, &str, GameLoader)> = detection
            .instances
            .iter()
            .map(|i| {
                (
                    i.id.as_str(),
                    i.name.as_str(),
                    i.mc_version.as_str(),
                    i.loader,
                )
            })
            .collect();
        assert_eq!(
            found,
            [(
                "profiles/curseforge/all-the-mods-10-atm10/versions/7558573/mods/neoforge-1.21.1",
                "all-the-mods-10-atm10 (1.21.1)",
                "1.21.1",
                GameLoader::NeoForge
            )]
        );
    }

    #[test]
    fn options_only_go_to_versions_that_can_read_them() {
        assert_eq!(options_version("version:4671\nfov:0.0"), 4671);
        assert_eq!(options_version("invertYMouse:false"), 0);
        assert!(options_fit(0, "1.8.9"));
        assert!(!options_fit(4671, "1.8.9"));
        assert!(options_fit(4671, "1.21.11"));
        assert!(!options_fit(4671, "1.21.4"));
        assert!(options_fit(4189, "1.21.4"));
        assert!(options_fit(4671, "26.3"));
        assert!(options_fit(5136, "26.9"));
        assert!(!options_fit(5200, "26.9"));
    }

    #[tokio::test]
    async fn a_profiles_settings_go_to_the_versions_that_fit_them() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path().join(".lunarclient");
        for file in [
            "profiles/p/mods/fabric-1.21.11/sodium.jar",
            "profiles/p/mods/fabric-1.21.4/iris.jar",
            "profiles/p/config/sodium.json",
            "profiles/old/mods/fabric-1.8.9/a.jar",
            "profiles/pack/mods/sodium.jar",
            "profiles/pack/config/sodium.json",
        ] {
            touch(root.join(file)).await;
        }
        polyio::write(
            root.join("profiles/p/options.txt"),
            b"version:4671\n".to_vec(),
        )
        .await
        .unwrap();
        polyio::write(
            root.join("profiles/old/options.txt"),
            b"version:4671\n".to_vec(),
        )
        .await
        .unwrap();
        let manifest = serde_json::json!({
            "manifest": {"dependencies": {"minecraft": "26.3", "fabric-loader": "0.19.5"}}
        });
        let path = root.join("profiles/pack/versions/1").join(PACK_MANIFEST);
        touch(path.clone()).await;
        polyio::write(&path, manifest.to_string()).await.unwrap();

        let detection = detect_at(&root).await.unwrap().unwrap();
        let settings = |id: &str| {
            detection
                .instances
                .iter()
                .find(|i| i.id == id)
                .unwrap()
                .settings_files
                .clone()
        };
        let profile = root.join("profiles/p");
        assert_eq!(
            settings("profiles/p/mods/fabric-1.21.11"),
            [profile.join("options.txt"), profile.join("config")]
        );
        assert!(settings("profiles/p/mods/fabric-1.21.4").is_empty());
        assert!(settings("profiles/old/mods/fabric-1.8.9").is_empty());
        assert_eq!(
            settings("profiles/pack/mods"),
            [root.join("profiles/pack/config")]
        );
    }

    #[tokio::test]
    async fn a_root_is_known_by_name_or_its_game_folder() {
        let tmp = polyio::tempdir().await.unwrap();
        let named = tmp.dir_path().join(".LunarClient");
        let moved = tmp.dir_path().join("elsewhere");
        let other = tmp.dir_path().join("other");
        polyio::create_dir_all(&named).await.unwrap();
        polyio::create_dir_all(moved.join("offline/multiver"))
            .await
            .unwrap();
        polyio::create_dir_all(other.join("profiles"))
            .await
            .unwrap();

        assert!(looks_like_root(&named));
        assert!(looks_like_root(&moved));
        assert!(!looks_like_root(&other));
        assert!(detect_at(&other).await.unwrap().is_none());
    }
}
