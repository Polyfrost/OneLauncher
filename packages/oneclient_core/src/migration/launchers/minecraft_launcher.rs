//! The official Minecraft Launcher: `launcher_profiles.json` (or the
//! Microsoft Store build's `launcher_profiles_microsoft_store.json`) in the
//! `.minecraft` folder, one entry per installation
//!
//! Installations without their own game directory all share `.minecraft`,
//! and loaders show up only as the version id they launch
//! (`fabric-loader-0.16.10-1.21.4`, `1.20.1-forge-47.3.0`, ...)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, GameLayout,
    ImportHints,
};

const PROFILE_FILES: &[&str] = &[
    "launcher_profiles.json",
    "launcher_profiles_microsoft_store.json",
];

/// Launcher entries that were never opened carry this placeholder date
const NEVER_USED_BEFORE: i64 = 86_400 * 2;

pub fn default_root() -> Option<PathBuf> {
    super::super::vanilla::old_root().filter(|root| looks_like_root(root))
}

pub fn looks_like_root(root: &Path) -> bool {
    PROFILE_FILES.iter().any(|file| root.join(file).is_file())
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    let manifest = read_latest(root).await;

    // Both files can exist after the Store build hands back to the regular
    // one; the same installation id in both is the same installation
    let mut profiles: HashMap<String, Value> = HashMap::new();
    for file in PROFILE_FILES {
        let Ok(text) = polyio::read_to_string(root.join(file)).await else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            tracing::debug!(file, "minecraft launcher: unreadable profiles file");
            continue;
        };
        if let Some(map) = parsed.get("profiles").and_then(Value::as_object) {
            for (id, profile) in map {
                let newer = profiles
                    .get(id)
                    .is_none_or(|known| last_used(profile) > last_used(known));
                if newer {
                    profiles.insert(id.clone(), profile.clone());
                }
            }
        }
    }

    let mut instances: Vec<ExternalInstance> = Vec::new();
    for (id, profile) in profiles {
        let Some(instance) = read_profile(root, &id, &profile, &manifest).await else {
            continue;
        };
        // Several entries often point at the same version in the same folder
        // (the built-in "Latest release" and a copy of it); one is plenty
        if let Some(existing) = instances.iter_mut().find(|known| {
            known.game_dir == instance.game_dir
                && known.mc_version == instance.mc_version
                && known.loader == instance.loader
        }) {
            if instance.hints.last_played > existing.hints.last_played {
                *existing = instance;
            }
            continue;
        }
        instances.push(instance);
    }

    instances.sort_by_key(|i| std::cmp::Reverse(i.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Minecraft Launcher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::MinecraftLauncher,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

#[derive(Default)]
struct Latest {
    release: Option<String>,
    snapshot: Option<String>,
}

async fn read_latest(root: &Path) -> Latest {
    let path = root.join("versions").join("version_manifest_v2.json");
    let Ok(text) = polyio::read_to_string(&path).await else {
        return Latest::default();
    };
    let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
        return Latest::default();
    };
    let latest = &manifest["latest"];
    Latest {
        release: latest["release"].as_str().map(str::to_string),
        snapshot: latest["snapshot"].as_str().map(str::to_string),
    }
}

fn last_used(profile: &Value) -> Option<i64> {
    let stamp = profile["lastUsed"].as_str()?;
    let parsed = chrono::DateTime::parse_from_rfc3339(stamp).ok()?;
    Some(parsed.timestamp()).filter(|secs| *secs > NEVER_USED_BEFORE)
}

async fn read_profile(
    root: &Path,
    id: &str,
    profile: &Value,
    latest: &Latest,
) -> Option<ExternalInstance> {
    let kind = profile["type"].as_str().unwrap_or("custom");
    let played = last_used(profile);
    let version_id = match kind {
        "latest-release" => latest.release.clone()?,
        // Everyone has this entry; only worth listing when it was played,
        // or the launcher keeps that snapshot here
        "latest-snapshot" => {
            let snapshot = latest.snapshot.clone()?;
            if played.is_none() && !root.join("versions").join(&snapshot).is_dir() {
                return None;
            }
            snapshot
        }
        _ => profile["lastVersionId"].as_str()?.to_string(),
    };

    let inherits = inherits_from(root, &version_id).await;
    let parsed = parse_version_id(&version_id, inherits.as_deref());

    let name = profile["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || match kind {
                "latest-release" => format!("Latest release ({})", parsed.mc_version),
                "latest-snapshot" => format!("Latest snapshot ({})", parsed.mc_version),
                _ => version_id.clone(),
            },
            str::to_string,
        );

    let game_dir = profile["gameDir"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty())
        // One that isn't there now is still not the default folder
        .map_or_else(|| root.to_path_buf(), PathBuf::from);

    let builtin_icon = profile["icon"]
        .as_str()
        .filter(|key| !key.is_empty())
        .map(str::to_string);

    let mut settings = ExternalSettings {
        mem_max: profile["javaArgs"].as_str().and_then(max_memory_mb),
        ..ExternalSettings::default()
    };
    if let (Some(width), Some(height)) = (
        profile["resolution"]["width"].as_u64(),
        profile["resolution"]["height"].as_u64(),
    ) && let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height))
        && width > 0
        && height > 0
    {
        settings.resolution = Some((width, height));
    }

    Some(ExternalInstance {
        launcher: ExternalLauncher::MinecraftLauncher,
        id: id.to_string(),
        name,
        game_dir,
        mc_version: parsed.mc_version,
        loader: parsed.loader,
        loader_version: parsed.loader_version,
        icon: None,
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings,
        linked_pack: None,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        layout: GameLayout::default(),
        hints: ImportHints {
            client_profile: parsed.loader == GameLoader::Vanilla,
            last_played: played,
            builtin_icon,
            ..ImportHints::default()
        },
    })
}

