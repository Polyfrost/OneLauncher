//! Reads the version files every launcher built on Mojang's format keeps in
//! `versions/<id>/<id>.json` (TLauncher, SKLauncher, HMCL, PCL, BakaXL,
//! Technic's `bin/version.json`, ...)
//!
//! Ids are free text there ("ForgeOptiFine 1.12.2", "Fabric 1.20.1",
//! "My pack"), so the game version and loader come from what the file
//! actually loads: the `inheritsFrom` chain and the loader's libraries

use std::path::{Path, PathBuf};

use serde_json::Value;

use oneclient_common::domain::GameLoader;

/// A loader installed on top of another installer's version rarely nests
/// deeper than this; anything more is a loop
const MAX_INHERITS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VersionInfo {
    pub mc_version: String,
    pub loader: GameLoader,
    pub loader_version: Option<String>,
    pub unsupported_loader: Option<String>,
    /// Add-ons OneClient does not install (OptiFine, LiteLoader)
    pub skipped_parts: Vec<String>,
}

pub(super) fn version_file(versions_dir: &Path, id: &str) -> PathBuf {
    versions_dir.join(id).join(format!("{id}.json"))
}

/// The version `id` in `versions_dir`, following `inheritsFrom` to the
/// versions it builds on
pub(super) async fn read_version(versions_dir: &Path, id: &str) -> Option<VersionInfo> {
    let json = read_json(&version_file(versions_dir, id)).await?;
    Some(read_chain(versions_dir, json).await)
}

/// A version file read on its own, with any parents it names looked up in
/// `versions_dir`
pub(super) async fn read_version_file(path: &Path, versions_dir: &Path) -> Option<VersionInfo> {
    let json = read_json(path).await?;
    Some(read_chain(versions_dir, json).await)
}

async fn read_json(path: &Path) -> Option<Value> {
    let text = polyio::read_to_string(path).await.ok()?;
    serde_json::from_str(&text).ok()
}

async fn read_chain(versions_dir: &Path, json: Value) -> VersionInfo {
    let mut chain = vec![json];
    while chain.len() < MAX_INHERITS {
        let Some(parent) = chain
            .last()
            .and_then(|json| json["inheritsFrom"].as_str())
            .map(str::to_string)
        else {
            break;
        };
        match read_json(&version_file(versions_dir, &parent)).await {
            Some(json) => chain.push(json),
            // The parent may never have been downloaded; its id is still
            // the game version
            None => {
                chain.push(serde_json::json!({ "id": parent }));
                break;
            }
        }
    }
    describe(&chain)
}

