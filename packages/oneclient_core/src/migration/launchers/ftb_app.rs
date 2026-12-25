//! The FTB App keeps its data in `.ftba` (`%LOCALAPPDATA%` on Windows,
//! Application Support on macOS, the home folder on Linux) with one folder
//! per instance in `instances/` (movable through `instanceLocation` in
//! `storage/settings.json`). Each folder is the game directory and holds an
//! `instance.json`
//!
//! Sign-ins live in `storage/` (`credentials.encr`, `mc-accounts.json`),
//! outside every instance

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::ProviderId;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const INSTANCE_EXCLUDE: &[&str] = &[
    "instance.json",
    "instance.json.bak",
    ".ftbapp",
    "folder.jpg",
    "version.json",
];

/// `packType` for packs installed from CurseForge; `id`/`versionId` are then
/// CurseForge's project and file ids
const CURSEFORGE_PACK: u64 = 1;

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        #[cfg(target_os = "windows")]
        roots.push(dirs.data_local_dir().join(".ftba"));
        #[cfg(target_os = "macos")]
        roots.push(dirs.data_dir().join(".ftba"));
        roots.push(dirs.home_dir().join(".ftba"));
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    instances_dir(root).is_dir() && (root.join("storage").is_dir() || root.join("bin").is_dir())
}

fn instances_dir(root: &Path) -> PathBuf {
    ["storage/settings.json", "bin/settings.json"]
        .iter()
        .find_map(|file| {
            let text = std::fs::read_to_string(root.join(file)).ok()?;
            let json: Value = serde_json::from_str(&text).ok()?;
            super::json_path(&json["instanceLocation"]).filter(|dir| dir.is_dir())
        })
        .unwrap_or_else(|| root.join("instances"))
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let instances_dir = instances_dir(root);
    let categories = read_categories(&instances_dir).await;

    let mut instances = Vec::new();
    for dir in super::subfolders(&instances_dir).await {
        let Some(json) = super::read_json_file(&dir.join("instance.json")).await else {
            continue;
        };
        if let Some(instance) = read_instance(&dir, &json, &categories).await {
            instances.push(instance);
        }
    }
    Ok(Some(ExternalDetection::by_name(
        ExternalLauncher::FtbApp,
        root,
        instances,
    )))
}

async fn read_categories(instances_dir: &Path) -> HashMap<String, String> {
    let Some(Value::Array(list)) =
        super::read_json_file(&instances_dir.join("categories.json")).await
    else {
        return HashMap::new();
    };
    list.iter()
        .filter_map(|c| {
            Some((
                c["uuid"].as_str()?.to_string(),
                c["name"].as_str()?.to_string(),
            ))
        })
        .collect()
}

async fn read_instance(
    dir: &Path,
    json: &Value,
    categories: &HashMap<String, String>,
) -> Option<ExternalInstance> {
    // ATLauncher also writes `instance.json`; FTB's has these two
    json["uuid"].as_str()?;
    let mc_version = json["mcVersion"].as_str()?.to_string();
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = json["name"].as_str().unwrap_or(&folder).to_string();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::FtbApp,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    // A version id like the Minecraft Launcher's: `1.19.2-forge-43.2.14`,
    // `neoforge-21.1.72`, `fabric-loader-0.15.0-1.20.1`
    if let Some(id) = json["modLoader"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
    {
        let parsed = super::minecraft_launcher::parse_version_id(id, Some(&mc_version));
        instance.loader = parsed.loader;
        instance.loader_version = parsed.loader_version;
    }

    instance.icon = ["folder.jpg", "folder.png"]
        .iter()
        .map(|icon| dir.join(icon))
        .find(|icon| icon.is_file());
    instance.groups = json["categoryId"]
        .as_str()
        .and_then(|id| categories.get(id))
        .cloned()
        .into_iter()
        .collect();
    instance.played_secs = json["totalPlayTime"].as_u64().unwrap_or(0) / 1000;
    instance.hints.last_played = super::parse_time(&json["lastPlayed"]);
    if json["packType"].as_u64() == Some(CURSEFORGE_PACK) {
        instance.linked_pack =
            LinkedPack::from_ids(ProviderId::CurseForge, &json["id"], &json["versionId"]);
    }
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let mut settings = ExternalSettings {
        mem_max: super::json_memory(&json["memory"]),
        jvm_args: super::json_text(&json["jvmArgs"]),
        ..ExternalSettings::default()
    };
    if json["embeddedJre"].as_bool() == Some(false)
        && let Some(java) = json["jrePath"].as_str().filter(|p| !p.is_empty())
    {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
    Some(instance)
}