async fn inherits_from(root: &Path, version_id: &str) -> Option<String> {
    let path = root
        .join("versions")
        .join(version_id)
        .join(format!("{version_id}.json"));
    let text = polyio::read_to_string(path).await.ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json["inheritsFrom"].as_str().map(str::to_string)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ParsedVersion {
    pub mc_version: String,
    pub loader: GameLoader,
    pub loader_version: Option<String>,
}

/// Loader installers name the version they add after the loader; the
/// version's own json (`inheritsFrom`) is the surest source of the game
/// version when it is there
pub(super) fn parse_version_id(id: &str, inherits: Option<&str>) -> ParsedVersion {
    let lower = id.to_ascii_lowercase();
    let plain = |mc: &str, loader: GameLoader, version: Option<&str>| ParsedVersion {
        mc_version: inherits.unwrap_or(mc).to_string(),
        loader,
        loader_version: version.map(str::to_string),
    };

    for (prefix, loader) in [
        ("fabric-loader-", GameLoader::Fabric),
        ("quilt-loader-", GameLoader::Quilt),
    ] {
        if lower.starts_with(prefix)
            && let Some((version, mc)) = id[prefix.len()..].split_once('-')
        {
            return plain(mc, loader, Some(version));
        }
    }

    if let Some(version) = lower.strip_prefix("neoforge-") {
        let version = &id[id.len() - version.len()..];
        let mc = neoforge_mc_version(version);
        return plain(&mc, GameLoader::NeoForge, Some(version));
    }

    if let Some(at) = lower.find("-forge") {
        let mc = &id[..at];
        let version = id[at + "-forge".len()..].trim_start_matches('-');
        // `1.7.10-Forge10.13.4.1614-1.7.10` repeats the game version
        let version = version.strip_suffix(&format!("-{mc}")).unwrap_or(version);
        return plain(
            mc,
            GameLoader::Forge,
            Some(version).filter(|v| !v.is_empty()),
        );
    }

    plain(id, GameLoader::Vanilla, None)
}

/// NeoForge numbers its builds after the game: `21.1.77` is for 1.21.1,
/// `20.4.237` for 1.20.4 and `21.0.x` for 1.21. From 26.x on the game's
/// own numbers are used as they are
fn neoforge_mc_version(version: &str) -> String {
    let mut parts = version.split('.');
    let (Some(major), Some(minor)) = (parts.next(), parts.next()) else {
        return version.to_string();
    };
    match major.parse::<u32>() {
        Ok(major) if major < 26 => {
            if minor == "0" {
                format!("1.{major}")
            } else {
                format!("1.{major}.{minor}")
            }
        }
        _ => format!("{major}.{minor}"),
    }
}

/// `-Xmx4G`, `-Xmx4096M` and `-Xmx4096m` in megabytes
pub(super) fn max_memory_mb(args: &str) -> Option<u32> {
    let value = args
        .split_whitespace()
        .find_map(|arg| arg.strip_prefix("-Xmx"))?;
    let (number, unit) = value.split_at(value.find(|c: char| !c.is_ascii_digit())?);
    let number: u32 = number.parse().ok()?;
    match unit.to_ascii_lowercase().as_str() {
        "g" => number.checked_mul(1024),
        "m" => Some(number),
        "k" => Some(number / 1024),
        _ => None,
    }
    .filter(|mb| *mb >= 512)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_ids_name_their_loader() {
        assert_eq!(
            parse_version_id("fabric-loader-0.16.10-1.21.4", None),
            ParsedVersion {
                mc_version: "1.21.4".into(),
                loader: GameLoader::Fabric,
                loader_version: Some("0.16.10".into()),
            }
        );
        assert_eq!(
            parse_version_id("quilt-loader-0.26.0-1.20.1", None).loader,
            GameLoader::Quilt
        );
        assert_eq!(
            parse_version_id("1.20.1-forge-47.3.0", None),
            ParsedVersion {
                mc_version: "1.20.1".into(),
                loader: GameLoader::Forge,
                loader_version: Some("47.3.0".into()),
            }
        );
        assert_eq!(
            parse_version_id("1.7.10-Forge10.13.4.1614-1.7.10", None),
            ParsedVersion {
                mc_version: "1.7.10".into(),
                loader: GameLoader::Forge,
                loader_version: Some("10.13.4.1614".into()),
            }
        );
        assert_eq!(
            parse_version_id("neoforge-21.1.77", None).mc_version,
            "1.21.1"
        );
        assert_eq!(
            parse_version_id("neoforge-21.0.167", None).mc_version,
            "1.21"
        );
        assert_eq!(
            parse_version_id("1.21.4", None),
            ParsedVersion {
                mc_version: "1.21.4".into(),
                loader: GameLoader::Vanilla,
                loader_version: None,
            }
        );
    }

    #[test]
    fn the_version_json_settles_the_game_version() {
        let parsed = parse_version_id("1.20.1-OptiFine_HD_U_I6", Some("1.20.1"));
        assert_eq!(parsed.mc_version, "1.20.1");
        assert_eq!(parsed.loader, GameLoader::Vanilla);
    }

    #[test]
    fn memory_comes_from_xmx() {
        assert_eq!(max_memory_mb("-Xmx4G -XX:+UseG1GC"), Some(4096));
        assert_eq!(max_memory_mb("-Xms1G -Xmx3072M"), Some(3072));
        assert_eq!(max_memory_mb("-XX:+UseG1GC"), None);
    }

    #[tokio::test]
    async fn reads_installations_and_resolves_latest_release() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        polyio::create_dir_all(root.join("versions")).await.unwrap();
        polyio::write(
            root.join("versions/version_manifest_v2.json"),
            br#"{"latest":{"release":"1.21.11","snapshot":"26.1-snapshot-1"}}"#.to_vec(),
        )
        .await
        .unwrap();
        polyio::write(
            root.join("launcher_profiles.json"),
            br#"{"profiles":{
                "a":{"type":"latest-release","lastVersionId":"latest-release","lastUsed":"2026-06-06T14:04:38.922Z","javaArgs":"-Xmx6G"},
                "b":{"type":"latest-snapshot","lastVersionId":"latest-snapshot","lastUsed":"1970-01-01T00:00:00.000Z"},
                "c":{"type":"custom","name":"Fabric","lastVersionId":"fabric-loader-0.16.10-1.21.4","lastUsed":"2026-01-01T00:00:00.000Z"}
            },"settings":{}}"#
                .to_vec(),
        )
        .await
        .unwrap();

        let detection = detect_at(root).await.unwrap().unwrap();
        let names: Vec<&str> = detection
            .instances
            .iter()
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(names, ["Latest release (1.21.11)", "Fabric"]);
        let latest = &detection.instances[0];
        assert!(latest.hints.client_profile);
        assert_eq!(latest.settings.mem_max, Some(6144));
        assert!(!detection.instances[1].hints.client_profile);

        // Never played, but the launcher keeps the snapshot here: listed
        polyio::create_dir_all(root.join("versions/26.1-snapshot-1"))
            .await
            .unwrap();
        let detection = detect_at(root).await.unwrap().unwrap();
        let snapshot = detection.instances.iter().find(|i| i.id == "b").unwrap();
        assert_eq!(snapshot.name, "Latest snapshot (26.1-snapshot-1)");
        assert_eq!(snapshot.hints.last_played, None);
    }
}
