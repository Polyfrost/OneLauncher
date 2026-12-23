//! PojavLauncher and its forks (Amethyst and the like) run on Android, so a
//! player brings their folder over by hand (`games/PojavLauncher`, or the
//! app's `files/` folder) and picks it
//!
//! The layout is the Minecraft Launcher's, with one twist: a profile's
//! `gameDir` is relative to the launcher's folder, not to `.minecraft`
//! (`./custom_instances/<pack>`, or `pojav://...`). Sign-ins live in the
//! app's private storage and never reach that folder

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, minecraft_launcher, version_json,
};

const GAME_DIR: &str = ".minecraft";
const PROFILES: &str = "launcher_profiles.json";

/// The launcher folder holding `.minecraft`, or that `.minecraft` itself
pub fn looks_like_root(root: &Path) -> bool {
    launcher_dir(root).is_some()
}

fn launcher_dir(root: &Path) -> Option<PathBuf> {
    let looks = |dir: &Path| {
        let profiles = dir.join(GAME_DIR).join(PROFILES);
        profiles.is_file()
            && (dir.join("custom_instances").is_dir()
                || std::fs::read_to_string(&profiles).is_ok_and(|text| {
                    text.contains("pojavRendererName") || text.contains("pojav://")
                })
                || dir.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy().to_ascii_lowercase();
                    name.contains("pojav") || name.contains("amethyst")
                }))
    };
    [
        Some(root.to_path_buf()),
        root.parent().map(Path::to_path_buf),
    ]
    .into_iter()
    .flatten()
    .find(|dir| looks(dir))
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(base) = launcher_dir(root) else {
        return Ok(None);
    };
    let mc = base.join(GAME_DIR);
    let Some(file) = super::read_json_file(&mc.join(PROFILES)).await else {
        return Ok(None);
    };
    let mut instances: Vec<ExternalInstance> = Vec::new();
    for (id, profile) in file["profiles"].as_object().into_iter().flatten() {
        if let Some(instance) = read_profile(&base, id, profile).await
            && !instances.iter().any(|known| {
                known.game_dir == instance.game_dir
                    && known.mc_version == instance.mc_version
                    && known.loader == instance.loader
            })
        {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected PojavLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Pojav,
        root: base,
        instances,
        problem: None,
    }))
}

async fn read_profile(base: &Path, id: &str, profile: &Value) -> Option<ExternalInstance> {
    let mc = base.join(GAME_DIR);
    let version_id = profile["lastVersionId"].as_str()?;
    let game_dir = profile["gameDir"]
        .as_str()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            let relative = dir.strip_prefix("pojav://").unwrap_or(dir);
            // Android paths mean nothing here; only the part under the
            // launcher's folder carries over
            let parts: PathBuf = relative
                .split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != "." && *part != "..")
                .collect();
            base.join(parts)
        })
        // One left out of the copy from the phone is still not the default
        .unwrap_or_else(|| mc.clone());

    let versions_dir = mc.join("versions");
    let mut instance = match version_json::version_instance(
        ExternalLauncher::Pojav,
        &versions_dir,
        version_id,
        game_dir.clone(),
    )
    .await
    {
        Some(instance) => instance,
        None => {
            let parsed = minecraft_launcher::parse_version_id(version_id, None);
            let mut instance = ExternalInstance::blank(
                ExternalLauncher::Pojav,
                version_id,
                version_id,
                game_dir,
                parsed.mc_version,
            );
            instance.loader = parsed.loader;
            instance.loader_version = parsed.loader_version;
            instance.hints.client_profile = parsed.loader == GameLoader::Vanilla;
            instance
        }
    };
    instance.id = id.to_string();
    if let Some(name) = profile["name"].as_str().filter(|n| !n.trim().is_empty()) {
        instance.name = name.to_string();
    }
    instance.settings.mem_max = profile["javaArgs"]
        .as_str()
        .and_then(minecraft_launcher::max_memory_mb);
    if let Some(used) = super::parse_time(&profile["lastUsed"]) {
        instance.hints.last_played = Some(used);
    }
    Some(instance)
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
    async fn game_folders_are_relative_to_the_launcher() {
        let dir = polyio::tempdir().await.unwrap();
        let base = dir.dir_path().join("PojavLauncher");
        write(base.join("custom_instances/fo/options.txt"), "x").await;
        write(
            base.join(".minecraft/launcher_profiles.json"),
            r#"{"profiles":{
                "a":{"name":"FO","lastVersionId":"fabric-loader-0.16.10-1.21.4","gameDir":"./custom_instances/fo",
                     "javaArgs":"-Xmx2G","pojavRendererName":"opengles3"},
                "b":{"name":"Vanilla","lastVersionId":"1.21.4"}}}"#,
        )
        .await;

        // Picked at the `.minecraft` itself
        let detection = detect_at(&base.join(".minecraft")).await.unwrap().unwrap();
        assert_eq!(detection.root, base);
        assert_eq!(detection.instances.len(), 2);
        let fo = detection.instances.iter().find(|i| i.name == "FO").unwrap();
        assert_eq!(fo.game_dir, base.join("custom_instances/fo"));
        assert_eq!(fo.loader, GameLoader::Fabric);
        assert_eq!(fo.mc_version, "1.21.4");
        assert_eq!(fo.settings.mem_max, Some(2048));

        let vanilla = detection
            .instances
            .iter()
            .find(|i| i.name == "Vanilla")
            .unwrap();
        assert_eq!(vanilla.game_dir, base.join(".minecraft"));
        assert!(vanilla.hints.client_profile);
    }
}
