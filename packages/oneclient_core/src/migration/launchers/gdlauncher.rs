//! GDLauncher, both of them
//!
//! The current app ("Carbon") keeps its data in `gdlauncher_carbon/data`
//! (movable through `runtime_path_override`), one folder per instance in
//! `instances/<folder>/` with an `instance.json` and the game in its
//! `instance/` subfolder. Sign-ins live in `gdl_conf.db`, outside them
//!
//! The legacy Electron app (`gdlauncher_next`, movable through
//! `override.data`) names each instance folder after the instance and keeps
//! its settings in a `config.json` beside the game files

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const CARBON_DIR: &str = "gdlauncher_carbon";
const LEGACY_DIR: &str = "gdlauncher_next";
/// Legacy GDLauncher's own files inside an instance folder
const LEGACY_EXCLUDE: &[&str] = &[
    "config.json",
    "manifest.json",
    "installing.lock",
    "background.*",
];

// ------------------------------------------------------------------ Carbon

/// Electron's `appData` holds Carbon's `userData` on Windows and macOS;
/// Linux uses the XDG data folder
pub fn default_root() -> Option<PathBuf> {
    let user_data = directories::BaseDirs::new()?.data_dir().join(CARBON_DIR);
    carbon_location(&user_data, super::env_dir("GDL_RUNTIME_PATH"))
}

fn carbon_location(user_data: &Path, configured: Option<PathBuf>) -> Option<PathBuf> {
    let saved = std::fs::read_to_string(user_data.join("runtime_path_override"))
        .ok()
        .map(|text| PathBuf::from(text.trim()));
    [configured, saved, Some(user_data.join("data"))]
        .into_iter()
        .flatten()
        .filter(|path| path.is_absolute())
        .find_map(|path| carbon_runtime(&path))
}

/// The runtime folder (`.../data`), or the `gdlauncher_carbon` folder above it
pub fn looks_like_root(root: &Path) -> bool {
    carbon_runtime(root).is_some()
}

fn carbon_runtime(root: &Path) -> Option<PathBuf> {
    [root.to_path_buf(), root.join("data")]
        .into_iter()
        .find(|dir| dir.join("instances").is_dir() && dir.join("gdl_conf.db").is_file())
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(runtime) = carbon_runtime(root) else {
        return Ok(None);
    };

    let mut instances = Vec::new();
    for dir in super::subfolders(&runtime.join("instances")).await {
        let Some(json) = super::read_json_file(&dir.join("instance.json")).await else {
            continue;
        };
        if let Some(instance) = read_carbon_instance(&dir, &json).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected GDLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::GdLauncher,
        root: runtime,
        instances,
        problem: None,
        settings: None,
    }))
}

async fn read_carbon_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    let config = &json["game_configuration"];
    let version = &config["version"];
    let mc_version = version["release"]
        .as_str()
        .or_else(|| version.as_str())?
        .to_string();
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = json["name"].as_str().unwrap_or(&folder).to_string();

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::GdLauncher,
        folder,
        name,
        dir.join("instance"),
        mc_version.clone(),
    );

    if let Some(loader) = version["modloaders"].as_array().and_then(|l| l.first()) {
        let kind = loader["type"]
            .as_str()
            .or_else(|| loader["type_"].as_str())
            .unwrap_or_default();
        match super::loader_named(kind) {
            Some(found) => {
                instance.loader = found;
                instance.loader_version = loader["version"]
                    .as_str()
                    .map(|v| super::strip_mc_prefix(v, &mc_version));
            }
            None => instance.unsupported_loader = Some(kind.to_string()),
        }
    }

    instance.icon = json["icon"]
        .as_str()
        .filter(|icon| !icon.contains("..") && !Path::new(icon).is_absolute())
        .map(|icon| dir.join(icon))
        .filter(|icon| icon.is_file());
    instance.notes = json["notes"]
        .as_str()
        .filter(|notes| !notes.trim().is_empty())
        .map(str::to_string);
    instance.played_secs = json["seconds_played"].as_u64().unwrap_or(0);
    instance.hints.last_played = super::parse_time(&json["last_played"]);
    instance.linked_pack = carbon_pack(&json["modpack"]);

    let text = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let mut settings = ExternalSettings {
        mem_max: config["memory"]["max_mb"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: text(&config["extra_java_args"]),
        hook_pre: text(&json["pre_launch_hook"]),
        hook_wrapper: text(&json["wrapper_command"]),
        hook_post: text(&json["post_exit_hook"]),
        ..ExternalSettings::default()
    };
    if let Some(java) = config["java_override"]["Path"].as_str() {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
    Some(instance)
}

fn carbon_pack(pack: &Value) -> Option<LinkedPack> {
    let provider = match pack["platform"].as_str()? {
        "Curseforge" | "CurseForge" => ProviderId::CurseForge,
        "Modrinth" => ProviderId::Modrinth,
        _ => return None,
    };
    let version_id =
        super::json_id(&pack["file_id"]).or_else(|| super::json_id(&pack["version_id"]))?;
    Some(LinkedPack {
        provider,
        project_id: super::json_id(&pack["project_id"])?,
        version_id,
    })
}

// ------------------------------------------------------------------ legacy

/// Electron's `appData`: Roaming on Windows, Application Support on macOS,
/// `~/.config` on Linux
pub fn default_legacy_root() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "linux")]
    let base = dirs.config_dir().join(LEGACY_DIR);
    #[cfg(not(target_os = "linux"))]
    let base = dirs.data_dir().join(LEGACY_DIR);
    let root = std::fs::read_to_string(base.join("override.data"))
        .ok()
        .map(|text| PathBuf::from(text.trim()))
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .unwrap_or(base);
    looks_like_legacy_root(&root).then_some(root)
}

