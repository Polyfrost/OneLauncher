//! The NoRisk Client launcher keeps its profiles in `meta/app.db` (SQLite,
//! table `profiles`) under `norisk/NoRiskClientV3`, older installs in a
//! `profiles.json` beside it. Each profile runs from its own folder in
//! `data/profiles/<path>` (moved by `custom_game_directory` in
//! `launcher_config.json`)
//!
//! NoRisk's "standard" profiles are its client on a game version; the rest
//! are the player's own loader profiles and modpacks. Sign-ins live in
//! `accounts.json` in the root, outside every profile

use std::path::{Path, PathBuf};

use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, sqlite::SqliteRow};

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const DB_FILE: &str = "app.db";
const PROFILES_JSON: &[&str] = &["profiles.json", "profiles.json.migrated"];

pub fn default_root() -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("gg", "norisk", "NoRiskClientV3")?;
    let root = dirs.data_dir().to_path_buf();
    // `data_dir` ends in `data` on Windows (`...\NoRiskClientV3\data`)
    let root = if root.join("launcher_config.json").exists() || !root.ends_with("data") {
        root
    } else {
        root.parent().map(Path::to_path_buf).unwrap_or(root)
    };
    looks_like_root(&root).then_some(root)
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join("meta").join(DB_FILE).is_file()
        || PROFILES_JSON.iter().any(|file| root.join(file).is_file())
}

/// Where profile folders live: `<custom>/profiles` when the game folder was
/// moved, `data/profiles` otherwise
fn profiles_dir(root: &Path) -> PathBuf {
    std::fs::read_to_string(root.join("launcher_config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|json| {
            json["custom_game_directory"]
                .as_str()
                .filter(|dir| !dir.trim().is_empty())
                .map(|dir| super::tidy_path(dir).join("profiles"))
        })
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| root.join("data").join("profiles"))
}

/// A profile however it was stored
struct Profile {
    id: String,
    name: String,
    path: String,
    game_version: String,
    loader: String,
    loader_version: Option<String>,
    /// Unix seconds
    last_played: Option<i64>,
    playtime_secs: u64,
    settings: Value,
    modpack: Value,
    group: Option<String>,
    standard: bool,
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let profiles = if root.join("meta").join(DB_FILE).is_file() {
        read_db(&root.join("meta")).await?
    } else {
        read_json(root).await
    };

    let profiles_dir = profiles_dir(root);
    let mut instances = Vec::new();
    for profile in profiles {
        if let Some(instance) = to_instance(&profiles_dir, profile).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected NoRisk Client");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::NoRisk,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_db(meta: &Path) -> LauncherResult<Vec<Profile>> {
    // The launcher may be running; read a copy with its WAL
    let snapshot = polyio::tempdir().await?;
    for suffix in ["", "-wal", "-shm"] {
        let name = format!("{DB_FILE}{suffix}");
        let src = meta.join(&name);
        if src.is_file() {
            polyio::copy(&src, snapshot.dir_path().join(&name)).await?;
        }
    }
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(snapshot.dir_path().join(DB_FILE)))
        .await?;
    let rows = sqlx::query("SELECT * FROM profiles").fetch_all(&pool).await;
    pool.close().await;
    Ok(rows?.iter().filter_map(profile_from_row).collect())
}