/// `chain` runs from the version itself to the plain game version it ends at
pub(super) fn describe(chain: &[Value]) -> VersionInfo {
    let libraries: Vec<&str> = chain
        .iter()
        .flat_map(|json| json["libraries"].as_array().into_iter().flatten())
        .filter_map(|lib| lib["name"].as_str())
        .collect();
    let library = |group: &str, artifact: &str| -> Option<String> {
        libraries.iter().find_map(|name| {
            let mut parts = name.split(':');
            (parts.next()? == group && parts.next()? == artifact)
                .then(|| parts.next().map(str::to_string))
                .flatten()
        })
    };

    let mut skipped_parts = Vec::new();
    let mut unsupported_loader = None;
    let mut mc_from_loader = None;

    let (loader, loader_version) = if let Some(version) = hmcl_patch(chain, "neoforge") {
        (GameLoader::NeoForge, Some(version))
    } else if let Some(version) = library("net.neoforged", "neoforge") {
        (GameLoader::NeoForge, Some(version))
    } else if let Some(version) = library("net.neoforged", "forge") {
        // 1.20.1 NeoForge still calls itself forge: `1.20.1-47.1.106`
        let (mc, version) = split_mc_prefix(&version);
        mc_from_loader = mc;
        (GameLoader::NeoForge, Some(version))
    } else if let Some(version) = library("org.quiltmc", "quilt-loader") {
        mc_from_loader =
            library("org.quiltmc", "hashed").or_else(|| library("net.fabricmc", "intermediary"));
        (GameLoader::Quilt, Some(version))
    } else if let Some(version) = library("net.fabricmc", "fabric-loader") {
        mc_from_loader = library("net.fabricmc", "intermediary")
            .or_else(|| library("net.legacyfabric", "intermediary"))
            .or_else(|| library("net.ornithemc", "calamus-intermediary"));
        if libraries.iter().any(|l| l.starts_with("net.legacyfabric")) {
            unsupported_loader = Some("Legacy Fabric".to_string());
        }
        let loader = if libraries.iter().any(|l| l.starts_with("net.ornithemc")) {
            GameLoader::Ornithe
        } else {
            GameLoader::Fabric
        };
        (loader, Some(version))
    } else if let Some(version) = ["forge", "fmlloader", "minecraftforge"]
        .iter()
        .find_map(|artifact| library("net.minecraftforge", artifact))
    {
        let (mc, version) = split_mc_prefix(&version);
        mc_from_loader = mc;
        // `1.7.10-10.13.4.1614-1.7.10` repeats the game version at the end
        let version = match &mc_from_loader {
            Some(mc) => version
                .strip_suffix(&format!("-{mc}"))
                .map(str::to_string)
                .unwrap_or(version),
            None => version,
        };
        (GameLoader::Forge, Some(version))
    } else if let Some(version) = hmcl_patch(chain, "forge") {
        (GameLoader::Forge, Some(version))
    } else if let Some(version) = hmcl_patch(chain, "fabric") {
        (GameLoader::Fabric, Some(version))
    } else if let Some(version) = hmcl_patch(chain, "quilt") {
        (GameLoader::Quilt, Some(version))
    } else {
        (GameLoader::Vanilla, None)
    };

    if libraries
        .iter()
        .any(|l| l.to_ascii_lowercase().starts_with("optifine:"))
        || hmcl_patch(chain, "optifine").is_some()
    {
        skipped_parts.push("OptiFine".to_string());
    }
    if libraries
        .iter()
        .any(|l| l.starts_with("com.mumfrey:liteloader"))
        || hmcl_patch(chain, "liteloader").is_some()
    {
        skipped_parts.push("LiteLoader".to_string());
    }
    if hmcl_patch(chain, "cleanroom").is_some()
        || libraries.iter().any(|l| l.starts_with("com.cleanroommc"))
    {
        unsupported_loader = Some("Cleanroom".to_string());
    }

    let root = chain.last().unwrap_or(&Value::Null);
    let mc_version = hmcl_patch(chain, "game")
        .or_else(|| {
            root["id"]
                .as_str()
                .filter(|id| chain.len() > 1 && looks_like_game_version(id))
                .map(str::to_string)
        })
        .or_else(|| {
            chain
                .iter()
                .find_map(|json| json["jar"].as_str())
                .filter(|jar| looks_like_game_version(jar))
                .map(str::to_string)
        })
        .or(mc_from_loader)
        .or_else(|| {
            chain.iter().find_map(|json| {
                ["clientVersion", "gameVersion"]
                    .iter()
                    .find_map(|key| json[*key].as_str())
                    .filter(|v| looks_like_game_version(v))
                    .map(str::to_string)
            })
        })
        .or_else(|| {
            chain
                .iter()
                .find_map(|json| game_version_in_id(json["id"].as_str()?))
        })
        .or_else(|| root["id"].as_str().map(str::to_string))
        .unwrap_or_default();

    VersionInfo {
        mc_version,
        loader,
        loader_version,
        unsupported_loader,
        skipped_parts,
    }
}

/// HMCL merges a loader into the version file and lists the pieces in
/// `patches`: `{"id": "game", "version": "1.20.1"}`, `{"id": "fabric", ...}`
fn hmcl_patch(chain: &[Value], id: &str) -> Option<String> {
    chain.iter().find_map(|json| {
        json["patches"].as_array()?.iter().find_map(|patch| {
            (patch["id"].as_str()? == id)
                .then(|| patch["version"].as_str().map(str::to_string))
                .flatten()
        })
    })
}

/// `1.20.1-47.3.0` is Forge 47.3.0 for 1.20.1
fn split_mc_prefix(version: &str) -> (Option<String>, String) {
    match version.split_once('-') {
        Some((mc, rest)) if looks_like_game_version(mc) => (Some(mc.to_string()), rest.to_string()),
        _ => (None, version.to_string()),
    }
}

