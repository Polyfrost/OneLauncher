//! Polymerium (built on Trident) keeps one folder per instance in
//! `Trident/instances/<key>/` (`%LOCALAPPDATA%` on Windows, the XDG data
//! folder on Linux, `dev.dearain.trident` in Application Support on macOS;
//! `~/.trident` before 1.10 or when `TRIDENT_HOME` / `~/.trident.home`
//! points elsewhere)
//!
//! `profile.json` names the game version, the loader (`net.fabricmc:0.16.10`)
//! and a linked modpack; the game runs in `build/`, whose mods link into
//! Trident's shared package cache. Sign-ins live in Polymerium's own
//! database, outside every instance

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const PROFILE: &str = "profile.json";
const BUILD_DIR: &str = "build";
const ICON_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = super::env_dir("TRIDENT_HOME") {
        roots.push(home);
    }
    if let Some(dirs) = directories::BaseDirs::new() {
        let home = dirs.home_dir();
        if let Ok(text) = std::fs::read_to_string(home.join(".trident.home"))
            && let Some(line) = text.lines().next()
        {
            roots.push(super::tidy_path(line));
        }
        roots.push(home.join(".trident"));
        #[cfg(target_os = "windows")]
        roots.push(dirs.data_local_dir().join("Trident"));
        #[cfg(target_os = "macos")]
        roots.push(dirs.data_dir().join("dev.dearain.trident"));
        #[cfg(target_os = "linux")]
        roots.push(dirs.data_dir().join("trident"));
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    std::fs::read_dir(root.join("instances")).is_ok_and(|mut entries| {
        entries.any(|entry| entry.is_ok_and(|e| e.path().join(PROFILE).is_file()))
    })
}

/// Old profiles were written in PascalCase; keys are matched ignoring case
fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value
        .as_object()
        .and_then(|map| {
            map.get(key).or_else(|| {
                map.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v)
            })
        })
        .unwrap_or(&Value::Null)
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let mut instances = Vec::new();
    for dir in super::subfolders(&root.join("instances")).await {
        let Some(json) = super::read_json_file(&dir.join(PROFILE)).await else {
            continue;
        };
        if let Some(instance) = read_instance(&dir, &json).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected Polymerium");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Polymerium,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    let setup = get(json, "setup");
    let mc_version = get(setup, "version").as_str()?.to_string();
    let key = dir.file_name()?.to_string_lossy().into_owned();
    let name = get(json, "name")
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&key)
        .to_string();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::Polymerium,
        key,
        name,
        dir.join(BUILD_DIR),
        mc_version.clone(),
    );

    // A "lurl": `<loader id>:<version>`
    if let Some(lurl) = get(setup, "loader").as_str().filter(|l| !l.is_empty()) {
        let (id, version) = lurl.split_once(':').unwrap_or((lurl, ""));
        let loader = match id {
            "net.fabricmc" => Some(GameLoader::Fabric),
            "org.quiltmc" => Some(GameLoader::Quilt),
            "net.minecraftforge" => Some(GameLoader::Forge),
            "net.neoforged" => Some(GameLoader::NeoForge),
            _ => None,
        };
        match loader {
            Some(loader) => {
                instance.loader = loader;
                instance.loader_version =
                    Some(super::strip_mc_prefix(version, &mc_version)).filter(|v| !v.is_empty());
            }
            None => instance.unsupported_loader = Some(id.to_string()),
        }
    }

    instance.icon = ICON_EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("icon.{ext}")))
        .find(|icon| icon.is_file());
    instance.linked_pack = get(setup, "source").as_str().and_then(linked_pack);

    let overrides = get(json, "overrides");
    let number = |key: &str| {
        overrides[key]
            .as_u64()
            .or_else(|| overrides[key].as_str()?.parse().ok())
            .and_then(|n| u32::try_from(n).ok())
    };
    let resolution = match (number("window.width"), number("window.height")) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    };
    let mut settings = ExternalSettings {
        mem_max: number("java.max_memory").filter(|mb| *mb >= 512),
        jvm_args: overrides["java.additional_arguments"]
            .as_str()
            .map(str::trim)
            .filter(|args| !args.is_empty())
            .map(str::to_string),
        resolution,
        ..ExternalSettings::default()
    };
    if let Some(java) = overrides["java.home"].as_str().filter(|p| !p.is_empty()) {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
    Some(instance)
}

/// `modpack://pref/modrinth/<project>@<version>`,
/// `modpack://pref/curseforge/<project>@<file>`
fn linked_pack(source: &str) -> Option<LinkedPack> {
    let rest = source.strip_prefix("modpack://pref/")?;
    let (repository, ids) = rest.split_once('/')?;
    let (project_id, version_id) = ids.split_once('@')?;
    let provider = match repository {
        "modrinth" => ProviderId::Modrinth,
        "curseforge" => ProviderId::CurseForge,
        _ => return None,
    };
    Some(LinkedPack {
        provider,
        project_id: project_id.to_string(),
        version_id: version_id.to_string(),
    })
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
    async fn reads_profiles_in_either_case() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(
            root.join("instances/cherry/profile.json"),
            r#"{"format":1,"name":"Cherry Picks","setup":{"source":"modpack://pref/modrinth/1KVo5zza@xYz",
                "sourceOrders":[],"version":"1.21.1","loader":"net.neoforged:21.1.77",
                "packages":[{"pref":"pref://modrinth/AANobbMI@tFw0iWAk","enabled":true,"source":null,"tags":[]}],"rules":[]},
                "overrides":{"java.max_memory":8192,"java.additional_arguments":"-XX:+UseZGC"}}"#,
        )
        .await;
        write(root.join("instances/cherry/icon.png"), "png").await;
        write(
            root.join("instances/old/profile.json"),
            r#"{"Name":"Old","Setup":{"Version":"1.20.1","Loader":"net.fabricmc:0.15.7"}}"#,
        )
        .await;

        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let cherry = &detection.instances[0];
        assert_eq!(cherry.loader, GameLoader::NeoForge);
        assert_eq!(cherry.loader_version.as_deref(), Some("21.1.77"));
        assert_eq!(cherry.game_dir, root.join("instances/cherry/build"));
        assert_eq!(cherry.settings.mem_max, Some(8192));
        assert!(cherry.icon.is_some());
        assert_eq!(
            cherry.linked_pack,
            Some(LinkedPack {
                provider: ProviderId::Modrinth,
                project_id: "1KVo5zza".into(),
                version_id: "xYz".into(),
            })
        );

        let old = &detection.instances[1];
        assert_eq!(old.mc_version, "1.20.1");
        assert_eq!(old.loader, GameLoader::Fabric);
    }
}
