//! The Feather Launcher Feather Client shipped before it became Dawn:
//! settings in `.feather/settings.json`, the player's own mods per version
//! in `.feather/user-mods/<version>` (`1.21-fabric`, `1.8.9`), and the game
//! itself in the `.minecraft` it shares with the Minecraft Launcher
//! (`mcPath`), where it downloads each version it ran into
//! `feather-versions/<version>.json`
//!
//! Every version is a profile of its own; they all share one game folder.
//! Sign-ins (`accounts.json`, `account.txt`, `cmp.json`) stay in `.feather`,
//! which is never copied

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{ContentType, GameLoader};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, GameLayout,
    ImportHints,
};

const SETTINGS: &str = "settings.json";
const USER_MODS: &str = "user-mods";
const VERSIONS_DIR: &str = "feather-versions";

pub fn default_root() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "windows")]
    let root = dirs.data_dir().join(".feather");
    // No dot on macOS
    #[cfg(target_os = "macos")]
    let root = dirs.data_dir().join("feather");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let root = dirs.home_dir().join(".feather");
    looks_like_root(&root).then_some(root)
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join(SETTINGS).is_file()
        && (root.join(USER_MODS).is_dir() || root.join("mods").join("feather-mods.json").is_file())
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    let settings: Value = polyio::read_to_string(root.join(SETTINGS))
        .await
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let game_dir = settings["mcPath"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty())
        .map(super::tidy_path)
        .filter(|dir| dir.is_dir())
        .or_else(super::super::vanilla::old_root)
        .unwrap_or_else(|| root.to_path_buf());

    let mut versions: BTreeSet<String> = BTreeSet::new();
    if let Ok(mut entries) = polyio::read_dir(game_dir.join(VERSIONS_DIR)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json")
                && !id.starts_with("runtime_index")
            {
                versions.insert(id.to_string());
            }
        }
    }
    if let Ok(mut entries) = polyio::read_dir(root.join(USER_MODS)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.path().is_dir() {
                versions.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }

    let shared = shared_settings(&settings);
    let mut instances = Vec::new();
    for id in versions {
        instances.push(read_version(root, &game_dir, &id, &shared, &settings).await);
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Feather Launcher");

    // Feather keeps its in-game settings in the shared game folder, the
    // same files Dawn later took over
    let feather = game_dir.join("feather");
    let settings = if feather.join("configuration").join("profiles").is_dir() {
        let dir = feather.clone();
        tokio::task::spawn_blocking(move || {
            super::client_settings::read(ExternalLauncher::Feather, &dir)
        })
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    let summary = super::client_settings::ClientSettingsSummary::of(&settings);
    if summary.is_some() {
        for instance in &mut instances {
            instance.layout.settings_dir = Some(feather.clone());
        }
    }

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Feather,
        root: root.to_path_buf(),
        instances,
        problem: None,
        settings: summary,
    }))
}

