//! HMCL (Hello Minecraft! Launcher) is portable: it runs the versions of
//! one or more game folders (`versions/<id>/<id>.json`), each version in
//! the game folder or, isolated, in `versions/<id>/` itself
//!
//! Two config formats are in use:
//! - up to 3.15, `hmcl.json` beside the launcher (or in `.hmcl/`) lists the
//!   game folders under `configurations.<name>.gameDir`, and each version
//!   keeps its settings in `versions/<id>/hmclversion.cfg` (`gameDirType`
//!   1 = isolated, 2 = `gameDir`)
//! - from 3.16, `config/game-directories.json` (`directories[].path`, in
//!   `.hmcl/` beside the launcher or the per-user folder) and
//!   `versions/<id>/.hmcl/config/instance-game-settings.json`, whose
//!   `runningDirectory` override isolates the version when empty
//!
//! Modpack versions (`modpack.cfg`) always run isolated. Sign-ins live in
//! `hmcl.json` and the `config/*accounts*.json` files, never in a game folder

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, java, version_json,
};
use crate::LauncherResult;

const LEGACY_CONFIGS: &[&str] = &[".hmcl/hmcl.json", "hmcl.json", ".hmcl.json"];
const DIRECTORY_LISTS: &[&str] = &[
    ".hmcl/config/game-directories.json",
    "config/game-directories.json",
    "config/user-game-directories.json",
];
const VERSION_CFG: &str = "hmclversion.cfg";
const INSTANCE_SETTINGS: &str = ".hmcl/config/instance-game-settings.json";
const ICON_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

fn user_dir() -> Option<PathBuf> {
    if let Some(dir) = super::env_dir("HMCL_USER_HOME") {
        return Some(dir);
    }
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "windows")]
    let dir = dirs.data_dir().join(".hmcl");
    #[cfg(not(target_os = "windows"))]
    let dir = dirs.data_dir().join("hmcl");
    Some(dir)
}

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = user_dir()
        && DIRECTORY_LISTS.iter().any(|file| dir.join(file).is_file())
    {
        roots.push(dir);
    }
    // The "Home" profile runs the regular `.minecraft`
    if let Some(mc) = super::super::vanilla::old_root()
        && has_hmcl_versions(&mc)
    {
        roots.push(mc);
    }
    roots
}

/// HMCL leaves its settings files in the versions it ran
fn has_hmcl_versions(game_dir: &Path) -> bool {
    std::fs::read_dir(game_dir.join("versions")).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry.is_ok_and(|e| {
                e.path().join(VERSION_CFG).is_file() || e.path().join(INSTANCE_SETTINGS).is_file()
            })
        })
    })
}

pub fn looks_like_root(root: &Path) -> bool {
    LEGACY_CONFIGS
        .iter()
        .chain(DIRECTORY_LISTS)
        .any(|file| root.join(file).is_file())
        || has_hmcl_versions(root)
        || has_hmcl_versions(&root.join(".minecraft"))
}

