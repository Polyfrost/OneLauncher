//! ATLauncher keeps one folder per instance in `instances/<name>/`, which
//! is also the game directory. Its `instance.json` is a Mojang version file
//! (`id` is the game version) with ATLauncher's own settings under
//! `launcher`
//!
//! ATLauncher is portable: the installer puts it in `%APPDATA%\ATLauncher`
//! on Windows, the Linux packages in `~/.local/share/atlauncher`, but the
//! zip runs from wherever it was unpacked. Sign-ins sit in
//! `configs/accounts.json`, outside every instance

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;
use oneclient_common::domain::ProviderId;

use super::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, java,
};

/// ATLauncher's files inside an instance folder
const INSTANCE_EXCLUDE: &[&str] = &["instance.json", "instance.png", "disabledmods"];

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        #[cfg(target_os = "windows")]
        roots.push(dirs.data_dir().join("ATLauncher"));
        #[cfg(target_os = "macos")]
        roots.push(dirs.data_dir().join("ATLauncher"));
        #[cfg(target_os = "linux")]
        {
            roots.push(dirs.data_dir().join("atlauncher"));
            roots.push(
                dirs.home_dir()
                    .join(".var/app/com.atlauncher.ATLauncher/data"),
            );
        }
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    instances_dir(root).is_some()
        && (root.join("configs").join("ATLauncher.json").is_file()
            || root.join("configs").join("ATLauncher.conf").is_file())
}

