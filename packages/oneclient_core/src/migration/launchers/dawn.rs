//! Dawn, the client Feather became in 2026, keeps one folder per profile in
//! `<home>/profiles/<id>` with a `profile.json`
//!
//! Profiles in an Auto Sync group share their worlds, servers and configs
//! through `auto-sync/groups/<group>/`; what stays private to the profile
//! (mods, resource packs, shaders, its own options) sits in
//! `private-game-content/`. A profile outside any group runs from its own
//! `.minecraft`

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, GameLayout,
    ImportHints,
};

const PROFILES_DIR: &str = "profiles";
const PRIVATE_DIR: &str = "private-game-content";
const HOME_POINTER: &str = "launcher-home.local.json";
const LIBRARY_STATE: &str = "profile-library-state.local.json";

pub fn default_root() -> Option<PathBuf> {
    let base = super::env_dir("DAWN_LAUNCHER_HOME").or_else(|| {
        let dirs = directories::BaseDirs::new()?;
        #[cfg(target_os = "windows")]
        let home = dirs.data_dir().join(".dawn");
        #[cfg(not(target_os = "windows"))]
        let home = dirs.home_dir().join(".dawn");
        Some(home)
    })?;
    let root = relocated(&base).unwrap_or(base);
    looks_like_root(&root).then_some(root)
}

/// Dawn can move its data elsewhere and leaves a pointer behind
fn relocated(base: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(base.join(HOME_POINTER)).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json["launcherHome"]
        .as_str()
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join(PROFILES_DIR).is_dir()
        && (root.join("launcher-settings.json").is_file() || root.join("auto-sync").is_dir())
}

#[derive(Deserialize)]
struct ProfileFile {
    profile: Profile,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    id: String,
    name: String,
    minecraft_version: String,
    #[serde(default)]
    loader: Option<Loader>,
    #[serde(default)]
    settings: Value,
}

#[derive(Deserialize)]
struct Loader {
    kind: String,
    #[serde(default)]
    version: Option<String>,
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    let played = last_played_times(root).await;
    let mut instances = Vec::new();
    let mut entries = polyio::read_dir(root.join(PROFILES_DIR)).await?;
    while let Some(entry) = entries.next_entry().await? {
        let dir = entry.path();
        let Ok(file) = polyio::read_json::<ProfileFile>(dir.join("profile.json")).await else {
            continue;
        };
        instances.push(read_profile(root, &dir, file.profile, &played).await);
    }

    instances.sort_by_key(|i| std::cmp::Reverse(i.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Dawn");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Dawn,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn last_played_times(root: &Path) -> HashMap<String, i64> {
    let Ok(text) = polyio::read_to_string(root.join(LIBRARY_STATE)).await else {
        return HashMap::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&text) else {
        return HashMap::new();
    };
    json["lastPlayedAtEpochMillis"]
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(id, ms)| Some((id.clone(), ms.as_i64()? / 1000)))
                .collect()
        })
        .unwrap_or_default()
}

async fn read_profile(
    root: &Path,
    dir: &Path,
    profile: Profile,
    played: &HashMap<String, i64>,
) -> ExternalInstance {
    let membership = &profile.settings["autoSyncMembership"];
    let group = (membership["kind"].as_str() == Some("Member"))
        .then(|| membership["groupId"].as_str())
        .flatten()
        .map(|group| root.join("auto-sync").join("groups").join(group))
        .filter(|dir| dir.is_dir());

    let private = dir.join(PRIVATE_DIR);
    let own_minecraft = dir.join(".minecraft");
    let (game_dir, shared_dir) = match group {
        Some(group) => (private, Some(group)),
        None if own_minecraft.is_dir() => (own_minecraft, None),
        None => (private, None),
    };

    let declared = profile
        .loader
        .as_ref()
        .map_or(GameLoader::Vanilla, |loader| {
            match loader.kind.to_ascii_lowercase().as_str() {
                "fabric" => GameLoader::Fabric,
                "quilt" => GameLoader::Quilt,
                "forge" => GameLoader::Forge,
                "neoforge" => GameLoader::NeoForge,
                _ => GameLoader::Vanilla,
            }
        });
    // Dawn's own features ride on Fabric; the profile only needs a loader
    // here when the player added mods of their own
    let mods = game_dir.join("mods");
    let loader = if super::has_jars(&mods).await
        // Forge also loads the folder named after the version
        || (declared == GameLoader::Forge
            && super::has_jars(&mods.join(&profile.minecraft_version)).await)
    {
        declared
    } else {
        GameLoader::Vanilla
    };

    let fallback_files = shared_dir
        .as_ref()
        .map(|group| {
            vec![(
                group.join("feather").join("mc_options_v2.txt"),
                "options.txt".to_string(),
            )]
        })
        .unwrap_or_default();

    let settings_dir = settings_dir(dir, shared_dir.as_deref(), &game_dir);

    let icon = ["assets/profile/icon.png", "icon.png"]
        .iter()
        .map(|icon| dir.join(icon))
        .find(|icon| icon.is_file());

    ExternalInstance {
        launcher: ExternalLauncher::Dawn,
        id: profile.id.clone(),
        name: profile.name,
        game_dir,
        mc_version: profile.minecraft_version,
        loader,
        loader_version: (loader != GameLoader::Vanilla)
            .then(|| profile.loader.and_then(|l| l.version))
            .flatten(),
        icon,
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings: ExternalSettings::default(),
        linked_pack: None,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        layout: GameLayout {
            content_dirs: Vec::new(),
            shared_dir,
            exclude: vec![".dawn".to_string()],
            fallback_files,
            settings_dir,
        },
        hints: ImportHints {
            client_profile: true,
            last_played: played.get(&profile.id).copied(),
            shown_loader: Some(declared),
            ..ImportHints::default()
        },
    }
}

