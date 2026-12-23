//! SKLauncher, in both of its generations
//!
//! SKLauncher 3 runs in the regular `.minecraft`, keeps its own files in
//! `.minecraft/sklauncher/` and its profiles in the same
//! `launcher_profiles.json` the Minecraft Launcher uses (a profile with
//! "separate instance folder" gets `instances/<name>` as its `gameDir`), so
//! those are read the Minecraft Launcher's way
//!
//! SKLauncher 4 moved to `.sklauncher` (`sklauncher` without the dot on
//! macOS) with an `instances.json` listing each instance's folder, game
//! version and loader; the layout of that file is known only from other
//! importers. Sign-ins (`accounts.bin` and the like) stay in the launcher's
//! own folders

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, minecraft_launcher};

const V3_DIR: &str = "sklauncher";
const V4_INSTANCES: &str = "instances.json";

fn v4_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "windows")]
    let dir = dirs.data_dir().join(".sklauncher");
    #[cfg(target_os = "macos")]
    let dir = dirs.data_dir().join("sklauncher");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let dir = dirs.home_dir().join(".sklauncher");
    Some(dir)
}

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = v4_dir()
        && looks_like_root(&dir)
    {
        roots.push(dir);
    }
    if let Some(mc) = super::super::vanilla::old_root()
        && looks_like_root(&mc.join(V3_DIR))
    {
        roots.push(mc.join(V3_DIR));
    }
    roots
}

/// SKLauncher 4's folder, SKLauncher 3's `sklauncher/` folder, or the
/// `.minecraft` holding it
pub fn looks_like_root(root: &Path) -> bool {
    root.join(V4_INSTANCES).is_file() || (v3_game_dir(root).is_some())
}

/// The `.minecraft` an SKLauncher 3 folder belongs to
fn v3_game_dir(root: &Path) -> Option<PathBuf> {
    let candidates = [
        root.parent().map(Path::to_path_buf).filter(|_| {
            root.is_dir()
                && root
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(V3_DIR))
        }),
        Some(root.to_path_buf()).filter(|dir| dir.join(V3_DIR).is_dir()),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|mc| minecraft_launcher::looks_like_root(mc))
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let instances = if root.join(V4_INSTANCES).is_file() {
        read_v4(root).await
    } else if let Some(mc) = v3_game_dir(root) {
        let Some(found) = minecraft_launcher::detect_at(&mc).await? else {
            return Ok(None);
        };
        found
            .instances
            .into_iter()
            .map(|mut instance| {
                instance.launcher = ExternalLauncher::SkLauncher;
                instance
            })
            .collect()
    } else {
        return Ok(None);
    };
    tracing::info!(instances = instances.len(), "detected SKLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::SkLauncher,
        root: root.to_path_buf(),
        instances,
        problem: None,
        settings: None,
    }))
}

async fn read_v4(root: &Path) -> Vec<ExternalInstance> {
    let Some(file) = super::read_json_file(&root.join(V4_INSTANCES)).await else {
        return Vec::new();
    };
    let data_dir = super::read_json_file(&root.join("location.json"))
        .await
        .and_then(|json| json["dataDir"].as_str().map(super::tidy_path))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| root.to_path_buf());

    let mut instances = Vec::new();
    for entry in file["instances"].as_array().into_iter().flatten() {
        if let Some(instance) = read_v4_instance(entry, &data_dir).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    instances
}

async fn read_v4_instance(entry: &Value, data_dir: &Path) -> Option<ExternalInstance> {
    let id = super::json_id(&entry["id"])?;
    let mc_version = entry["minecraftVersion"].as_str()?.to_string();
    let game_dir = entry["directory"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty())
        .map(super::tidy_path)
        .map(|dir| {
            if dir.is_absolute() {
                dir
            } else {
                data_dir.join(dir)
            }
        })
        .unwrap_or_else(|| data_dir.join("instances").join(&id));
    if !game_dir.is_dir() {
        return None;
    }
    let name = entry["name"].as_str().unwrap_or(&id).to_string();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::SkLauncher,
        id,
        name,
        game_dir.clone(),
        mc_version.clone(),
    );
    let kind = entry["gameType"]
        .as_str()
        .or_else(|| entry["type"].as_str())
        .unwrap_or("vanilla");
    match super::loader_named(kind) {
        Some(loader) => {
            instance.loader = loader;
            if loader != GameLoader::Vanilla {
                instance.loader_version = entry["loaderVersion"]
                    .as_str()
                    .map(|v| super::strip_mc_prefix(v, &mc_version));
            }
        }
        None => instance.unsupported_loader = Some(kind.to_string()),
    }
    instance.hints.client_profile = instance.loader == GameLoader::Vanilla;
    instance.hints.last_played = super::modified_secs(&game_dir.join("options.txt")).await;
    instance.settings.mem_max = entry["memoryMax"]
        .as_u64()
        .and_then(|mb| u32::try_from(mb).ok())
        .filter(|mb| *mb >= 512);
    Some(instance)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn write(path: PathBuf, body: &str) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(path, body.as_bytes().to_vec()).await.unwrap();
    }

    #[tokio::test]
    async fn version_3_reads_the_shared_profiles() {
        let dir = polyio::tempdir().await.unwrap();
        let mc = dir.dir_path().join(".minecraft");
        let instance = mc.join("instances/My_Fabric");
        write(mc.join("sklauncher/sklauncher_logs.txt"), "").await;
        write(instance.join("options.txt"), "x").await;
        write(
            mc.join("launcher_profiles.json"),
            &serde_json::json!({"profiles": {
                "a": {"type": "custom", "name": "My Fabric", "lastVersionId": "fabric-loader-0.16.10-1.21.4",
                      "gameDir": instance.to_string_lossy(), "lastUsed": "2026-01-01T00:00:00.000Z"}
            }})
            .to_string(),
        )
        .await;

        // The Minecraft Launcher's own folder is not SKLauncher's
        let plain = dir.dir_path().join("plain");
        write(plain.join("launcher_profiles.json"), "{}").await;
        assert!(!looks_like_root(&plain));
        assert!(!looks_like_root(&plain.join(V3_DIR)));

        assert!(looks_like_root(&mc));
        assert!(looks_like_root(&mc.join(V3_DIR)));
        let detection = detect_at(&mc.join(V3_DIR)).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 1);
        let fabric = &detection.instances[0];
        assert_eq!(fabric.launcher, ExternalLauncher::SkLauncher);
        assert_eq!(fabric.loader, GameLoader::Fabric);
        assert_eq!(fabric.game_dir, instance);
    }

    #[tokio::test]
    async fn version_4_reads_its_instance_list() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".sklauncher");
        write(root.join("instances/abc/options.txt"), "x").await;
        write(
            root.join(V4_INSTANCES),
            r#"{"instances":[{"id":"abc","name":"Survival","type":"custom","directory":"",
                "minecraftVersion":"1.21.4","gameType":"FABRIC","loaderVersion":"0.16.10","memoryMax":4096},
                {"id":"gone","name":"Deleted","minecraftVersion":"1.20.1"}]}"#,
        )
        .await;

        let detection = super::super::detect_folder(root.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detection.launcher, ExternalLauncher::SkLauncher);
        assert_eq!(detection.instances.len(), 1);
        let survival = &detection.instances[0];
        assert_eq!(survival.name, "Survival");
        assert_eq!(survival.loader, GameLoader::Fabric);
        assert_eq!(survival.settings.mem_max, Some(4096));
        assert_eq!(survival.game_dir, root.join("instances/abc"));
    }
}