pub fn looks_like_legacy_root(root: &Path) -> bool {
    let instances = root.join("instances");
    instances.is_dir()
        && std::fs::read_dir(&instances).is_ok_and(|mut entries| {
            entries.any(|entry| {
                entry.is_ok_and(|entry| {
                    let config = entry.path().join("config.json");
                    config.is_file() && !entry.path().join("instance.json").exists()
                })
            })
        })
}

#[tracing::instrument]
pub async fn detect_legacy_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_legacy_root(root) {
        return Ok(None);
    }

    let mut instances = Vec::new();
    for dir in super::subfolders(&root.join("instances")).await {
        if dir.join("installing.lock").exists() {
            continue;
        }
        let Some(json) = super::read_json_file(&dir.join("config.json")).await else {
            continue;
        };
        if let Some(instance) = read_legacy_instance(&dir, &json).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected legacy GDLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::GdLauncherLegacy,
        root: root.to_path_buf(),
        instances,
        problem: None,
        settings: None,
    }))
}

async fn read_legacy_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    let loader = &json["loader"];
    let mc_version = loader["mcVersion"].as_str()?.to_string();
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::GdLauncherLegacy,
        name.clone(),
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    let kind = loader["loaderType"].as_str().unwrap_or("vanilla");
    match super::loader_named(kind) {
        Some(found) => {
            instance.loader = found;
            if found != GameLoader::Vanilla {
                instance.loader_version = loader["loaderVersion"]
                    .as_str()
                    .map(|v| super::strip_mc_prefix(v, &mc_version));
            }
        }
        None => instance.unsupported_loader = Some(kind.to_string()),
    }

    instance.icon = json["background"]
        .as_str()
        .filter(|icon| !icon.contains(['/', '\\']))
        .map(|icon| dir.join(icon))
        .filter(|icon| icon.is_file());
    instance.notes = json["notes"]
        .as_str()
        .filter(|notes| !notes.trim().is_empty())
        .map(str::to_string);
    // Counted in minutes
    instance.played_secs = json["timePlayed"].as_u64().unwrap_or(0) * 60;
    instance.hints.last_played = super::parse_time(&json["lastPlayed"]);
    if loader["source"].as_str() == Some("curseforge")
        && let (Some(project_id), Some(version_id)) = (
            super::json_id(&loader["projectID"]),
            super::json_id(&loader["fileID"]),
        )
    {
        instance.linked_pack = Some(LinkedPack {
            provider: ProviderId::CurseForge,
            project_id,
            version_id,
        });
    }
    instance.layout.exclude = LEGACY_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let jvm_args = match &json["javaArgs"] {
        Value::String(args) => Some(args.trim().to_string()),
        Value::Array(args) => Some(
            args.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
    .filter(|args| !args.is_empty());
    let resolution = match (
        json["resolution"]["width"].as_u64(),
        json["resolution"]["height"].as_u64(),
    ) {
        (Some(w), Some(h)) if w > 0 && h > 0 => u32::try_from(w).ok().zip(u32::try_from(h).ok()),
        _ => None,
    };
    let mut settings = ExternalSettings {
        mem_max: json["javaMemory"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args,
        resolution,
        ..ExternalSettings::default()
    };
    if let Some(java) = json["customJavaPath"].as_str().filter(|p| !p.is_empty()) {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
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
    async fn reads_carbon_instances() {
        let dir = polyio::tempdir().await.unwrap();
        let user_data = dir.dir_path().join(CARBON_DIR);
        let runtime = user_data.join("data");
        write(runtime.join("gdl_conf.db"), "sqlite").await;
        write(
            runtime.join("instances/fo/instance.json"),
            r#"{"_version":"1","name":"Fabulously Optimized","icon":"icon.png",
                "last_played":"2025-03-01T18:22:05.123Z","seconds_played":5400,
                "modpack":{"platform":"Modrinth","project_id":"1KVo5zza","version_id":"abc123XY","locked":true},
                "game_configuration":{"version":{"release":"1.21.1","modloaders":[{"type":"Fabric","version":"0.16.9"}]},
                  "global_java_args":true,"extra_java_args":"-XX:+UseZGC","memory":{"min_mb":1024,"max_mb":6144}},
                "notes":""}"#,
        )
        .await;
        write(runtime.join("instances/fo/icon.png"), "png").await;
        write(runtime.join("instances/fo/instance/mods/sodium.jar"), "x").await;

        write(user_data.join("runtime_path_override"), "missing").await;
        assert_eq!(
            carbon_location(&user_data, Some(user_data.join("gone"))),
            Some(runtime.clone())
        );

        // Picked by hand at the folder above the runtime
        let detection = detect_at(&user_data).await.unwrap().unwrap();
        assert_eq!(detection.root, runtime);
        let fo = &detection.instances[0];
        assert_eq!(fo.name, "Fabulously Optimized");
        assert_eq!(fo.mc_version, "1.21.1");
        assert_eq!(fo.loader, GameLoader::Fabric);
        assert_eq!(fo.loader_version.as_deref(), Some("0.16.9"));
        assert_eq!(fo.game_dir, runtime.join("instances/fo/instance"));
        assert_eq!(fo.played_secs, 5400);
        assert_eq!(fo.settings.mem_max, Some(6144));
        assert_eq!(fo.settings.jvm_args.as_deref(), Some("-XX:+UseZGC"));
        assert!(fo.icon.is_some());
        assert_eq!(fo.hints.last_played, Some(1_740_853_325));
        assert_eq!(
            fo.linked_pack
                .as_ref()
                .map(|p| (p.provider, p.version_id.as_str())),
            Some((ProviderId::Modrinth, "abc123XY"))
        );
    }

    #[tokio::test]
    async fn reads_legacy_instances() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(
            root.join("instances/All the Mods 6/config.json"),
            r#"{"loader":{"loaderType":"forge","loaderVersion":"1.16.5-36.2.0","mcVersion":"1.16.5",
                "source":"curseforge","projectID":381671,"fileID":3567890,"sourceName":"All the Mods 6"},
                "mods":[],"timePlayed":125,"lastPlayed":1650000000000,"background":"background.png",
                "javaMemory":6144,"javaArgs":"-XX:+UseG1GC","notes":"hello"}"#,
        )
        .await;
        write(root.join("instances/Broken/installing.lock"), "").await;
        write(
            root.join("instances/Broken/config.json"),
            r#"{"loader":{"loaderType":"vanilla","mcVersion":"1.20.1"}}"#,
        )
        .await;

        assert!(looks_like_legacy_root(root));
        assert!(!looks_like_root(root));
        let detection = detect_legacy_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 1);
        let atm = &detection.instances[0];
        assert_eq!(atm.name, "All the Mods 6");
        assert_eq!(atm.loader, GameLoader::Forge);
        assert_eq!(atm.loader_version.as_deref(), Some("36.2.0"));
        assert_eq!(atm.played_secs, 125 * 60);
        assert_eq!(atm.hints.last_played, Some(1_650_000_000));
        assert_eq!(atm.settings.mem_max, Some(6144));
        assert_eq!(atm.notes.as_deref(), Some("hello"));
        assert_eq!(
            atm.linked_pack.as_ref().map(|p| p.project_id.as_str()),
            Some("381671")
        );
    }
}
