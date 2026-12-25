//! X Minecraft Launcher keeps its settings in `xmcl/` (Electron's
//! `appData`) and its game data in the folder named by the plain-text file
//! `xmcl/root` (`~/.minecraftx` by default). Every instance is a folder in
//! `<root>/instances/` with an `instance.json`; instances kept elsewhere
//! are listed by path in `instances.json`, along with the groups
//!
//! Sign-ins (`user.json`, `secret/`) stay in `xmcl/`, outside every instance

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const APP_DIR: &str = "xmcl";
const INSTANCE_FILE: &str = "instance.json";
const ICON_EXTENSIONS: &[&str] = &["png", "gif", "ico", "jpg", "webp"];

const INSTANCE_EXCLUDE: &[&str] = &[INSTANCE_FILE, "icon.*", "server.json"];

fn app_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "linux")]
    let dir = dirs.config_dir().join(APP_DIR);
    #[cfg(not(target_os = "linux"))]
    let dir = dirs.data_dir().join(APP_DIR);
    Some(dir)
}

fn configured_root() -> Option<PathBuf> {
    let app = app_dir()?;
    let root = std::fs::read_to_string(app.join("root"))
        .ok()
        .map(|text| super::tidy_path(&text))
        .filter(|dir| dir.is_dir())
        .unwrap_or(app);
    Some(root)
}

pub fn default_root() -> Option<PathBuf> {
    configured_root().filter(|root| looks_like_root(root))
}

fn is_instance(dir: &Path) -> bool {
    // ATLauncher and the FTB App also write `instance.json`; XMCL's alone
    // has `runtime`
    std::fs::read_to_string(dir.join(INSTANCE_FILE)).is_ok_and(|text| text.contains("\"runtime\""))
}

pub fn looks_like_root(root: &Path) -> bool {
    let own = std::fs::read_dir(root.join("instances"))
        .is_ok_and(|mut entries| entries.any(|entry| entry.is_ok_and(|e| is_instance(&e.path()))));
    // Every instance can be kept elsewhere. The app folder's list only speaks
    // for the root XMCL uses, not for any folder the player points at
    own || lists_instance(root) || listing_dir_of_app(root).is_some_and(|app| lists_instance(&app))
}

/// The app folder, when `root` is the one XMCL uses
fn listing_dir_of_app(root: &Path) -> Option<PathBuf> {
    configured_root().filter(|used| super::same_folder(used, root))?;
    app_dir()
}

fn lists_instance(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("instances.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|listing| {
            listing["instances"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|path| is_instance(&super::tidy_path(path)))
        })
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    // Newer builds keep the list in the app folder, older ones in the root
    let mut listing = Value::Null;
    for dir in listing_dir_of_app(root)
        .into_iter()
        .chain([root.to_path_buf()])
    {
        if let Some(json) = super::read_json_file(&dir.join("instances.json")).await {
            listing = json;
            break;
        }
    }

    let mut dirs = super::subfolders(&root.join("instances")).await;
    for path in listing["instances"].as_array().into_iter().flatten() {
        if let Some(path) = path.as_str().map(super::tidy_path)
            && path.is_dir()
            && !dirs.iter().any(|known| super::same_folder(known, &path))
        {
            dirs.push(path);
        }
    }

    let mut groups: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for group in listing["groups"].as_array().into_iter().flatten() {
        let Some(name) = group["name"].as_str() else {
            continue;
        };
        for path in group["instances"].as_array().into_iter().flatten() {
            if let Some(path) = path.as_str() {
                groups
                    .entry(super::tidy_path(path))
                    .or_default()
                    .push(name.to_string());
            }
        }
    }

    let mut instances = Vec::new();
    for dir in dirs {
        let Some(json) = super::read_json_file(&dir.join(INSTANCE_FILE)).await else {
            continue;
        };
        if let Some(mut instance) = read_instance(&dir, &json).await {
            instance.groups = groups.get(&dir).cloned().unwrap_or_default();
            instances.push(instance);
        }
    }
    Ok(Some(ExternalDetection::by_name(
        ExternalLauncher::Xmcl,
        root,
        instances,
    )))
}

async fn read_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    if json["edition"].as_str() == Some("bedrock") {
        return None;
    }
    let runtime = &json["runtime"];
    let present = |key: &str| super::json_text(&runtime[key]);
    let mc_version = present("minecraft")?;
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = super::json_text(&json["name"]).unwrap_or_else(|| folder.clone());
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::Xmcl,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    if let Some((loader, version)) = [
        ("neoForged", GameLoader::NeoForge),
        ("forge", GameLoader::Forge),
        ("quiltLoader", GameLoader::Quilt),
        ("fabricLoader", GameLoader::Fabric),
    ]
    .into_iter()
    .find_map(|(key, loader)| present(key).map(|v| (loader, v)))
    {
        instance.loader = loader;
        instance.loader_version = Some(super::strip_mc_prefix(&version, &mc_version));
    }
    if present("labyMod").is_some() {
        instance.skipped_parts.push("LabyMod".to_string());
    }
    if present("optifine").is_some() {
        instance.skipped_parts.push("OptiFine".to_string());
    }

    instance.icon = ICON_EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("icon.{ext}")))
        .find(|icon| icon.is_file());
    instance.notes = super::json_text(&json["description"]);
    instance.played_secs = json["playtime"].as_u64().unwrap_or(0) / 1000;
    instance.hints.last_played = super::parse_time(&json["lastPlayedDate"]);
    instance.linked_pack = linked_pack(&json["upstream"]);
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let vm_options: Vec<&str> = json["vmOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut settings = ExternalSettings {
        // `"auto"` and `false` leave the numbers unused
        mem_max: (json["assignMemory"].as_bool() == Some(true))
            .then(|| json["maxMemory"].as_u64())
            .flatten()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: Some(vm_options.join(" ")).filter(|args| !args.trim().is_empty()),
        env: json["env"]
            .as_object()
            .map(|env| {
                env.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default(),
        ..ExternalSettings::default()
    };
    settings.java_major = java::major_named(&json["java"]).await;
    instance.settings = settings;
    Some(instance)
}

fn linked_pack(upstream: &Value) -> Option<LinkedPack> {
    match upstream["type"].as_str()? {
        "modrinth-modpack" => LinkedPack::from_ids(
            ProviderId::Modrinth,
            &upstream["projectId"],
            &upstream["versionId"],
        ),
        "curseforge-modpack" => LinkedPack::from_ids(
            ProviderId::CurseForge,
            &upstream["modId"],
            &upstream["fileId"],
        ),
        _ => None,
    }
}