/// `1.8.9`, `1.21`, `26.1`, `24w14a`, `1.21-pre1`, `26.1-snapshot-1`
pub(super) fn looks_like_game_version(text: &str) -> bool {
    let release = |s: &str| {
        let parts: Vec<&str> = s.split('.').collect();
        (2..=3).contains(&parts.len())
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            && parts[0] != "0"
    };
    let snapshot = |s: &str| {
        let b = s.as_bytes();
        b.len() == 6
            && b[..2].iter().all(u8::is_ascii_digit)
            && b[2] == b'w'
            && b[3..5].iter().all(u8::is_ascii_digit)
            && b[5].is_ascii_lowercase()
    };
    let base = text
        .split_once("-pre")
        .or_else(|| text.split_once("-rc"))
        .or_else(|| text.split_once("-snapshot"))
        .map_or(text, |(base, _)| base);
    release(base) || snapshot(text)
}

/// A game version spelled inside a free-text id: `ForgeOptiFine 1.12.2`,
/// `Fabric 1.20.1`, `1.20.1-forge-47.3.0`. Loader versions (`0.16.10`)
/// do not count: the game's own numbering starts at 1 or above 20
pub(super) fn game_version_in_id(id: &str) -> Option<String> {
    id.split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .filter(|token| looks_like_game_version(token))
        .find(|token| {
            token
                .split('.')
                .next()
                .and_then(|major| major.parse::<u32>().ok())
                .is_some_and(|major| major == 1 || major >= 20)
        })
        .map(str::to_string)
}

/// A profile for version `id`, run in `game_dir`: its game version and
/// loader filled in, and counted as a client profile when it runs no loader
pub(super) async fn version_instance(
    launcher: super::ExternalLauncher,
    versions_dir: &Path,
    id: &str,
    game_dir: PathBuf,
) -> Option<super::ExternalInstance> {
    let info = read_version(versions_dir, id).await?;
    if info.mc_version.is_empty() {
        return None;
    }
    let mut instance = super::ExternalInstance::blank(launcher, id, id, game_dir, info.mc_version);
    instance.loader = info.loader;
    instance.loader_version = info.loader_version;
    instance.unsupported_loader = info.unsupported_loader;
    instance.skipped_parts = info.skipped_parts;
    instance.hints.client_profile = info.loader == GameLoader::Vanilla;
    instance.hints.last_played = version_last_used(versions_dir, id).await;
    Some(instance)
}

/// Whether a version folder runs a game of its own, as launchers that
/// isolate versions leave it
pub(super) fn holds_game(version_dir: &Path) -> bool {
    ["saves", "mods", "options.txt", "resourcepacks", "config"]
        .iter()
        .any(|entry| version_dir.join(entry).exists())
}

/// What launchers keep in a version folder besides the game, for versions
/// that run in their own folder
pub(super) fn version_files(id: &str) -> Vec<String> {
    let mut files = vec![format!("{id}.json"), format!("{id}.jar")];
    files.extend(
        [
            "natives",
            "*-natives",
            "hmclversion.cfg",
            ".hmcl",
            "modpack.cfg",
            "icon.*",
            "PCL",
            "BakaXL",
            "ZalithLauncher",
            "TLauncherAdditional.json",
        ]
        .map(str::to_string),
    );
    files
}

/// Every id in `versions_dir` that has its version file
pub(super) async fn list_versions(versions_dir: &Path) -> Vec<String> {
    let Ok(mut entries) = polyio::read_dir(versions_dir).await else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let id = entry.file_name().to_string_lossy().into_owned();
        if version_file(versions_dir, &id).is_file() {
            ids.push(id);
        }
    }
    ids.sort();
    ids
}

