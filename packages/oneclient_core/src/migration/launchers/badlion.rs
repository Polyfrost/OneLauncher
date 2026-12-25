//! Badlion Client keeps its launcher data in `Badlion Client/` (its
//! settings in `config.json`, sign-ins, its Java runtimes and one
//! `Data/<version>.jar` per game version it downloaded) and runs every
//! version in the shared `.minecraft`, where its own settings sit in
//! `BLClient-*` folders
//!
//! Badlion loads no mods of the player's own, so each version it ran is a
//! client profile holding the player's worlds, servers, options and packs.
//! `config.json` names the game folder (`client_mc_path`) and when each
//! version was last played (`recently_used_versions`); launchers that left
//! no `config.json` behind are read from their logs instead. The sign-in
//! keys in `config.json` (`jwt`, `ms_jwt`) are never read

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_compression::tokio::bufread::GzipDecoder;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::LauncherResult;
use oneclient_common::domain::ContentType;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, java};

const CONFIG: &str = "config.json";
const DATA_DIR: &str = "Data";
const LAUNCHER_LOGS: &str = "logs/launcher";
const GAME_LOG: &str = "logs/blclient/minecraft/latest.log";
const MC_DIR_MARKER: &str = "[SetMinecraftDir] MC Path: ";
const VERSION_MARKER: &str = "MC Version: ";

pub fn default_root() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "linux")]
    let root = dirs.config_dir().join("Badlion Client");
    #[cfg(not(target_os = "linux"))]
    let root = dirs.data_dir().join("Badlion Client");
    looks_like_root(&root).then_some(root)
}

pub fn looks_like_root(root: &Path) -> bool {
    (root.join(DATA_DIR).is_dir()
        && (root.join(CONFIG).is_file()
            || root.join("versions.dat").is_file()
            || root.join("logs").is_dir()))
        || (root.join(CONFIG).is_file()
            && root.join(LAUNCHER_LOGS).is_dir()
            && root
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Badlion Client")))
}

#[derive(Default, Clone, Copy)]
struct Played {
    last: Option<i64>,
    total: u64,
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let config = super::read_json_file(&root.join(CONFIG))
        .await
        .unwrap_or(Value::Null);

    let configured_dir =
        super::json_path(&config["client_mc_path"]).filter(|dir| super::there_or_unplugged(dir));
    let game_dir = match configured_dir {
        Some(dir) => dir,
        None => match logged_game_dir(root).await {
            Some(dir) => dir,
            None => match super::super::vanilla::old_root() {
                Some(dir) => dir,
                None => return Ok(None),
            },
        },
    };

    let mut versions: BTreeMap<String, Played> = BTreeMap::new();
    if let Some(recent) = config["recently_used_versions"].as_object() {
        for (version, stats) in recent {
            if super::version_json::looks_like_game_version(version) {
                versions.insert(
                    version.clone(),
                    Played {
                        last: super::parse_time(&stats["lastTimeLaunched"]),
                        total: stats["totalTimePlayed"].as_u64().unwrap_or(0),
                    },
                );
            }
        }
    }
    if root.join(DATA_DIR).is_dir() {
        let mut entries = polyio::read_dir(root.join(DATA_DIR)).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(version) = name.strip_suffix(".jar")
                && super::version_json::looks_like_game_version(version)
                && !versions.contains_key(version)
            {
                let last = super::modified_secs(&entry.path()).await;
                versions.insert(version.to_string(), Played { last, total: 0 });
            }
        }
    }
    let game_log = game_dir.join(GAME_LOG);
    if let Some(version) = logged_version(&game_log).await {
        let logged = super::modified_secs(&game_log).await;
        let played = versions.entry(version).or_default();
        played.last = played.last.max(logged);
    }

    let settings = settings(&config).await;
    let mut instances = Vec::new();
    for (version, played) in versions {
        let mut instance = ExternalInstance::blank(
            ExternalLauncher::Badlion,
            version.clone(),
            format!("Badlion {version}"),
            game_dir.clone(),
            version,
        );
        instance.played_secs = played.total;
        instance.settings = settings.clone();
        // `.minecraft/mods` belongs to the other launchers sharing the
        // folder; Badlion has none of its own to read
        instance.layout.content_dirs = vec![(ContentType::Mod, root.join(DATA_DIR).join("mods"))];
        instance.hints.client_profile = true;
        instance.hints.last_played = played.last;
        instances.push(instance);
    }

    Ok(Some(ExternalDetection::by_last_played(
        ExternalLauncher::Badlion,
        root,
        instances,
    )))
}

async fn settings(config: &Value) -> ExternalSettings {
    let number = |key: &str| config[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let resolution = match (
        number("client_resolution_width"),
        number("client_resolution_height"),
    ) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    };
    let mut settings = ExternalSettings {
        mem_max: number("client_memory").filter(|mb| *mb >= 512),
        resolution,
        ..ExternalSettings::default()
    };
    settings.java_major = java::major_named(&config["client_java_path"]).await;
    settings
}

async fn logged_game_dir(root: &Path) -> Option<PathBuf> {
    let mut logs = Vec::new();
    let mut entries = polyio::read_dir(root.join(LAUNCHER_LOGS)).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".log.gz") || name.ends_with(".log") {
            logs.push(entry.path());
        }
    }
    // Named by date, so the newest sorts last
    logs.sort();
    for log in logs.iter().rev() {
        let Some(text) = read_log(log).await else {
            continue;
        };
        let found = text
            .lines()
            .rev()
            .find_map(|line| line.split_once(MC_DIR_MARKER).map(|(_, dir)| dir.trim()))
            .map(super::tidy_path)
            .filter(|dir| super::there_or_unplugged(dir));
        if found.is_some() {
            return found;
        }
    }
    None
}

async fn read_log(path: &Path) -> Option<String> {
    let bytes = polyio::read(path).await.ok()?;
    if path.extension().is_some_and(|ext| ext == "gz") {
        let mut text = String::new();
        GzipDecoder::new(bytes.as_slice())
            .read_to_string(&mut text)
            .await
            .ok()?;
        Some(text)
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

async fn logged_version(log: &Path) -> Option<String> {
    let text = polyio::read_to_string(log).await.ok()?;
    text.lines()
        .find_map(|line| line.split_once(VERSION_MARKER).map(|(_, v)| v.trim()))
        .filter(|v| super::version_json::looks_like_game_version(v))
        .map(str::to_string)
}