/// Where Dawn's app keeps the pictures it draws profiles with, inside the
/// jar of its launcher's assets
const ART_JAR_PREFIX: &str = "shell-desktop-";
const ART_JAR_SUFFIX: &str = "-assets.jar";
const BANNER_ENTRY: &str =
    "composeResources/gg.dawn.launcher.shell.generated.resources/drawable/dawn_hero_background.png";

/// The banner Dawn shows its profiles on, copied once out of the installed
/// Dawn app into OneClient's caches, so the import screens show profiles the
/// way Dawn does. `None` when Dawn's app isn't installed here
pub(super) async fn profile_banner(cache: &Path) -> Option<PathBuf> {
    let jar = tokio::task::spawn_blocking(art_jar).await.ok().flatten()?;
    // Named after the jar, so a Dawn update brings its new banner
    let stem = jar.file_stem()?.to_string_lossy().to_string();
    let out = cache.join(format!("{stem}-banner.png"));
    if out.is_file() {
        return Some(out);
    }
    let mut zip = polyio::ZipEntryCursor::open(&jar, |name| name == BANNER_ENTRY)
        .await
        .ok()?;
    let bytes = zip.read(BANNER_ENTRY).await.ok()?;
    super::art::keep(&out, bytes).await?;
    Some(out)
}

/// `<local data>/dawn/<install>/app/.../shell-desktop-*-assets.jar`, looked
/// for a few folders deep
fn art_jar() -> Option<PathBuf> {
    let base = super::env_dir("DAWN_APP_DIR")
        .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join("dawn")))?;
    find_art_jar(&base, 5)
}

fn find_art_jar(dir: &Path, depth: usize) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(ART_JAR_PREFIX) && name.ends_with(ART_JAR_SUFFIX) {
            return Some(path);
        }
        // Chromium's own files are many and never hold the jar
        if path.is_dir() && name != "jcef" && name != "runtime" {
            folders.push(path);
        }
    }
    (depth > 0)
        .then(|| folders.iter().find_map(|f| find_art_jar(f, depth - 1)))
        .flatten()
}

/// Where the profile's in-game settings live: its sync group's `feather`
/// folder, its own game folder's, or the copy Dawn kept from before the
/// profile joined a group
fn settings_dir(dir: &Path, group: Option<&Path>, game_dir: &Path) -> Option<PathBuf> {
    [
        group.map(|group| group.join("feather")),
        Some(game_dir.join("feather")),
        Some(dir.join(".minecraft").join("feather")),
        Some(dir.join("pre-auto-sync-game").join("feather")),
    ]
    .into_iter()
    .flatten()
    .find(|feather| feather.join("configuration").join("profiles").is_dir())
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
    async fn synced_profiles_read_their_group_folder() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(root.join("launcher-settings.json"), "{}").await;
        write(
            root.join("profiles/synced/profile.json"),
            r#"{"schemaVersion":4,"profile":{"id":"synced","name":"Dawn","minecraftVersion":"26.2",
               "loader":{"kind":"Fabric","version":"0.19.5"},
               "settings":{"autoSyncMembership":{"kind":"Member","groupId":"default"}}}}"#,
        )
        .await;
        write(
            root.join("profiles/modded/profile.json"),
            r#"{"schemaVersion":4,"profile":{"id":"modded","name":"Modded","minecraftVersion":"26.1.2",
               "loader":{"kind":"Fabric","version":"0.19.5"},"settings":{}}}"#,
        )
        .await;
        write(
            root.join("profiles/modded/.minecraft/mods/waypoints.jar"),
            "x",
        )
        .await;
        write(root.join("auto-sync/groups/default/servers.dat"), "x").await;
        write(
            root.join(LIBRARY_STATE),
            r#"{"lastPlayedAtEpochMillis":{"synced":1790000000000}}"#,
        )
        .await;

        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let synced = &detection.instances[0];
        assert_eq!(synced.id, "synced");
        assert_eq!(synced.loader, GameLoader::Vanilla);
        assert_eq!(synced.hints.last_played, Some(1_790_000_000));
        assert_eq!(
            synced.layout.shared_dir.as_deref(),
            Some(root.join("auto-sync/groups/default").as_path())
        );
        assert_eq!(
            synced.game_dir,
            root.join("profiles/synced").join(PRIVATE_DIR)
        );

        let modded = &detection.instances[1];
        assert_eq!(modded.loader, GameLoader::Fabric);
        assert_eq!(modded.game_dir, root.join("profiles/modded/.minecraft"));
        assert!(modded.layout.shared_dir.is_none());
    }

    #[tokio::test]
    async fn forge_mods_in_the_version_folder_keep_the_loader() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        write(root.join("launcher-settings.json"), "{}").await;
        write(
            root.join("profiles/old/profile.json"),
            r#"{"schemaVersion":4,"profile":{"id":"old","name":"Old","minecraftVersion":"1.12.2",
               "loader":{"kind":"Forge","version":"14.23.5.2860"},"settings":{}}}"#,
        )
        .await;
        write(
            root.join("profiles/old/.minecraft/mods/1.12.2/map.jar"),
            "x",
        )
        .await;

        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances[0].loader, GameLoader::Forge);
    }
}