/// When a version folder was last touched: the game writes its natives and
/// the launcher its jar there on every launch
pub(super) async fn version_last_used(versions_dir: &Path, id: &str) -> Option<i64> {
    let dir = versions_dir.join(id);
    let mut newest = super::modified_secs(&dir).await;
    if let Ok(mut entries) = polyio::read_dir(&dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            newest = newest.max(super::modified_secs(&entry.path()).await);
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn game_versions_are_told_from_loader_versions() {
        assert!(looks_like_game_version("1.8.9"));
        assert!(looks_like_game_version("26.1"));
        assert!(looks_like_game_version("24w14a"));
        assert!(looks_like_game_version("1.21-pre1"));
        assert!(!looks_like_game_version("Fabric"));
        assert_eq!(
            game_version_in_id("ForgeOptiFine 1.12.2").as_deref(),
            Some("1.12.2")
        );
        assert_eq!(
            game_version_in_id("fabric-loader-0.16.10-1.21.4").as_deref(),
            Some("1.21.4")
        );
        assert_eq!(game_version_in_id("My pack"), None);
    }

    #[test]
    fn loaders_come_from_their_libraries() {
        let fabric = describe(&[json!({"id": "Fabric 1.20.1", "libraries": [
            {"name": "net.fabricmc:fabric-loader:0.15.7"},
            {"name": "net.fabricmc:intermediary:1.20.1"}
        ]})]);
        assert_eq!(fabric.loader, GameLoader::Fabric);
        assert_eq!(fabric.loader_version.as_deref(), Some("0.15.7"));
        assert_eq!(fabric.mc_version, "1.20.1");

        let forge = describe(&[json!({"id": "ForgeOptiFine 1.12.2", "libraries": [
            {"name": "net.minecraftforge:forge:1.12.2-14.23.5.2860"},
            {"name": "optifine:OptiFine:1.12.2_HD_U_G5"}
        ]})]);
        assert_eq!(forge.loader, GameLoader::Forge);
        assert_eq!(forge.loader_version.as_deref(), Some("14.23.5.2860"));
        assert_eq!(forge.mc_version, "1.12.2");
        assert_eq!(forge.skipped_parts, ["OptiFine"]);

        let old_forge = describe(&[json!({"id": "1.7.10-Forge", "libraries": [
            {"name": "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10"}
        ]})]);
        assert_eq!(old_forge.loader_version.as_deref(), Some("10.13.4.1614"));
        assert_eq!(old_forge.mc_version, "1.7.10");

        let neo = describe(&[
            json!({"id": "neoforge-21.1.77", "inheritsFrom": "1.21.1", "libraries": [
                {"name": "net.neoforged:neoforge:21.1.77:universal"}
            ]}),
            json!({"id": "1.21.1"}),
        ]);
        assert_eq!(neo.loader, GameLoader::NeoForge);
        assert_eq!(neo.loader_version.as_deref(), Some("21.1.77"));
        assert_eq!(neo.mc_version, "1.21.1");

        let vanilla = describe(&[json!({"id": "1.8.9", "libraries": []})]);
        assert_eq!(vanilla.loader, GameLoader::Vanilla);
        assert_eq!(vanilla.mc_version, "1.8.9");
    }

    #[test]
    fn hmcl_patches_name_the_pieces() {
        let info = describe(&[json!({"id": "My Pack", "patches": [
            {"id": "game", "version": "1.20.1"},
            {"id": "fabric", "version": "0.15.7"}
        ]})]);
        assert_eq!(info.mc_version, "1.20.1");
        assert_eq!(info.loader, GameLoader::Fabric);
        assert_eq!(info.loader_version.as_deref(), Some("0.15.7"));
    }

    #[tokio::test]
    async fn parents_are_followed_on_disk() {
        let dir = polyio::tempdir().await.unwrap();
        let versions = dir.dir_path();
        for (id, body) in [
            (
                "fabric-loader-0.16.10-1.21.4",
                r#"{"id":"fabric-loader-0.16.10-1.21.4","inheritsFrom":"1.21.4",
                   "libraries":[{"name":"net.fabricmc:fabric-loader:0.16.10"}]}"#,
            ),
            ("1.21.4", r#"{"id":"1.21.4","libraries":[]}"#),
        ] {
            polyio::create_dir_all(versions.join(id)).await.unwrap();
            polyio::write(version_file(versions, id), body.as_bytes().to_vec())
                .await
                .unwrap();
        }
        let info = read_version(versions, "fabric-loader-0.16.10-1.21.4")
            .await
            .unwrap();
        assert_eq!(info.mc_version, "1.21.4");
        assert_eq!(info.loader, GameLoader::Fabric);
        assert_eq!(
            list_versions(versions).await,
            ["1.21.4", "fabric-loader-0.16.10-1.21.4"]
        );
    }
}
