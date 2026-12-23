//! The FTB App keeps its data in `.ftba` (`%LOCALAPPDATA%` on Windows,
//! Application Support on macOS, the home folder on Linux) with one folder
//! per instance in `instances/` (movable through `instanceLocation` in
//! `storage/settings.json`). Each folder is the game directory and holds an
//! `instance.json`
//!
//! Sign-ins live in `storage/` (`credentials.encr`, `mc-accounts.json`),
//! outside every instance

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::ProviderId;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

/// The FTB App's own files inside an instance folder
const INSTANCE_EXCLUDE: &[&str] = &[
    "instance.json",
    "instance.json.bak",
    ".ftbapp",
    "folder.jpg",
    "version.json",
];

/// `packType` for packs installed from CurseForge; `id`/`versionId` are then
/// CurseForge's project and file ids
const CURSEFORGE_PACK: u64 = 1;

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        #[cfg(target_os = "windows")]
        roots.push(dirs.data_local_dir().join(".ftba"));
        #[cfg(target_os = "macos")]
        roots.push(dirs.data_dir().join(".ftba"));
        roots.push(dirs.home_dir().join(".ftba"));
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    instances_dir(root).is_dir() && (root.join("storage").is_dir() || root.join("bin").is_dir())
}

/// `instanceLocation` in the settings, or `instances/`
fn instances_dir(root: &Path) -> PathBuf {
    ["storage/settings.json", "bin/settings.json"]
        .iter()
        .find_map(|file| {
            let text = std::fs::read_to_string(root.join(file)).ok()?;
            let json: Value = serde_json::from_str(&text).ok()?;
            json["instanceLocation"]
                .as_str()
                .filter(|dir| !dir.trim().is_empty())
                .map(super::tidy_path)
                .filter(|dir| dir.is_dir())
        })
        .unwrap_or_else(|| root.join("instances"))
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let instances_dir = instances_dir(root);
    let categories = read_categories(&instances_dir).await;

    let mut instances = Vec::new();
    for dir in super::subfolders(&instances_dir).await {
        let Some(json) = super::read_json_file(&dir.join("instance.json")).await else {
            continue;
        };
        if let Some(instance) = read_instance(&dir, &json, &categories).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected FTB App");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::FtbApp,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_categories(instances_dir: &Path) -> HashMap<String, String> {
    let Some(Value::Array(list)) =
        super::read_json_file(&instances_dir.join("categories.json")).await
    else {
        return HashMap::new();
    };
    list.iter()
        .filter_map(|c| {
            Some((
                c["uuid"].as_str()?.to_string(),
                c["name"].as_str()?.to_string(),
            ))
        })
        .collect()
}

async fn read_instance(
    dir: &Path,
    json: &Value,
    categories: &HashMap<String, String>,
) -> Option<ExternalInstance> {
    // ATLauncher also writes `instance.json`; FTB's has these two
    json["uuid"].as_str()?;
    let mc_version = json["mcVersion"].as_str()?.to_string();
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = json["name"].as_str().unwrap_or(&folder).to_string();
    let mut instance = ExternalInstance::blank(
        ExternalLauncher::FtbApp,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    // A version id like the Minecraft Launcher's: `1.19.2-forge-43.2.14`,
    // `neoforge-21.1.72`, `fabric-loader-0.15.0-1.20.1`
    if let Some(id) = json["modLoader"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
    {
        let parsed = super::minecraft_launcher::parse_version_id(id, Some(&mc_version));
        instance.loader = parsed.loader;
        instance.loader_version = parsed.loader_version;
    }

    instance.icon = ["folder.jpg", "folder.png"]
        .iter()
        .map(|icon| dir.join(icon))
        .find(|icon| icon.is_file());
    instance.groups = json["categoryId"]
        .as_str()
        .and_then(|id| categories.get(id))
        .cloned()
        .into_iter()
        .collect();
    instance.played_secs = json["totalPlayTime"].as_u64().unwrap_or(0) / 1000;
    instance.hints.last_played = super::parse_time(&json["lastPlayed"]);
    if json["packType"].as_u64() == Some(CURSEFORGE_PACK)
        && let (Some(project_id), Some(version_id)) = (
            super::json_id(&json["id"]),
            super::json_id(&json["versionId"]),
        )
    {
        instance.linked_pack = Some(LinkedPack {
            provider: ProviderId::CurseForge,
            project_id,
            version_id,
        });
    }
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let mut settings = ExternalSettings {
        mem_max: json["memory"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: json["jvmArgs"]
            .as_str()
            .map(str::trim)
            .filter(|args| !args.is_empty())
            .map(str::to_string),
        ..ExternalSettings::default()
    };
    if json["embeddedJre"].as_bool() == Some(false)
        && let Some(java) = json["jrePath"].as_str().filter(|p| !p.is_empty())
    {
        settings.java_major = java::major_from_install(Path::new(java)).await;
    }
    instance.settings = settings;
    Some(instance)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_common::domain::GameLoader;

    async fn write(path: PathBuf, body: &str) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(path, body.as_bytes().to_vec()).await.unwrap();
    }

    #[tokio::test]
    async fn reads_instances_with_their_categories() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(root.join("storage/credentials.encr"), "secret").await;
        write(
            root.join("instances/categories.json"),
            r#"[{"uuid":"c1","name":"Tech"}]"#,
        )
        .await;
        write(
            root.join("instances/2b6e/instance.json"),
            r#"{"uuid":"2b6e","id":100,"versionId":11683,"name":"FTB StoneBlock 3","version":"1.11.2",
                "mcVersion":"1.18.2","modLoader":"1.18.2-forge-40.2.4","memory":6144,"jvmArgs":"-XX:+UseG1GC",
                "embeddedJre":true,"jrePath":null,"packType":0,"_private":false,
                "totalPlayTime":3600000,"lastPlayed":1700000000,"categoryId":"c1"}"#,
        )
        .await;
        write(
            root.join("instances/cf/instance.json"),
            r#"{"uuid":"cf","id":715572,"versionId":5458414,"name":"ATM9","mcVersion":"1.20.1",
                "modLoader":"neoforge-47.1.106","packType":1}"#,
        )
        .await;

        assert!(looks_like_root(root));
        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let atm = &detection.instances[0];
        assert_eq!(atm.loader, GameLoader::NeoForge);
        assert_eq!(
            atm.linked_pack
                .as_ref()
                .map(|p| (p.provider, p.project_id.as_str())),
            Some((ProviderId::CurseForge, "715572"))
        );

        let stoneblock = &detection.instances[1];
        assert_eq!(stoneblock.mc_version, "1.18.2");
        assert_eq!(stoneblock.loader, GameLoader::Forge);
        assert_eq!(stoneblock.loader_version.as_deref(), Some("40.2.4"));
        assert_eq!(stoneblock.played_secs, 3600);
        assert_eq!(stoneblock.hints.last_played, Some(1_700_000_000));
        assert_eq!(stoneblock.groups, ["Tech"]);
        assert!(stoneblock.linked_pack.is_none());
        assert_eq!(stoneblock.settings.mem_max, Some(6144));
    }
}