fn shared_settings(settings: &Value) -> ExternalSettings {
    let resolution = settings["resolution"].as_array().and_then(|size| {
        let width = u32::try_from(size.first()?.as_u64()?).ok()?;
        let height = u32::try_from(size.get(1)?.as_u64()?).ok()?;
        (width > 0 && height > 0).then_some((width, height))
    });
    ExternalSettings {
        mem_max: settings["allocatedRamMb"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        // Feather's own spelling
        jvm_args: settings["jwmArgs"]
            .as_str()
            .map(str::trim)
            .filter(|args| !args.is_empty())
            .map(str::to_string),
        resolution,
        ..ExternalSettings::default()
    }
}

/// `1.21-fabric` is 1.21 on Fabric; the bare `1.8.9` and `1.12.2` ran on
/// Forge
fn split_id(id: &str) -> (String, GameLoader) {
    for (suffix, loader) in [
        ("-fabric", GameLoader::Fabric),
        ("-forge", GameLoader::Forge),
        ("-neoforge", GameLoader::NeoForge),
    ] {
        if let Some(mc) = id.strip_suffix(suffix) {
            return (mc.to_string(), loader);
        }
    }
    (id.to_string(), GameLoader::Forge)
}

async fn read_version(
    root: &Path,
    game_dir: &Path,
    id: &str,
    shared: &ExternalSettings,
    settings: &Value,
) -> ExternalInstance {
    let (mc_version, modded_loader) = split_id(id);
    let mods_dir = root.join(USER_MODS).join(id);
    // Feather runs its own features on that loader regardless; the profile
    // only needs it when the player added mods of their own
    let loader = if super::has_jars(&mods_dir).await {
        modded_loader
    } else {
        GameLoader::Vanilla
    };

    let version_file = game_dir.join(VERSIONS_DIR).join(format!("{id}.json"));
    let mut last_played = super::modified_secs(&version_file)
        .await
        .max(super::modified_secs(&mods_dir).await);
    // The version picked last is the one played last
    if settings["versionToLaunch"].as_str() == Some(mc_version.as_str())
        || settings["versionToLaunch"].as_str() == Some(id)
    {
        last_played = last_played.max(super::modified_secs(&root.join(SETTINGS)).await);
    }

    ExternalInstance {
        launcher: ExternalLauncher::Feather,
        id: id.to_string(),
        name: format!("Feather {mc_version}"),
        game_dir: game_dir.to_path_buf(),
        mc_version,
        loader,
        loader_version: None,
        icon: None,
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings: shared.clone(),
        linked_pack: None,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        layout: GameLayout {
            content_dirs: vec![(ContentType::Mod, mods_dir)],
            shared_dir: None,
            exclude: super::shared_game_exclude(),
            fallback_files: Vec::new(),
            settings_dir: None,
        },
        hints: ImportHints {
            client_profile: true,
            last_played,
            ..ImportHints::default()
        },
    }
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
    async fn every_version_played_is_a_profile() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".feather");
        let mc = dir.dir_path().join(".minecraft");
        write(
            root.join(SETTINGS),
            &serde_json::json!({
                "mcPath": mc.to_string_lossy(),
                "allocatedRamMb": 4096,
                "jwmArgs": "-XX:+UseZGC",
                "resolution": [null, null],
                "versionToLaunch": "26.1.2"
            })
            .to_string(),
        )
        .await;
        write(root.join("mods/feather-mods.json"), "{}").await;
        write(root.join("user-mods/26.1.2-fabric/waypoints.jar"), "x").await;
        write(root.join("user-mods/1.21-fabric/notes.txt"), "x").await;
        write(mc.join("feather-versions/1.8.9.json"), "{}").await;
        write(mc.join("feather-versions/26.1.2-fabric.json"), "{}").await;
        write(mc.join("feather-versions/runtime_index.json"), "{}").await;

        let detection = detect_at(&root).await.unwrap().unwrap();
        let mut ids: Vec<&str> = detection.instances.iter().map(|i| i.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["1.21-fabric", "1.8.9", "26.1.2-fabric"]);

        let by_id = |id: &str| detection.instances.iter().find(|i| i.id == id).unwrap();
        let modded = by_id("26.1.2-fabric");
        assert_eq!(modded.mc_version, "26.1.2");
        assert_eq!(modded.loader, GameLoader::Fabric);
        assert_eq!(modded.game_dir, mc);
        assert_eq!(
            modded.content_dir(ContentType::Mod),
            root.join("user-mods/26.1.2-fabric")
        );
        assert_eq!(modded.settings.mem_max, Some(4096));
        assert_eq!(modded.settings.jvm_args.as_deref(), Some("-XX:+UseZGC"));
        assert_eq!(modded.settings.resolution, None);
        assert!(modded.hints.client_profile);

        assert_eq!(by_id("1.21-fabric").loader, GameLoader::Vanilla);
        assert_eq!(by_id("1.8.9").mc_version, "1.8.9");
    }
}
