//! X Minecraft Launcher keeps its settings in `xmcl/` (Electron's
//! `appData`) and its game data in the folder named by the plain-text file
//! `xmcl/root` (`~/.minecraftx` by default). Every instance is a folder in
//! `<root>/instances/` with an `instance.json`; instances kept elsewhere
//! are listed by path in `instances.json`, along with the groups
//!
//! Sign-ins (`user.json`, `secret/`) stay in `xmcl/`, outside every instance

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::{GameLoader, ProviderId};

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

const APP_DIR: &str = "xmcl";
const INSTANCE_FILE: &str = "instance.json";
const ICON_EXTENSIONS: &[&str] = &["png", "gif", "ico", "jpg", "webp"];

/// XMCL's own files inside an instance folder
const INSTANCE_EXCLUDE: &[&str] = &[INSTANCE_FILE, "icon.*", "server.json"];

fn app_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "linux")]
    let dir = dirs.config_dir().join(APP_DIR);
    #[cfg(not(target_os = "linux"))]
    let dir = dirs.data_dir().join(APP_DIR);
    Some(dir)
}

/// The game data folder XMCL is set to use
fn configured_root() -> Option<PathBuf> {
    let app = app_dir()?;
    let root = std::fs::read_to_string(app.join("root"))
        .ok()
        .map(|text| super::tidy_path(&text))
        .filter(|dir| dir.is_dir())
        .unwrap_or(app);
    Some(root)
}

pub fn default_root() -> Option<PathBuf> {
    configured_root().filter(|root| looks_like_root(root))
}

fn is_instance(dir: &Path) -> bool {
    // ATLauncher and the FTB App also write `instance.json`; XMCL's alone
    // has `runtime`
    std::fs::read_to_string(dir.join(INSTANCE_FILE))
        .is_ok_and(|text| text.contains("\"runtime\""))
}

pub fn looks_like_root(root: &Path) -> bool {
    let own = std::fs::read_dir(root.join("instances"))
        .is_ok_and(|mut entries| entries.any(|entry| entry.is_ok_and(|e| is_instance(&e.path()))));
    // Every instance can be kept elsewhere. The app folder's list only speaks
    // for the root XMCL uses, not for any folder the player points at
    own || lists_instance(root)
        || listing_dir_of_app(root).is_some_and(|app| lists_instance(&app))
}

/// The app folder, when `root` is the one XMCL uses
fn listing_dir_of_app(root: &Path) -> Option<PathBuf> {
    configured_root().filter(|used| super::same_folder(used, root))?;
    app_dir()
}

