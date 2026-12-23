//! Lunar Client keeps its launcher profiles in `db/profiles.db` (SQLite)
//! under `~/.lunarclient`, one folder per profile in `profiles/`
//!
//! A profile folder holds what Lunar keeps apart per profile: options,
//! servers, resource packs (`resourcepacks/`), shaders (`shaders/`) and,
//! for Lunar's own version profiles, the player's Fabric mods in
//! `mods/fabric-<version>/`. Worlds and screenshots of the built-in
//! profiles stay in the game directory Lunar points every one of them at,
//! `.minecraft` unless changed

use std::path::{Path, PathBuf};

use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, sqlite::SqliteRow};

use crate::LauncherResult;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, GameLayout,
    ImportHints, LinkedPack, has_jars,
};

const DB_FILE: &str = "profiles.db";
const PROFILES_DIR: &str = "profiles";

/// Lunar's own files inside a profile folder, never part of the game
const PROFILE_EXCLUDE: &[&str] = &[
    "logs",
    "game-versions",
    "notes",
    "shaders",
    "overrides",
    "optionsLC.txt",
    "featured_image.*",
    "icon.*",
    "*.mrpack",
];

/// Profile types that run on Lunar's own features rather than a mod list
const CLIENT_TYPES: &[&str] = &["lunar", "vanilla", "badlion"];

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = super::env_dir("LUNAR_CLIENT_DIR") {
        roots.push(dir);
    }
    if let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()) {
        roots.push(home.join(".lunarclient"));
        #[cfg(target_os = "linux")]
        roots.push(home.join(".var/app/com.lunarclient.LunarClient/.lunarclient"));
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join("db").join(DB_FILE).is_file()
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    // Lunar keeps the database in WAL mode and is often running; read a copy
    let snapshot = polyio::tempdir().await?;
    for suffix in ["", "-wal", "-shm"] {
        let name = format!("{DB_FILE}{suffix}");
        let src = root.join("db").join(&name);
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
    let rows = rows?;

    let default_game_dir = default_game_dir(root).await;
    let mut instances = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(instance) = read_profile(root, row, default_game_dir.as_deref()).await {
            instances.extend(version_profiles(row, instance).await);
        }
    }

    instances.sort_by_key(|i| std::cmp::Reverse(i.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Lunar Client");

    // The in-game settings profiles are Lunar's own, shared by every
    // launcher profile
    let settings_dir = root.join("settings").join("game");
    let settings = {
        let dir = settings_dir.clone();
        tokio::task::spawn_blocking(move || {
            super::client_settings::read(ExternalLauncher::Lunar, &dir)
        })
        .await
        .unwrap_or_default()
    };
    if !settings.is_empty() {
        for instance in &mut instances {
            if instance.hints.client_profile {
                instance.layout.settings_dir = Some(settings_dir.clone());
            }
        }
    }

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Lunar,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

// Lunar stores one database row for the whole 26 series. Only use a
// sibling version when the disk has its own mods or downloaded pack.
async fn version_profiles(row: &SqliteRow, current: ExternalInstance) -> Vec<ExternalInstance> {
    if text(row, "type").as_deref() != Some("lunar")
        || !current.mc_version.starts_with("26.")
        || current.linked_pack.is_some()
    {
        return vec![current];
    }
    let root = mods_root(row, &current.game_dir);
    let mut versions = std::collections::BTreeSet::new();
    if let Ok(mut dirs) = polyio::read_dir(&root).await {
        while let Ok(Some(dir)) = dirs.next_entry().await {
            let name = dir.file_name();
            let Some(version) = name.to_str().and_then(|s| s.strip_prefix("fabric-26.")) else {
                continue;
            };
            let version = format!("26.{version}");
            if version != current.mc_version
                && super::version_json::looks_like_game_version(&version)
                && dir.path().is_dir()
                && (has_jars(&dir.path()).await
                    || current
                        .game_dir
                        .join(format!("lunar-modpack-fabric-{version}.mrpack"))
                        .is_file())
            {
                versions.insert(version);
            }
        }
    }
    let mut profiles = vec![current];
    for version in versions {
        let mut profile = profiles[0].clone();
        profile.id = format!("{}@{version}", profile.id);
        profile.name = format!("Lunar {version}");
        profile.loader_version = None;
        profile.hints.last_played = None;
        let mods = root.join(format!("fabric-{version}"));
        profile.loader = if has_jars(&mods).await {
            GameLoader::Fabric
        } else {
            GameLoader::Vanilla
        };
        for (kind, path) in &mut profile.layout.content_dirs {
            if *kind == ContentType::Mod {
                path.clone_from(&mods);
            }
        }
        profile.mc_version = version;
        profiles.push(profile);
    }
    profiles
}

fn mods_root(row: &SqliteRow, profile_dir: &Path) -> PathBuf {
    text(row, "mods_directory")
        .map(PathBuf::from)
        // One whose drive is missing is kept, so the import can say so
        .filter(|dir| super::there_or_unplugged(dir))
        .unwrap_or_else(|| profile_dir.join("mods"))
}

async fn shader_source(profile: &Path, shared: Option<&Path>) -> PathBuf {
    let lunar = profile.join("shaders");
    for dir in [
        Some(lunar.clone()),
        Some(profile.join("shaderpacks")),
        shared.map(|d| d.join("shaderpacks")),
    ]
    .into_iter()
    .flatten()
    {
        // Kept, so the import can say its drive is missing
        if super::broken_link(&dir) {
            return dir;
        }
        let Ok(mut entries) = polyio::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".zip") || name.ends_with(".zip.disabled") || entry.path().is_dir() {
                return dir;
            }
        }
    }
    lunar
}

/// The folder the built-in profiles run in: the launcher's game directory
/// setting, or the usual `.minecraft`
async fn default_game_dir(root: &Path) -> Option<PathBuf> {
    let configured = async {
        let text = polyio::read_to_string(root.join("settings").join("launcher.json"))
            .await
            .ok()?;
        let json: Value = serde_json::from_str(&text).ok()?;
        json["settings"]["gameDirectory"]
            .as_str()
            .filter(|dir| !dir.trim().is_empty())
            .map(PathBuf::from)
    }
    .await;
    // One that isn't there now is still not the default folder
    configured.or_else(super::super::vanilla::old_root)
}

fn text(row: &SqliteRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn json(row: &SqliteRow, column: &str) -> Value {
    text(row, column)
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or(Value::Null)
}

async fn read_profile(
    root: &Path,
    row: &SqliteRow,
    default_game_dir: Option<&Path>,
) -> Option<ExternalInstance> {
    let id = text(row, "id")?;
    let name = text(row, "name")?;
    let path = text(row, "path")?;
    let kind = text(row, "type").unwrap_or_else(|| "lunar".to_string());
    let game_version = text(row, "game_version")?;

    let profile_dir = root.join(PROFILES_DIR).join(&path);
    let linked = linked_pack(row);
    // A modpack added in Lunar but never downloaded has no folder yet; it
    // still comes along, fetched from where Lunar would have fetched it
    if !profile_dir.is_dir() && linked.is_none() {
        tracing::debug!(path, "lunar: profile was never launched, skipping");
        return None;
    }

    let loaders: Vec<String> = json(row, "loaders")
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|l| l.as_str().map(str::to_ascii_lowercase))
                .collect()
        })
        .unwrap_or_default();
    let client = CLIENT_TYPES.contains(&kind.as_str());

    // Lunar's version profiles record `profiles/<path>/mods` but keep one
    // folder per game version inside it, `fabric-1.21.11` and so on
    let mods_root = mods_root(row, &profile_dir);
    let version_mods = mods_root.join(format!("fabric-{game_version}"));
    // Never import other versions' subfolders when this version has no mods.
    let mods_dir = if client
        && (version_mods.is_dir()
            || (kind == "lunar" && game_version.starts_with("26.") && !has_jars(&mods_root).await))
    {
        version_mods
    } else {
        mods_root
    };

    let modded_loader = [
        ("fabric", GameLoader::Fabric),
        ("neoforge", GameLoader::NeoForge),
        ("forge", GameLoader::Forge),
        ("quilt", GameLoader::Quilt),
    ]
    .into_iter()
    .find(|(id, _)| loaders.iter().any(|l| l == id))
    .map(|(_, loader)| loader);
    // Lunar offers Fabric on every modern version; the profile only runs it
    // when the player put mods of their own in
    let loader = match modded_loader {
        Some(loader) if !client || has_jars(&mods_dir).await => loader,
        _ => GameLoader::Vanilla,
    };

    let shared_dir = text(row, "game_directory")
        .map(PathBuf::from)
        .or_else(|| {
            client
                .then(|| default_game_dir.map(Path::to_path_buf))
                .flatten()
        })
        .filter(|dir| *dir != profile_dir);

    let last_played = newest_log(&profile_dir.join("logs")).await;
    // A pack can be played without a mod left in it; what was played is there.
    // An options.txt says nothing, as Lunar copies that into other profiles
    let not_installed = linked.is_some()
        && last_played.is_none()
        && !profile_dir.join("saves").is_dir()
        && !has_jars(&mods_dir).await;
    let shaders_dir = shader_source(&profile_dir, shared_dir.as_deref()).await;
    let mut content_dirs = vec![(ContentType::Mod, mods_dir)];
    if shaders_dir.is_dir() || super::broken_link(&shaders_dir) {
        content_dirs.push((ContentType::Shader, shaders_dir));
    }

    let display_name = profile_name(&kind, &name, &game_version);

    Some(ExternalInstance {
        launcher: ExternalLauncher::Lunar,
        id,
        name: display_name,
        mc_version: game_version,
        loader,
        loader_version: (loader != GameLoader::Vanilla)
            .then(|| text(row, "loader_version"))
            .flatten(),
        icon: picture(row, "icon_path", &profile_dir, "icon"),
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings: settings(row),
        linked_pack: linked,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        layout: GameLayout {
            content_dirs,
            shared_dir,
            exclude: PROFILE_EXCLUDE.iter().map(|s| (*s).to_string()).collect(),
            fallback_files: Vec::new(),
            settings_dir: None,
        },
        hints: ImportHints {
            client_profile: client,
            last_played,
            banner: picture(row, "featured_image_path", &profile_dir, "featured_image"),
            not_installed,
            badge: match kind.as_str() {
                "badlion" => Some(ExternalLauncher::Badlion),
                "vanilla" => Some(ExternalLauncher::MinecraftLauncher),
                _ => None,
            },
            ..ImportHints::default()
        },
        game_dir: profile_dir,
    })
}

