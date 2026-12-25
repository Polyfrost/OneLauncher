//! The LabyMod launcher keeps its instances in `LabyMod/instances.json`
//! (`%APPDATA%` on Windows, Application Support on macOS, the XDG data
//! folder on Linux)
//!
//! Each instance lists its pieces like Prism does (`components`, with
//! `net.minecraft` and the loader). LabyMod instances run the client's own
//! features and keep the player's extra mods per loader and version in
//! `<game>/labymod-neo/<loader>/<version>/mods`; other instances use their
//! own `gameDirectory` when they have a separate one, or the shared game
//! folder with mods in `labymod-neo/instances/<uid>/mods`
//!
//! Sign-ins sit in `accounts.json` and `launcher-tokens.json` next to
//! `instances.json`, and in the game folder's `labymod-neo/`, which is
//! never copied

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const INSTANCES: &str = "instances.json";
const CONFIG: &str = "launcher-config.json";
const LABYMOD_DIR: &str = "labymod-neo";

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        roots.push(dirs.data_dir().join("LabyMod"));
        #[cfg(target_os = "linux")]
        {
            roots.push(dirs.config_dir().join("LabyMod"));
            roots.push(
                dirs.home_dir()
                    .join(".var/app/net.labymod.LabyMod/data/LabyMod"),
            );
        }
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join(INSTANCES).is_file()
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(file) = super::read_json_file(&root.join(INSTANCES)).await else {
        return Ok(None);
    };
    // SKLauncher 4 also uses instances.json. Only claim LabyMod's component lists.
    let Some(entries) = file["instances"].as_array() else {
        return Ok(None);
    };
    if !entries
        .iter()
        .any(|entry| entry["uid"].is_string() && entry["components"].is_array())
    {
        return Ok(None);
    }
    let config = super::read_json_file(&root.join(CONFIG))
        .await
        .unwrap_or(Value::Null);
    let shared_game_dir = super::json_path(&config["gameDirectory"])
        .or_else(super::super::vanilla::old_root)
        .unwrap_or_else(|| root.to_path_buf());

    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for group in file["groups"].as_array().into_iter().flatten() {
        let Some(name) = group["name"].as_str() else {
            continue;
        };
        for uid in group["instanceUids"].as_array().into_iter().flatten() {
            if let Some(uid) = uid.as_str() {
                groups
                    .entry(uid.to_string())
                    .or_default()
                    .push(name.to_string());
            }
        }
    }

    let source = Source {
        root,
        shared_game_dir: &shared_game_dir,
        groups: &groups,
    };
    let mut instances = Vec::new();
    for entry in entries {
        if let Some(instance) = read_instance(entry, &source).await {
            instances.push(instance);
        }
    }
    Ok(Some(ExternalDetection::by_last_played(
        ExternalLauncher::LabyMod,
        root,
        instances,
    )))
}

struct Source<'a> {
    root: &'a Path,
    shared_game_dir: &'a Path,
    groups: &'a HashMap<String, Vec<String>>,
}

fn component<'a>(entry: &'a Value, uid: &str) -> Option<&'a Value> {
    entry["components"]
        .as_array()?
        .iter()
        .find(|c| c["uid"].as_str() == Some(uid))
}

/// `latest-release` resolved through the manifest the game folder keeps
async fn resolve_latest(version: &str, game_dir: &Path) -> Option<String> {
    let key = match version {
        "latest-release" => "release",
        "latest-snapshot" => "snapshot",
        other => return Some(other.to_string()),
    };
    let manifest =
        super::read_json_file(&game_dir.join("versions").join("version_manifest_v2.json")).await?;
    manifest["latest"][key].as_str().map(str::to_string)
}