/// Whether the `instances.json` in `dir` names an instance that is there
fn lists_instance(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("instances.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|listing| {
            listing["instances"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|path| is_instance(&super::tidy_path(path)))
        })
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }

    // Newer builds keep the list in the app folder, older ones in the root
    let mut listing = Value::Null;
    for dir in listing_dir_of_app(root)
        .into_iter()
        .chain([root.to_path_buf()])
    {
        if let Some(json) = super::read_json_file(&dir.join("instances.json")).await {
            listing = json;
            break;
        }
    }

    let mut dirs = super::subfolders(&root.join("instances")).await;
    for path in listing["instances"].as_array().into_iter().flatten() {
        if let Some(path) = path.as_str().map(super::tidy_path)
            && path.is_dir()
            && !dirs.iter().any(|known| super::same_folder(known, &path))
        {
            dirs.push(path);
        }
    }

    let mut groups: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for group in listing["groups"].as_array().into_iter().flatten() {
        let Some(name) = group["name"].as_str() else {
            continue;
        };
        for path in group["instances"].as_array().into_iter().flatten() {
            if let Some(path) = path.as_str() {
                groups
                    .entry(super::tidy_path(path))
                    .or_default()
                    .push(name.to_string());
            }
        }
    }

    let mut instances = Vec::new();
    for dir in dirs {
        let Some(json) = super::read_json_file(&dir.join(INSTANCE_FILE)).await else {
            continue;
        };
        if let Some(mut instance) = read_instance(&dir, &json).await {
            instance.groups = groups.get(&dir).cloned().unwrap_or_default();
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected X Minecraft Launcher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Xmcl,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    if json["edition"].as_str() == Some("bedrock") {
        return None;
    }
    let runtime = &json["runtime"];
    let present = |key: &str| {
        runtime[key]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let mc_version = present("minecraft")?;
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = json["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&folder)
        .to_string();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::Xmcl,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    if let Some((loader, version)) = [
        ("neoForged", GameLoader::NeoForge),
        ("forge", GameLoader::Forge),
        ("quiltLoader", GameLoader::Quilt),
        ("fabricLoader", GameLoader::Fabric),
    ]
    .into_iter()
    .find_map(|(key, loader)| present(key).map(|v| (loader, v)))
    {
        instance.loader = loader;
        instance.loader_version = Some(super::strip_mc_prefix(&version, &mc_version));
    }
    if present("labyMod").is_some() {
        instance.skipped_parts.push("LabyMod".to_string());
    }
    if present("optifine").is_some() {
        instance.skipped_parts.push("OptiFine".to_string());
    }

    instance.icon = ICON_EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("icon.{ext}")))
        .find(|icon| icon.is_file());
    instance.notes = json["description"]
        .as_str()
        .filter(|notes| !notes.trim().is_empty())
        .map(str::to_string);
    instance.played_secs = json["playtime"].as_u64().unwrap_or(0) / 1000;
    instance.hints.last_played = super::parse_time(&json["lastPlayedDate"]);
    instance.linked_pack = linked_pack(&json["upstream"]);
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let vm_options: Vec<&str> = json["vmOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut settings = ExternalSettings {
        // `"auto"` and `false` leave the numbers unused
        mem_max: (json["assignMemory"].as_bool() == Some(true))
            .then(|| json["maxMemory"].as_u64())
            .flatten()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: Some(vm_options.join(" ")).filter(|args| !args.trim().is_empty()),
        env: json["env"]
            .as_object()
            .map(|env| {
                env.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default(),
        ..ExternalSettings::default()
    };
    if let Some(java) = json["java"].as_str().filter(|p| !p.is_empty()) {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
    Some(instance)
}

fn linked_pack(upstream: &Value) -> Option<LinkedPack> {
    match upstream["type"].as_str()? {
        "modrinth-modpack" => Some(LinkedPack {
            provider: ProviderId::Modrinth,
            project_id: super::json_id(&upstream["projectId"])?,
            version_id: super::json_id(&upstream["versionId"])?,
        }),
        "curseforge-modpack" => Some(LinkedPack {
            provider: ProviderId::CurseForge,
            project_id: super::json_id(&upstream["modId"])?,
            version_id: super::json_id(&upstream["fileId"])?,
        }),
        _ => None,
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
    async fn a_root_whose_instances_all_live_elsewhere_is_read() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".minecraftx");
        let away = dir.dir_path().join("drive/Away");
        let listing = serde_json::json!({ "instances": [away.to_string_lossy()] });
        write(root.join("instances.json"), &listing.to_string()).await;
        assert!(!looks_like_root(&root));
        write(
            away.join("instance.json"),
            r#"{"name":"Away","runtime":{"minecraft":"1.21.4"}}"#,
        )
        .await;
        assert!(looks_like_root(&root));
        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 1);
        assert_eq!(detection.instances[0].name, "Away");
    }

    #[tokio::test]
    async fn reads_instances_and_their_upstream() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".minecraftx");
        write(
            root.join("instances/FO/instance.json"),
            r#"{"name":"Fabulously Optimized","runtime":{"minecraft":"1.21.4","forge":"","neoForged":"",
                "fabricLoader":"0.16.10","quiltLoader":"","optifine":"","labyMod":""},
                "java":"","assignMemory":true,"minMemory":1024,"maxMemory":4096,
                "vmOptions":["-XX:+UseG1GC"],"mcOptions":[],"icon":"http://launcher/media?path=x",
                "upstream":{"type":"modrinth-modpack","projectId":"1KVo5zza","versionId":"abc123"},
                "lastPlayedDate":1764000000000,"lastAccessDate":1764000000000,"playtime":3600000}"#,
        )
        .await;
        write(root.join("instances/FO/icon.png"), "png").await;
        write(
            root.join("instances/Auto/instance.json"),
            r#"{"name":"","runtime":{"minecraft":"1.20.1","forge":"47.2.0"},
                "assignMemory":"auto","maxMemory":8192,
                "upstream":{"type":"curseforge-modpack","modId":715572,"fileId":5458414}}"#,
        )
        .await;
        // ATLauncher's instance.json is not XMCL's
        let other = dir.dir_path().join("atl");
        write(
            other.join("instances/x/instance.json"),
            r#"{"id":"1.20.1","launcher":{}}"#,
        )
        .await;
        assert!(!looks_like_root(&other));

        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let auto = &detection.instances[0];
        assert_eq!(auto.name, "Auto");
        assert_eq!(auto.loader, GameLoader::Forge);
        assert_eq!(auto.settings.mem_max, None);
        assert_eq!(
            auto.linked_pack
                .as_ref()
                .map(|p| (p.provider, p.project_id.as_str())),
            Some((ProviderId::CurseForge, "715572"))
        );

        let fo = &detection.instances[1];
        assert_eq!(fo.loader, GameLoader::Fabric);
        assert_eq!(fo.loader_version.as_deref(), Some("0.16.10"));
        assert_eq!(fo.settings.mem_max, Some(4096));
        assert_eq!(fo.settings.jvm_args.as_deref(), Some("-XX:+UseG1GC"));
        assert_eq!(fo.played_secs, 3600);
        assert_eq!(fo.hints.last_played, Some(1_764_000_000));
        assert!(fo.icon.is_some());
    }
}