/// What players call Lunar's own profiles: what Lunar's version cards say,
/// "Lunar 26.2", "Lunar 1.21". Lunar names them "Minecraft 26", which says
/// nothing about which client runs them; the exact version is shown beside
fn profile_name(kind: &str, name: &str, game_version: &str) -> String {
    if kind == "lunar" && name.eq_ignore_ascii_case("Lunar 26") && game_version.starts_with("26.") {
        return format!("Lunar {game_version}");
    }
    let built_in = name
        .get(..9)
        .is_some_and(|start| start.eq_ignore_ascii_case("minecraft"));
    let client = match kind {
        "lunar" => "Lunar",
        "vanilla" => "Vanilla",
        "badlion" => "Badlion",
        _ => return name.to_string(),
    };
    if built_in {
        let series = name[9..].trim();
        let series = if series.is_empty() || (series == "26" && game_version.starts_with("26.")) {
            game_version
        } else {
            series
        };
        format!("{client} {series}")
    } else if name
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case(client))
    {
        name.to_string()
    } else {
        format!("{name} ({client})")
    }
}

/// A picture Lunar keeps in the profile folder: the one the database names,
/// else `<stem>.png`/`.webp`/`.jpg` there
fn picture(row: &SqliteRow, column: &str, profile_dir: &Path, stem: &str) -> Option<PathBuf> {
    text(row, column)
        .map(|file| profile_dir.join(file))
        .into_iter()
        .chain(
            ["png", "webp", "jpg", "jpeg"]
                .iter()
                .map(|ext| profile_dir.join(format!("{stem}.{ext}"))),
        )
        .find(|path| path.is_file())
}