/// Every game folder the configs name, plus the obvious ones
async fn game_dirs(root: &Path) -> Vec<PathBuf> {
    let resolve = |path: &str| {
        let path = super::tidy_path(path);
        if path.is_absolute() {
            path
        } else {
            root.join(path)
        }
    };
    let mut dirs = Vec::new();
    for file in LEGACY_CONFIGS {
        let Some(json) = super::read_json_file(&root.join(file)).await else {
            continue;
        };
        for profile in json["configurations"].as_object().into_iter().flatten() {
            if let Some(dir) = profile.1["gameDir"].as_str() {
                dirs.push(resolve(dir));
            }
        }
    }
    for file in DIRECTORY_LISTS {
        let Some(json) = super::read_json_file(&root.join(file)).await else {
            continue;
        };
        for entry in json["directories"].as_array().into_iter().flatten() {
            if let Some(dir) = entry["path"].as_str() {
                dirs.push(resolve(dir));
            }
        }
    }
    dirs.push(root.join(".minecraft"));
    dirs.push(root.to_path_buf());

    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if dir.join("versions").is_dir()
            && !unique.iter().any(|known| super::same_folder(known, &dir))
        {
            unique.push(dir);
        }
    }
    unique
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let mut instances = Vec::new();
    for game_dir in game_dirs(root).await {
        let versions_dir = game_dir.join("versions");
        for id in version_json::list_versions(&versions_dir).await {
            if let Some(instance) = read_version(&game_dir, &id).await {
                instances.push(instance);
            }
        }
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected HMCL");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Hmcl,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

/// Where a version runs and the settings it overrides
struct VersionSetup {
    run_dir: RunDir,
    settings: ExternalSettings,
}

enum RunDir {
    Shared,
    Isolated,
    Custom(PathBuf),
    /// Nothing says; decided by whether the version folder holds a game
    Unknown,
}

async fn read_version(game_dir: &Path, id: &str) -> Option<ExternalInstance> {
    let versions_dir = game_dir.join("versions");
    let version_dir = versions_dir.join(id);
    let setup = match super::read_json_file(&version_dir.join(INSTANCE_SETTINGS)).await {
        Some(json) => new_settings(&json).await,
        None => match super::read_json_file(&version_dir.join(VERSION_CFG)).await {
            Some(json) => legacy_settings(&json).await,
            None => VersionSetup {
                run_dir: RunDir::Unknown,
                settings: ExternalSettings::default(),
            },
        },
    };
    let modpack = version_dir.join("modpack.cfg").is_file();
    let run_dir = match setup.run_dir {
        _ if modpack => version_dir.clone(),
        RunDir::Isolated => version_dir.clone(),
        RunDir::Custom(dir) if super::there_or_unplugged(&dir) => dir,
        RunDir::Shared | RunDir::Custom(_) => game_dir.to_path_buf(),
        RunDir::Unknown => {
            if version_json::holds_game(&version_dir) {
                version_dir.clone()
            } else {
                game_dir.to_path_buf()
            }
        }
    };

    let mut instance =
        version_json::version_instance(ExternalLauncher::Hmcl, &versions_dir, id, run_dir.clone())
            .await?;
    instance.settings = setup.settings;
    instance.icon = ICON_EXTENSIONS
        .iter()
        .map(|ext| version_dir.join(format!("icon.{ext}")))
        .find(|icon| icon.is_file());
    if run_dir == version_dir {
        instance.layout.exclude = version_json::version_files(id);
        instance.hints.client_profile &= !modpack;
    }
    if modpack
        && let Some(cfg) = super::read_json_file(&version_dir.join("modpack.cfg")).await
        && let Some(name) = cfg["name"].as_str().filter(|n| !n.trim().is_empty())
    {
        instance.name = name.to_string();
    }
    Some(instance)
}

fn memory(value: &Value) -> Option<u32> {
    value
        .as_f64()
        .map(|mb| mb as u64)
        .and_then(|mb| u32::try_from(mb).ok())
        .filter(|mb| *mb >= 512)
}

fn size(width: &Value, height: &Value) -> Option<(u32, u32)> {
    let w = u32::try_from(width.as_f64()? as u64).ok()?;
    let h = u32::try_from(height.as_f64()? as u64).ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

/// 3.16+: only the properties listed in `overrideProperties` belong to the
/// instance
async fn new_settings(json: &Value) -> VersionSetup {
    let overridden: Vec<&str> = json["overrideProperties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let has = |key: &str| overridden.contains(&key);
    let mut settings = ExternalSettings::default();
    if has("maxMemory") && json["autoMemory"].as_bool() != Some(true) {
        settings.mem_max = memory(&json["maxMemory"]);
    }
    if has("jvmOptions") {
        settings.jvm_args = json["jvmOptions"]
            .as_str()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);
    }
    if has("width") || has("height") {
        settings.resolution = size(&json["width"], &json["height"]);
    }
    if has("windowType") && json["windowType"].as_str() == Some("FULLSCREEN") {
        settings.fullscreen = Some(true);
    }
    if (has("customJavaPath") || has("javaType"))
        && json["javaType"].as_str() == Some("CUSTOM")
        && let Some(java) = json["customJavaPath"].as_str().filter(|p| !p.is_empty())
    {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    let run_dir = if has("runningDirectory") {
        match json["runningDirectory"].as_str().map(str::trim) {
            None | Some("") => RunDir::Isolated,
            Some(dir) => RunDir::Custom(super::tidy_path(dir)),
        }
    } else {
        RunDir::Unknown
    };
    VersionSetup { run_dir, settings }
}

/// Up to 3.15: `usesGlobal` hands everything to the profile's settings
async fn legacy_settings(json: &Value) -> VersionSetup {
    if json["usesGlobal"].as_bool() == Some(true) {
        return VersionSetup {
            run_dir: RunDir::Unknown,
            settings: ExternalSettings::default(),
        };
    }
    let mut settings = ExternalSettings {
        mem_max: (json["autoMemory"].as_bool() != Some(true))
            .then(|| memory(&json["maxMemory"]))
            .flatten(),
        jvm_args: json["javaArgs"]
            .as_str()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string),
        resolution: size(&json["width"], &json["height"]),
        fullscreen: json["fullscreen"].as_bool().filter(|f| *f),
        ..ExternalSettings::default()
    };
    if let Some(java) = json["javaDir"].as_str().filter(|p| !p.is_empty()) {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    // An ordinal or the name, depending on the version that wrote it
    let kind = match &json["gameDirType"] {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => match s.to_ascii_uppercase().as_str() {
            "ROOT_FOLDER" => Some(0),
            "VERSION_FOLDER" => Some(1),
            "CUSTOM" => Some(2),
            _ => None,
        },
        _ => None,
    };
    let run_dir = match kind {
        Some(0) => RunDir::Shared,
        Some(1) => RunDir::Isolated,
        Some(2) => json["gameDir"]
            .as_str()
            .filter(|d| !d.trim().is_empty())
            .map_or(RunDir::Unknown, |d| RunDir::Custom(super::tidy_path(d))),
        _ => RunDir::Unknown,
    };
    VersionSetup { run_dir, settings }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_common::domain::GameLoader;

    async fn write(path: PathBuf, body: &str) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(path, body.as_bytes().to_vec()).await.unwrap();
    }

    #[tokio::test]
    async fn reads_both_config_generations() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join("HMCL");
        let mc = root.join(".minecraft");
        write(
            root.join("hmcl.json"),
            r#"{"last":"Default","configurations":{"Default":{"gameDir":".minecraft"}},"accounts":[{"secret":1}]}"#,
        )
        .await;
        // A merged loader version with HMCL's `patches`
        write(
            mc.join("versions/Fabric 1.20.1/Fabric 1.20.1.json"),
            r#"{"id":"Fabric 1.20.1","patches":[{"id":"game","version":"1.20.1"},{"id":"fabric","version":"0.15.7"}]}"#,
        )
        .await;
        write(
            mc.join("versions/Fabric 1.20.1/hmclversion.cfg"),
            r#"{"usesGlobal":false,"maxMemory":6144,"javaArgs":"-XX:+UseG1GC","width":1280,"height":720,"gameDirType":1}"#,
        )
        .await;
        write(mc.join("versions/Fabric 1.20.1/icon.png"), "png").await;
        write(mc.join("versions/1.21.4/1.21.4.json"), r#"{"id":"1.21.4"}"#).await;
        write(
            mc.join("versions/1.21.4/.hmcl/config/instance-game-settings.json"),
            r#"{"overrideProperties":["maxMemory"],"maxMemory":4096.0,"autoMemory":false,"runningDirectory":""}"#,
        )
        .await;

        assert!(looks_like_root(&root));
        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);
        let by_id = |id: &str| detection.instances.iter().find(|i| i.id == id).unwrap();

        let fabric = by_id("Fabric 1.20.1");
        assert_eq!(fabric.mc_version, "1.20.1");
        assert_eq!(fabric.loader, GameLoader::Fabric);
        assert_eq!(fabric.loader_version.as_deref(), Some("0.15.7"));
        assert_eq!(fabric.game_dir, mc.join("versions/Fabric 1.20.1"));
        assert_eq!(fabric.settings.mem_max, Some(6144));
        assert_eq!(fabric.settings.resolution, Some((1280, 720)));
        assert!(fabric.icon.is_some());
        assert!(fabric.layout.exclude.contains(&VERSION_CFG.to_string()));

        let vanilla = by_id("1.21.4");
        assert_eq!(vanilla.settings.mem_max, Some(4096));
        // `runningDirectory` was not overridden, so the shared folder runs it
        assert_eq!(vanilla.game_dir, mc);
        assert!(vanilla.hints.client_profile);
    }
}
