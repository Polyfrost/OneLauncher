//! The CurseForge app keeps its Minecraft instances under a "modding root"
//! (`~/curseforge/minecraft` by default, `~/Documents/curseforge/minecraft`
//! on macOS), one folder per instance in `Instances/` holding the game and
//! a `minecraftinstance.json`
//!
//! A moved root is recorded in the registry on Windows
//! (`HKCU\SOFTWARE\Overwolf\CurseForge`, `minecraft_root`) and in the app's
//! `storage.json` elsewhere. The vanilla launcher the app runs, and its
//! sign-ins, sit in `Install/`, outside every instance

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack};

const INSTANCES_DIR: &str = "Instances";
const INSTANCE_FILE: &str = "minecraftinstance.json";

const INSTANCE_EXCLUDE: &[&str] = &[
    INSTANCE_FILE,
    "manifest.json",
    "profileImage",
    ".curseclient",
];

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    roots.extend(registry_root());
    roots.extend(storage_root());
    if let Some(dirs) = directories::BaseDirs::new() {
        let home = dirs.home_dir();
        roots.push(home.join("curseforge/minecraft"));
        if let Some(user) = directories::UserDirs::new()
            && let Some(documents) = user.document_dir()
        {
            roots.push(documents.join("curseforge/minecraft"));
        }
        roots.push(home.join("Documents/curseforge/minecraft"));
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for root in roots {
        if looks_like_root(&root) && !unique.iter().any(|known| super::same_folder(known, &root)) {
            unique.push(root);
        }
    }
    unique
}

#[cfg(target_os = "windows")]
fn registry_root() -> Option<PathBuf> {
    let key = windows_registry::CURRENT_USER
        .open(r"SOFTWARE\Overwolf\CurseForge")
        .ok()?;
    let root = key.get_string("minecraft_root").ok()?;
    Some(super::tidy_path(&root)).filter(|dir| dir.is_dir())
}

#[cfg(not(target_os = "windows"))]
fn registry_root() -> Option<PathBuf> {
    None
}

/// `storage.json` keeps the Minecraft settings as a JSON string inside JSON
fn storage_root() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    let candidates = [
        dirs.data_dir().join("CurseForge").join("storage.json"),
        dirs.config_dir().join("CurseForge").join("storage.json"),
    ];
    candidates.iter().find_map(|file| {
        let text = std::fs::read_to_string(file).ok()?;
        let storage: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        let settings = match &storage["minecraft-settings"] {
            Value::String(inner) => serde_json::from_str::<Value>(inner).ok()?,
            other => other.clone(),
        };
        let root = settings["minecraftRoot"].as_str()?;
        Some(super::tidy_path(root)).filter(|dir| looks_like_root(dir))
    })
}

pub fn looks_like_root(root: &Path) -> bool {
    instances_dir(root).is_some()
}

fn instances_dir(root: &Path) -> Option<PathBuf> {
    let holds_instances = |dir: &Path| {
        std::fs::read_dir(dir).is_ok_and(|mut entries| {
            entries.any(|entry| entry.is_ok_and(|e| e.path().join(INSTANCE_FILE).is_file()))
        })
    };
    [root.join(INSTANCES_DIR), root.to_path_buf()]
        .into_iter()
        .find(|dir| holds_instances(dir))
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(instances_dir) = instances_dir(root) else {
        return Ok(None);
    };

    let mut instances = Vec::new();
    for dir in super::subfolders(&instances_dir).await {
        let Some(json) = super::read_json_file(&dir.join(INSTANCE_FILE)).await else {
            continue;
        };
        if let Some(instance) = read_instance(&dir, &json) {
            instances.push(instance);
        }
    }
    Ok(Some(ExternalDetection::by_name(
        ExternalLauncher::CurseForge,
        root,
        instances,
    )))
}

fn read_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    let mc_version = json["gameVersion"]
        .as_str()
        .or_else(|| json["baseModLoader"]["minecraftVersion"].as_str())?
        .to_string();
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = super::json_text(&json["name"]).unwrap_or_else(|| folder.clone());
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::CurseForge,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    let base = &json["baseModLoader"];
    if !base.is_null() {
        let (loader, version) = read_loader(base, &mc_version);
        match loader {
            Ok(loader) => {
                instance.loader = loader;
                instance.loader_version = version;
            }
            Err(name) => instance.unsupported_loader = Some(name),
        }
    }

    instance.icon = json["profileImagePath"]
        .as_str()
        .map(PathBuf::from)
        .filter(|icon| icon.is_file());
    instance.hints.last_played = super::parse_time(&json["lastPlayed"]);
    instance.linked_pack = linked_pack(json);
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();
    instance.settings = ExternalSettings {
        mem_max: (json["isMemoryOverride"].as_bool() == Some(true))
            .then(|| json["allocatedMemory"].as_u64())
            .flatten()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: super::json_text(&json["javaArgsOverride"]),
        ..ExternalSettings::default()
    };
    Some(instance)
}

/// The loader from CurseForge's numbered `type`, falling back to the name
/// it installs under (`forge-47.2.0`, `fabric-0.13.3-1.18.2`,
/// `neoforge-1.20.1-47.1.106`)
fn read_loader(base: &Value, mc_version: &str) -> (Result<GameLoader, String>, Option<String>) {
    let name = base["name"].as_str().unwrap_or_default();
    let (prefix, rest) = name.split_once('-').unwrap_or((name, ""));
    let by_type = match base["type"].as_u64() {
        Some(1) => Some(GameLoader::Forge),
        Some(4) => Some(GameLoader::Fabric),
        Some(5) => Some(GameLoader::Quilt),
        Some(6) => Some(GameLoader::NeoForge),
        _ => None,
    };
    let loader = match by_type.or_else(|| super::loader_named(prefix)) {
        Some(loader) => Ok(loader),
        None => Err(if prefix.is_empty() {
            "an unknown loader".to_string()
        } else {
            prefix.to_string()
        }),
    };

    let version = super::json_text(&base["forgeVersion"])
        .or_else(|| {
            let rest = super::strip_mc_prefix(rest, mc_version);
            let rest = rest
                .strip_suffix(&format!("-{mc_version}"))
                .unwrap_or(&rest)
                .to_string();
            Some(rest).filter(|v| !v.is_empty())
        })
        .map(|v| super::strip_mc_prefix(&v, mc_version));
    (loader, version)
}

fn linked_pack(json: &Value) -> Option<LinkedPack> {
    let installed = &json["installedModpack"];
    let project_id =
        super::json_id(&json["projectID"]).or_else(|| super::json_id(&installed["addonID"]))?;
    let version_id = super::json_id(&json["fileID"])
        .or_else(|| super::json_id(&installed["installedFile"]["id"]))?;
    Some(LinkedPack {
        provider: ProviderId::CurseForge,
        project_id,
        version_id,
    })
}