/// Lunar records no play times; the newest game log is the next best thing
async fn newest_log(logs: &Path) -> Option<i64> {
    let mut entries = polyio::read_dir(logs).await.ok()?;
    let mut newest = None;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Some(secs) = super::modified_secs(&entry.path()).await {
            newest = newest.max(Some(secs));
        }
    }
    newest
}

fn linked_pack(row: &SqliteRow) -> Option<LinkedPack> {
    for (column, provider) in [
        ("modrinth", ProviderId::Modrinth),
        ("curseforge", ProviderId::CurseForge),
    ] {
        let pack = json(row, column);
        let project = pack["projectId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| pack["projectId"].as_u64().map(|id| id.to_string()));
        let version = pack["selectedVersion"]["versionId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| {
                pack["selectedVersion"]["versionId"]
                    .as_u64()
                    .map(|id| id.to_string())
            });
        if let (Some(project_id), Some(version_id)) = (project, version) {
            return Some(LinkedPack {
                provider,
                project_id,
                version_id,
            });
        }
    }
    None
}

fn settings(row: &SqliteRow) -> ExternalSettings {
    let mem_max = row
        .try_get::<Option<i64>, _>("allocated_memory")
        .ok()
        .flatten()
        .and_then(|mb| u32::try_from(mb).ok())
        .filter(|mb| *mb >= 512);

    let resolution = json(row, "game_resolution");
    let size = match (
        resolution["width"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok()),
        resolution["height"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok()),
    ) {
        (Some(width), Some(height)) if width > 0 && height > 0 => Some((width, height)),
        _ => None,
    };

    ExternalSettings {
        mem_max,
        jvm_args: text(row, "jvm_arguments"),
        env: environment(row),
        resolution: size,
        fullscreen: resolution["fullscreen"].as_bool().filter(|f| *f),
        hook_pre: text(row, "pre_launch_command"),
        hook_wrapper: text(row, "wrapper_command"),
        hook_post: text(row, "post_exit_command"),
        java_major: None,
    }
}