/// Old installs used `Instances/`, renamed on the next start
fn instances_dir(root: &Path) -> Option<PathBuf> {
    ["instances", "Instances"]
        .iter()
        .map(|name| root.join(name))
        .find(|dir| dir.is_dir())
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(instances_dir) = instances_dir(root) else {
        return Ok(None);
    };

    let mut instances = Vec::new();
    for dir in super::subfolders(&instances_dir).await {
        let Some(json) = super::read_json_file(&dir.join("instance.json")).await else {
            continue;
        };
        if let Some(instance) = read_instance(&dir, &json).await {
            instances.push(instance);
        }
    }

    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected ATLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::AtLauncher,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_instance(dir: &Path, json: &Value) -> Option<ExternalInstance> {
    let launcher = json.get("launcher")?;
    let mc_version = json["id"].as_str()?.to_string();
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = launcher["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&folder)
        .to_string();

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::AtLauncher,
        folder,
        name,
        dir.to_path_buf(),
        mc_version.clone(),
    );

    let loader = &launcher["loaderVersion"];
    if let Some(kind) = loader["type"].as_str() {
        match super::loader_named(kind) {
            Some(found) => {
                instance.loader = found;
                instance.loader_version = loader["version"]
                    .as_str()
                    .map(|v| super::strip_mc_prefix(v, &mc_version));
            }
            None if kind.eq_ignore_ascii_case("LegacyFabric") => {
                instance.unsupported_loader = Some("Legacy Fabric".to_string());
            }
            None => instance.unsupported_loader = Some(kind.to_string()),
        }
    }

    instance.icon = Some(dir.join("instance.png")).filter(|icon| icon.is_file());
    instance.notes = launcher["description"]
        .as_str()
        .filter(|notes| !notes.trim().is_empty())
        .map(str::to_string);
    instance.hints.last_played = super::parse_time(&launcher["lastPlayed"]);
    instance.linked_pack = linked_pack(launcher);
    instance.layout.exclude = INSTANCE_EXCLUDE.iter().map(|s| (*s).to_string()).collect();

    let mut settings = ExternalSettings {
        mem_max: launcher["maximumMemory"]
            .as_u64()
            .and_then(|mb| u32::try_from(mb).ok())
            .filter(|mb| *mb >= 512),
        jvm_args: launcher["javaArguments"]
            .as_str()
            .map(str::trim)
            .filter(|args| !args.is_empty())
            .map(str::to_string),
        ..ExternalSettings::default()
    };
    if let Some(java_home) = launcher["javaPath"].as_str().filter(|p| !p.is_empty()) {
        settings.java_major = java::major_from_install(Path::new(java_home)).await;
    }
    if launcher["enableCommands"].as_bool() == Some(true) {
        let hook = |key: &str| {
            launcher[key]
                .as_str()
                .map(str::trim)
                .filter(|cmd| !cmd.is_empty() && !cmd.contains('%'))
                .map(str::to_string)
        };
        settings.hook_pre = hook("preLaunchCommand");
        settings.hook_wrapper = hook("wrapperCommand");
        settings.hook_post = hook("postExitCommand");
    }
    instance.settings = settings;

    Some(instance)
}

fn linked_pack(launcher: &Value) -> Option<LinkedPack> {
    if let (Some(project_id), Some(version_id)) = (
        super::json_id(&launcher["modrinthProject"]["id"]),
        super::json_id(&launcher["modrinthVersion"]["id"]),
    ) {
        return Some(LinkedPack {
            provider: ProviderId::Modrinth,
            project_id,
            version_id,
        });
    }
    if let (Some(project_id), Some(version_id)) = (
        super::json_id(&launcher["curseForgeProject"]["id"]),
        super::json_id(&launcher["curseForgeFile"]["id"]),
    ) {
        return Some(LinkedPack {
            provider: ProviderId::CurseForge,
            project_id,
            version_id,
        });
    }
    None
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
    async fn reads_instances_and_their_pack_links() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(root.join("configs/ATLauncher.json"), "{}").await;
        write(root.join("configs/accounts.json"), "[]").await;
        write(
            root.join("instances/AllTheMods9/instance.json"),
            r#"{"id":"1.20.1","javaVersion":{"component":"java-runtime-gamma","majorVersion":17},
                "uuid":"6f0c","mainClass":"x","libraries":[],
                "launcher":{"name":"ATM9","pack":"All the Mods 9","version":"0.2.44","description":"",
                  "loaderVersion":{"version":"47.2.0","rawVersion":"1.20.1-47.2.0","recommended":false,"type":"Forge"},
                  "maximumMemory":8192,"javaArguments":"-XX:+UseG1GC",
                  "curseForgeProject":{"id":715572,"slug":"all-the-mods-9"},"curseForgeFile":{"id":5458414},
                  "lastPlayed":1716900000000,"numPlays":12,"vanillaInstance":false,"mods":[]}}"#,
        )
        .await;
        write(root.join("instances/AllTheMods9/instance.png"), "png").await;
        write(
            root.join("instances/Legacy/instance.json"),
            r#"{"id":"1.8.9","launcher":{"name":"Legacy","loaderVersion":{"version":"0.15.0","type":"LegacyFabric"}}}"#,
        )
        .await;

        assert!(looks_like_root(root));
        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);

        let atm = &detection.instances[0];
        assert_eq!(atm.name, "ATM9");
        assert_eq!(atm.mc_version, "1.20.1");
        assert_eq!(atm.loader, GameLoader::Forge);
        assert_eq!(atm.loader_version.as_deref(), Some("47.2.0"));
        assert_eq!(atm.game_dir, root.join("instances/AllTheMods9"));
        assert_eq!(atm.settings.mem_max, Some(8192));
        assert_eq!(atm.settings.jvm_args.as_deref(), Some("-XX:+UseG1GC"));
        assert_eq!(atm.hints.last_played, Some(1_716_900_000));
        assert!(atm.icon.is_some());
        assert_eq!(
            atm.linked_pack,
            Some(LinkedPack {
                provider: ProviderId::CurseForge,
                project_id: "715572".into(),
                version_id: "5458414".into(),
            })
        );

        assert_eq!(
            detection.instances[1].unsupported_loader.as_deref(),
            Some("Legacy Fabric")
        );
    }
}