async fn read_instance(entry: &Value, source: &Source<'_>) -> Option<ExternalInstance> {
    // Bedrock, Dungeons and Legends share the launcher
    if !entry["externalGame"].is_null() {
        return None;
    }
    let uid = entry["uid"].as_str()?;
    let name = entry["name"].as_str().unwrap_or(uid);
    let kind = entry["type"].as_str().unwrap_or("vanilla");
    let labymod = kind == "labymod";

    let own_dir = super::json_path(&entry["gameDirectory"]);
    let separate = entry["separateGameDirectory"].as_bool() == Some(true);
    let game_dir = match own_dir.clone() {
        Some(dir) => dir,
        None if separate => source.root.join("instances").join(uid).join("game"),
        None => source.shared_game_dir.to_path_buf(),
    };

    let raw_version = component(entry, "net.minecraft")?["version"].as_str()?;
    // Separate instances can share the launcher's version manifest.
    let mc_version = match resolve_latest(raw_version, &game_dir).await {
        Some(version) => version,
        None if game_dir != source.shared_game_dir => {
            resolve_latest(raw_version, source.shared_game_dir).await?
        }
        None => return None,
    };

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::LabyMod,
        uid,
        name,
        game_dir.clone(),
        mc_version.clone(),
    );

    let declared = [
        ("net.fabricmc.fabric-loader", GameLoader::Fabric),
        ("org.quiltmc.quilt-loader", GameLoader::Quilt),
        ("net.neoforged", GameLoader::NeoForge),
        ("net.minecraftforge", GameLoader::Forge),
    ]
    .into_iter()
    .find_map(|(uid, loader)| {
        component(entry, uid).map(|c| {
            let version = c["version"]
                .as_str()
                .filter(|v| !v.is_empty() && *v != "latest" && *v != "recommended")
                .map(|v| super::strip_mc_prefix(v, &mc_version));
            (loader, version)
        })
    });
    if component(entry, "com.mumfrey.liteloader").is_some() {
        instance.unsupported_loader = Some("LiteLoader".to_string());
    }

    let labymod_dir =
        super::json_path(&entry["loaderRoot"]).unwrap_or_else(|| game_dir.join(LABYMOD_DIR));
    let mods_dir = if labymod {
        let loader = entry["labyModLoader"].as_str().unwrap_or("fabric");
        labymod_dir.join(loader).join(&mc_version).join("mods")
    } else if own_dir.is_some() || separate {
        game_dir.join("mods")
    } else {
        game_dir
            .join(LABYMOD_DIR)
            .join("instances")
            .join(uid)
            .join("mods")
    };

    if labymod {
        // LabyMod's own features ride on its loader; the profile only needs
        // one when the player added mods of their own
        let loader = match entry["labyModLoader"].as_str() {
            Some("forge") => GameLoader::Forge,
            _ => GameLoader::Fabric,
        };
        if super::has_jars(&mods_dir).await {
            instance.loader = loader;
            instance.loader_version = declared.and_then(|(_, v)| v);
        }
        instance.hints.client_profile = true;
    } else if let Some((loader, version)) = declared {
        instance.loader = loader;
        instance.loader_version = version;
    } else {
        instance.hints.client_profile = true;
    }

    instance.layout.content_dirs = vec![(ContentType::Mod, mods_dir)];
    instance.groups = source.groups.get(uid).cloned().unwrap_or_default();
    instance.played_secs = entry["totalPlayTime"].as_u64().unwrap_or(0) / 1000;
    instance.hints.last_played = super::parse_time(&entry["lastPlayedAt"]);
    instance.icon = entry["customIcon"]
        .as_str()
        .filter(|icon| *icon == "custom" || icon.starts_with("custom:"))
        .map(|_| {
            source
                .root
                .join("launchercache")
                .join("instance-icons")
                .join(format!("{uid}.png"))
        })
        .filter(|icon| icon.is_file());
    instance.linked_pack = linked_pack(&entry["installedModpack"]);
    instance.settings = settings(entry).await;
    Some(instance)
}

fn linked_pack(pack: &Value) -> Option<LinkedPack> {
    let provider = match pack["provider"].as_str()? {
        "modrinth" => ProviderId::Modrinth,
        "curseforge" => ProviderId::CurseForge,
        _ => return None,
    };
    LinkedPack::from_ids(provider, &pack["projectId"], &pack["versionId"])
}

async fn settings(entry: &Value) -> ExternalSettings {
    let mut settings = ExternalSettings {
        mem_max: super::json_memory(&entry["ram"]),
        jvm_args: super::json_text(&entry["jvmArguments"]),
        ..ExternalSettings::default()
    };
    settings.java_major = java::major_named(&entry["customJavaPath"]).await;
    settings
}