fn text(row: &SqliteRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn number(row: &SqliteRow, column: &str) -> Option<i64> {
    row.try_get::<Option<i64>, _>(column).ok().flatten()
}

fn profile_from_row(row: &SqliteRow) -> Option<Profile> {
    let json = |column: &str| {
        text(row, column)
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or(Value::Null)
    };
    Some(Profile {
        id: text(row, "id")?,
        name: text(row, "name")?,
        path: text(row, "path")?,
        game_version: text(row, "game_version")?,
        loader: text(row, "loader").unwrap_or_else(|| "vanilla".to_string()),
        loader_version: text(row, "loader_version"),
        // Nanoseconds in the database
        last_played: number(row, "last_played")
            .map(|ns| ns / 1_000_000_000)
            .filter(|secs| *secs > 1_230_000_000),
        playtime_secs: number(row, "playtime_seconds")
            .and_then(|s| u64::try_from(s).ok())
            .unwrap_or(0),
        settings: json("settings"),
        modpack: json("modpack_info"),
        group: text(row, "group_name"),
        standard: number(row, "is_standard_version").unwrap_or(0) != 0,
    })
}

async fn read_json(root: &Path) -> Vec<Profile> {
    let mut file = None;
    for name in PROFILES_JSON {
        file = super::read_json_file(&root.join(name)).await;
        if file.is_some() {
            break;
        }
    }
    let Some(file) = file else {
        return Vec::new();
    };
    let list: Vec<&Value> = match &file["profiles"] {
        Value::Object(map) => map.values().collect(),
        Value::Array(list) => list.iter().collect(),
        _ => Vec::new(),
    };
    list.into_iter()
        .filter_map(|p| {
            let text = |key: &str| {
                p[key]
                    .as_str()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
            };
            Some(Profile {
                id: text("id")?,
                name: text("name")?,
                path: text("path")?,
                game_version: text("game_version")?,
                loader: text("loader").unwrap_or_else(|| "vanilla".to_string()),
                loader_version: text("loader_version"),
                last_played: super::parse_time(&p["last_played"]),
                playtime_secs: p["playtime_seconds"].as_u64().unwrap_or(0),
                settings: p["settings"].clone(),
                modpack: p["modpack_info"].clone(),
                group: text("group"),
                standard: p["is_standard_version"].as_bool() == Some(true),
            })
        })
        .collect()
}

async fn to_instance(profiles_dir: &Path, profile: Profile) -> Option<ExternalInstance> {
    let relative: PathBuf = profile
        .path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != "..")
        .collect();
    let game_dir = profiles_dir.join(relative);
    if !game_dir.is_dir() {
        tracing::debug!(
            path = profile.path,
            "norisk: profile was never launched, skipping"
        );
        return None;
    }

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::NoRisk,
        profile.id,
        profile.name,
        game_dir,
        profile.game_version.clone(),
    );
    match super::loader_named(&profile.loader) {
        Some(loader) => {
            instance.loader = loader;
            if loader != GameLoader::Vanilla {
                instance.loader_version = profile
                    .loader_version
                    .map(|v| super::strip_mc_prefix(&v, &profile.game_version));
            }
        }
        None => instance.unsupported_loader = Some(profile.loader.clone()),
    }
    instance.groups = profile.group.into_iter().collect();
    instance.played_secs = profile.playtime_secs;
    instance.hints.last_played = profile.last_played;
    instance.hints.client_profile = profile.standard;
    instance.linked_pack = linked_pack(&profile.modpack);

    let settings = &profile.settings;
    let mut external = ExternalSettings {
        mem_max: settings["memory"]["max"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: settings["custom_jvm_args"]
            .as_str()
            .map(str::trim)
            .filter(|args| !args.is_empty())
            .map(str::to_string),
        ..ExternalSettings::default()
    };
    if settings["use_custom_java_path"].as_bool() == Some(true)
        && let Some(java) = settings["java_path"].as_str().filter(|p| !p.is_empty())
    {
        external.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = external;
    Some(instance)
}

fn linked_pack(info: &Value) -> Option<LinkedPack> {
    let source = &info["source"];
    match source["source"].as_str()? {
        "modrinth" => Some(LinkedPack {
            provider: ProviderId::Modrinth,
            project_id: super::json_id(&source["project_id"])?,
            version_id: super::json_id(&source["version_id"])?,
        }),
        "curse_forge" | "curseforge" => Some(LinkedPack {
            provider: ProviderId::CurseForge,
            project_id: super::json_id(&source["project_id"])?,
            version_id: super::json_id(&source["file_id"])?,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_profiles_from_the_database() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        polyio::create_dir_all(root.join("meta")).await.unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(root.join("meta").join(DB_FILE))
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE profiles (id TEXT PRIMARY KEY, name TEXT, path TEXT, game_version TEXT, \
             loader TEXT, loader_version TEXT, created INTEGER, last_played INTEGER, settings TEXT, \
             modpack_info TEXT, group_name TEXT, use_shared_minecraft_folder INTEGER, \
             is_standard_version INTEGER, playtime_seconds INTEGER)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO profiles VALUES \
             ('std', 'NoRisk 1.21.4', 'nrc-1.21.4', '1.21.4', 'fabric', '0.16.10', 0, 1750000000000000000, \
              '{\"memory\":{\"min\":1024,\"max\":4096}}', NULL, NULL, 0, 1, 120), \
             ('fo', 'FO', 'fabulously-optimized', '1.21.1', 'fabric', '0.16.9', 0, NULL, \
              '{\"custom_jvm_args\":\"-XX:+UseZGC\"}', \
              '{\"source\":{\"source\":\"modrinth\",\"project_id\":\"1KVo5zza\",\"version_id\":\"v9\"}}', \
              'Packs', 0, 0, 0), \
             ('gone', 'Never run', 'missing', '1.20.1', 'forge', '47.2.0', 0, NULL, '{}', NULL, NULL, 0, 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        for path in ["nrc-1.21.4", "fabulously-optimized/mods"] {
            polyio::create_dir_all(root.join("data/profiles").join(path))
                .await
                .unwrap();
        }

        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let standard = &detection.instances[0];
        assert_eq!(standard.id, "std");
        assert!(standard.hints.client_profile);
        assert_eq!(standard.hints.last_played, Some(1_750_000_000));
        assert_eq!(standard.settings.mem_max, Some(4096));
        assert_eq!(standard.game_dir, root.join("data/profiles/nrc-1.21.4"));

        let fo = &detection.instances[1];
        assert_eq!(fo.loader, GameLoader::Fabric);
        assert_eq!(fo.groups, ["Packs"]);
        assert_eq!(fo.settings.jvm_args.as_deref(), Some("-XX:+UseZGC"));
        assert_eq!(
            fo.linked_pack.as_ref().map(|p| p.version_id.as_str()),
            Some("v9")
        );
    }
}