/// Stored either as a JSON object or as `KEY=value` lines
fn environment(row: &SqliteRow) -> Vec<(String, String)> {
    let Some(raw) = text(row, "environment_variables") else {
        return Vec::new();
    };
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) {
        return map
            .into_iter()
            .filter_map(|(key, value)| Some((key, value.as_str()?.to_string())))
            .collect();
    }
    raw.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        .filter(|(key, _)| !key.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture(root: &Path) {
        polyio::create_dir_all(root.join("db")).await.unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(root.join("db").join(DB_FILE))
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE profiles (id TEXT PRIMARY KEY, name TEXT, path TEXT, type TEXT, \
             major_game_version TEXT, game_version TEXT, loaders TEXT, modrinth TEXT, \
             curseforge TEXT, allocated_memory INTEGER, game_resolution TEXT, \
             loader_version TEXT, game_directory TEXT, mods_directory TEXT, \
             jvm_arguments TEXT, pre_launch_command TEXT, wrapper_command TEXT, \
             post_exit_command TEXT, environment_variables TEXT, icon_path TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO profiles (id, name, path, type, major_game_version, game_version, loaders) VALUES \
             ('a', 'Minecraft 1.8', '1.8', 'lunar', '1.8', '1.8.9', '[\"ichor\"]'), \
             ('b', 'Minecraft 1.21', '1.21', 'lunar', '1.21', '1.21.11', '[\"ichor\",\"fabric\"]'), \
             ('c', 'Hoplite', 'hoplite', 'modrinth', '1.21', '1.21.11', '[\"ichor\",\"fabric\"]'), \
             ('d', 'Never opened', 'unused', 'lunar', '1.20', '1.20.1', '[\"ichor\"]'),              ('e', 'Wynncraft for Lunar Client', 'wynncraft', 'modrinth', '1.21', '1.21', '[\"ichor\",\"fabric\"]'),              ('f', 'Minecraft 1.8', 'badlion-1.8', 'badlion', '1.8', '1.8.9', '[]')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE profiles SET modrinth = '{\"projectId\":\"oVn5uNcU\",\"selectedVersion\":{\"versionId\":\"Ensf9uf2\"}}', \
             allocated_memory = 4096, icon_path = 'icon.webp' WHERE id = 'c'",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE profiles SET modrinth = '{\"projectId\":\"cqIwxyhH\",\"selectedVersion\":{\"versionId\":\"lnmAtmIh\"}}'              WHERE id = 'e'",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        for dir in [
            "1.8",
            "1.21/mods/fabric-1.21.11",
            "1.21/shaders",
            "hoplite/mods",
            "badlion-1.8",
        ] {
            polyio::create_dir_all(root.join(PROFILES_DIR).join(dir))
                .await
                .unwrap();
        }
        polyio::write(
            root.join("profiles/1.21/mods/fabric-1.21.11/sodium.jar"),
            b"x".to_vec(),
        )
        .await
        .unwrap();
        for file in [
            "1.21/shaders/test.zip",
            "hoplite/mods/fabric-api.jar",
            "hoplite/icon.webp",
            "hoplite/featured_image.png",
        ] {
            polyio::write(root.join(PROFILES_DIR).join(file), b"x".to_vec())
                .await
                .unwrap();
        }
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn lunar_26_imports_both_versions_with_separate_mods_and_shared_shaders() {
        use super::super::{CancellationToken, ImportChoices, Part, import_instance, survey_sizes};
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        fixture(root).await;
        let shared = root.join("shared");
        let profile = root.join("profiles/26");
        for sub in ["saves/Island", "shaderpacks"] {
            std::fs::create_dir_all(shared.join(sub)).unwrap();
        }
        std::fs::write(shared.join("saves/Island/level.dat"), b"world").unwrap();
        let zip = |tag: &str| {
            let mut bytes = b"PK\x05\x06".to_vec();
            bytes.extend([0; 16]);
            bytes.extend((tag.len() as u16).to_le_bytes());
            bytes.extend(tag.as_bytes());
            bytes
        };
        std::fs::write(shared.join("shaderpacks/light.zip"), zip("light")).unwrap();
        std::fs::create_dir_all(profile.join("shaders")).unwrap();
        for version in ["26.1.2", "26.2", "26.3"] {
            let mods = profile.join(format!("mods/fabric-{version}"));
            std::fs::create_dir_all(&mods).unwrap();
            if version != "26.3" {
                std::fs::write(mods.join("example.jar"), zip(version)).unwrap();
            }
        }
        let pool = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(root.join("db").join(DB_FILE)))
            .await
            .unwrap();
        sqlx::query(
            r#"INSERT INTO profiles (id,name,path,type,game_version,loaders,game_directory)
            VALUES ('26','Minecraft 26','26','lunar','26.1.2','["fabric"]',?)"#,
        )
        .bind(shared.to_string_lossy().to_string())
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        let profiles: Vec<_> = detect_at(root)
            .await
            .unwrap()
            .unwrap()
            .instances
            .into_iter()
            .filter(|p| p.game_dir == profile)
            .collect();
        assert_eq!(profiles.len(), 2);
        assert_ne!(profiles[0].id, profiles[1].id);
        assert_ne!(profiles[0].name, profiles[1].name);
        let survey = survey_sizes(&profiles, CancellationToken::new()).await;
        assert_eq!(survey.get(Part::Shaders).unwrap().count, 1);
        let worlds = survey.get(Part::Worlds).unwrap();
        assert_eq!(worlds.count, 1);
        assert_eq!(worlds.bytes, Some(10));
        assert_eq!(survey.get(Part::Mods).unwrap().count, 2);
        let state = crate::dev::ephemeral_state().await.unwrap();
        for instance in &profiles {
            let report = import_instance(&state, instance, &ImportChoices::default(), None)
                .await
                .unwrap();
            let cluster = state.clusters.get(report.cluster_id).await.unwrap();
            let dest = cluster.game_dir().unwrap();
            crate::game::materialize_content(
                &state.services,
                &state.bundles,
                &cluster,
                &dest,
                false,
                true,
            )
            .await
            .unwrap();
            assert_eq!(
                std::fs::read(dest.join("shaderpacks/light.zip")).unwrap(),
                zip("light")
            );
            assert_eq!(
                std::fs::read(dest.join("mods/example.jar")).unwrap(),
                zip(&instance.mc_version)
            );
            assert_eq!(
                std::fs::read(dest.join("saves/Island/level.dat")).unwrap(),
                b"world"
            );
        }
        let mut choices = ImportChoices::default();
        choices.parts.remove(Part::Shaders);
        let report = import_instance(&state, &profiles[0], &choices, None)
            .await
            .unwrap();
        let linked = oneclient_content::packages::PackageStore::list_linked_artifacts(
            report.cluster_id,
            &state.services.content(),
        )
        .await
        .unwrap();
        assert!(
            linked
                .iter()
                .all(|file| file.content_type != ContentType::Shader)
        );
        std::fs::create_dir_all(profile.join("shaderpacks")).unwrap();
        std::fs::write(profile.join("shaderpacks/local.zip"), zip("local")).unwrap();
        assert_eq!(
            shader_source(&profile, Some(&shared)).await,
            profile.join("shaderpacks")
        );
    }

    #[tokio::test]
    async fn reads_profiles_from_the_database() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        fixture(root).await;

        let detection = detect_at(root).await.unwrap().unwrap();
        let by_id = |id: &str| {
            detection
                .instances
                .iter()
                .find(|i| i.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };

        assert!(detection.instances.iter().all(|i| i.id != "d"));

        let legacy = by_id("a");
        assert_eq!(legacy.loader, GameLoader::Vanilla);
        assert!(legacy.hints.client_profile);

        let modern = by_id("b");
        assert_eq!(modern.loader, GameLoader::Fabric);
        assert_eq!(
            modern.content_dir(ContentType::Mod),
            root.join("profiles/1.21/mods/fabric-1.21.11")
        );
        assert_eq!(
            modern.content_dir(ContentType::Shader),
            root.join("profiles/1.21/shaders")
        );

        let pack = by_id("c");
        assert!(!pack.hints.client_profile);
        assert_eq!(pack.loader, GameLoader::Fabric);
        assert_eq!(pack.settings.mem_max, Some(4096));
        assert_eq!(
            pack.linked_pack.as_ref().map(|p| p.version_id.as_str()),
            Some("Ensf9uf2")
        );
        assert!(pack.layout.shared_dir.is_none());
        assert!(!pack.hints.not_installed);
        assert_eq!(pack.icon, Some(root.join("profiles/hoplite/icon.webp")));
        assert_eq!(
            pack.hints.banner,
            Some(root.join("profiles/hoplite/featured_image.png"))
        );

        // Lunar's own profiles are named as Lunar's version cards name them
        assert_eq!(legacy.name, "Lunar 1.8");
        assert_eq!(modern.name, "Lunar 1.21");
        assert_eq!(by_id("f").name, "Badlion 1.8");
        assert_eq!(pack.name, "Hoplite");

        // Added to Lunar but never downloaded: still offered, from Modrinth
        let wanted = by_id("e");
        assert!(wanted.hints.not_installed);
        assert_eq!(
            wanted.linked_pack.as_ref().map(|p| p.project_id.as_str()),
            Some("cqIwxyhH")
        );

        // Lunar can leave an options.txt in a profile that was never opened
        let wynncraft = root.join("profiles/wynncraft");
        std::fs::create_dir_all(&wynncraft).unwrap();
        std::fs::write(wynncraft.join("options.txt"), b"fov:0.5").unwrap();
        let found = || async { detect_at(root).await.unwrap().unwrap().instances };
        let copied = found().await;
        let copied = copied.iter().find(|i| i.id == "e").unwrap();
        assert!(copied.hints.not_installed);
        // Played, then emptied of its mods: its worlds are there
        std::fs::create_dir_all(wynncraft.join("saves/Island")).unwrap();
        let played = found().await;
        let played = played.iter().find(|i| i.id == "e").unwrap();
        assert!(!played.hints.not_installed);

        // Shaders linked to a drive that was unplugged stay listed
        let hoplite = root.join("profiles/hoplite/shaders");
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        polyio::symlink_dir(root.join("elsewhere"), &hoplite)
            .await
            .unwrap();
        std::fs::remove_dir(root.join("elsewhere")).unwrap();
        let linked = found().await;
        let linked = linked.iter().find(|i| i.id == "c").unwrap();
        assert_eq!(linked.content_dir(ContentType::Shader), hoplite);
    }

    #[test]
    fn profile_names_identify_the_client_once() {
        for name in ["Lunar 1.21.1", "LUNAR PvP", "Survival (Lunar)"] {
            assert_eq!(profile_name("lunar", name, "1.21.1"), name);
        }
        assert_eq!(
            profile_name("lunar", "Lunaria", "1.21.1"),
            "Lunaria (Lunar)"
        );
        assert_eq!(
            profile_name("vanilla", "Vanilla 1.8", "1.8.9"),
            "Vanilla 1.8"
        );
        for version in ["26.1.2", "26.2"] {
            assert_eq!(
                profile_name("lunar", "Lunar 26", version),
                format!("Lunar {version}")
            );
        }
    }

    #[test]
    fn built_in_profiles_are_named_as_lunar_names_them() {
        assert_eq!(profile_name("lunar", "Minecraft 26", "26.2"), "Lunar 26.2");
        assert_eq!(
            profile_name("vanilla", "Minecraft 1.21", "1.21.11"),
            "Vanilla 1.21"
        );
        assert_eq!(
            profile_name("badlion", "minecraft 1.8", "1.8.9"),
            "Badlion 1.8"
        );
        assert_eq!(profile_name("lunar", "Minecraft", "1.8.9"), "Lunar 1.8.9");
        assert_eq!(profile_name("badlion", "PvP", "1.8.9"), "PvP (Badlion)");
        assert_eq!(
            profile_name("user-modpack", "Slots SMP", "1.21.11"),
            "Slots SMP"
        );
    }
}
