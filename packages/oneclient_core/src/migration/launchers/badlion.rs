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

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, GameLayout,
    ImportHints, java,
};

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

/// When a version was last played and for how long, in seconds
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

    let configured_dir = config["client_mc_path"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty())
        .map(super::tidy_path)
        .filter(|dir| dir.is_dir());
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
        instance.layout = GameLayout {
            // `.minecraft/mods` belongs to the other launchers sharing the
            // folder; Badlion has none of its own to read
            content_dirs: vec![(ContentType::Mod, root.join(DATA_DIR).join("mods"))],
            shared_dir: None,
            exclude: super::shared_game_exclude(),
            fallback_files: Vec::new(),
            settings_dir: None,
        };
        instance.hints = ImportHints {
            client_profile: true,
            last_played: played.last,
            ..ImportHints::default()
        };
        instances.push(instance);
    }

    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Badlion Client");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Badlion,
        root: root.to_path_buf(),
        instances,
        problem: None,
        settings: None,
    }))
}

/// One set of launch settings shared by every version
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
    if let Some(java) = config["client_java_path"]
        .as_str()
        .filter(|p| !p.is_empty())
    {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    settings
}

/// The game folder the newest launcher log says it set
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
            .filter(|dir| dir.is_dir());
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

/// The version the game log was written by
async fn logged_version(log: &Path) -> Option<String> {
    let text = polyio::read_to_string(log).await.ok()?;
    text.lines()
        .find_map(|line| line.split_once(VERSION_MARKER).map(|(_, v)| v.trim()))
        .filter(|v| super::version_json::looks_like_game_version(v))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_compression::tokio::write::GzipEncoder;
    use oneclient_common::domain::GameLoader;
    use tokio::io::AsyncWriteExt;

    async fn write(path: PathBuf, body: &[u8]) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(path, body.to_vec()).await.unwrap();
    }

    #[tokio::test]
    async fn versions_come_from_the_cached_jars_and_the_game_log() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join("Badlion Client");
        let mc = dir.dir_path().join("games/.minecraft");
        polyio::create_dir_all(&mc).await.unwrap();

        write(root.join("versions.dat"), b"\x06encrypted").await;
        write(root.join("accounts.dat"), b"secret").await;
        write(root.join("Data/1.21.jar"), b"jar").await;
        write(root.join("Data/jre1.8.0_51/release"), b"x").await;
        let log = format!(
            "[1] [OK] [SetMinecraftDir] Called\n[1] [OK] [SetMinecraftDir] MC Path: {}\n",
            mc.display()
        );
        let mut gz = GzipEncoder::new(Vec::new());
        gz.write_all(log.as_bytes()).await.unwrap();
        gz.shutdown().await.unwrap();
        write(
            root.join("logs/launcher/launcher-2025-07-24-11h-11m-23s.log.gz"),
            &gz.into_inner(),
        )
        .await;
        write(
            mc.join(GAME_LOG),
            b"[11:13:27] [Render thread/INFO]: MC Version: 1.8.9\n",
        )
        .await;

        let detection = detect_at(&root).await.unwrap().unwrap();
        let mut versions: Vec<&str> = detection
            .instances
            .iter()
            .map(|i| i.mc_version.as_str())
            .collect();
        versions.sort_unstable();
        assert_eq!(versions, ["1.21", "1.8.9"]);
        let instance = &detection.instances[0];
        assert_eq!(instance.game_dir, mc);
        assert!(instance.hints.client_profile);
        assert!(!instance.content_dir(ContentType::Mod).exists());
        assert_eq!(instance.loader, GameLoader::Vanilla);
    }

    #[tokio::test]
    async fn the_launcher_config_names_the_folder_and_play_times() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join("Badlion Client");
        let mc = dir.dir_path().join("custom");
        polyio::create_dir_all(&mc).await.unwrap();
        polyio::create_dir_all(root.join(LAUNCHER_LOGS))
            .await
            .unwrap();
        write(
            root.join(CONFIG),
            serde_json::json!({
                "client_mc_path": mc.to_string_lossy(),
                "mcVersion": "1.8.9",
                "client_memory": 3072,
                "client_resolution_width": 1280,
                "client_resolution_height": 720,
                "jwt": "secret",
                "recently_used_versions": {
                    "1.8.9": {"lastTimeLaunched": 1_740_000_000_000_i64, "totalTimePlayed": 7200},
                    "1.20.4": {"lastTimeLaunched": 1_700_000_000_000_i64, "totalTimePlayed": 60}
                }
            })
            .to_string()
            .as_bytes(),
        )
        .await;

        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);
        let newest = &detection.instances[0];
        assert_eq!(newest.mc_version, "1.8.9");
        assert_eq!(newest.game_dir, mc);
        assert_eq!(newest.played_secs, 7200);
        assert_eq!(newest.hints.last_played, Some(1_740_000_000));
        assert_eq!(newest.settings.mem_max, Some(3072));
        assert_eq!(newest.settings.resolution, Some((1280, 720)));
    }
}
