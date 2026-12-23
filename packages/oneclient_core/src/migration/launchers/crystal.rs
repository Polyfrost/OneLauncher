//! Crystal Launcher keeps every instance in `Crystal-Launcher/instances/`
//! (`%APPDATA%` on Windows; `~/Crystal-Launcher` or the folder named in
//! `~/.crystalinst` on Linux), each with its own `.minecraft` and an
//! `instance.xml` describing it
//!
//! Crystal is closed source. Folder names follow `Vanilla_<version>`,
//! `of_<version>` (OptiFine), `u.<name>` (packs the player made) or the
//! pack's name; the player's packs also carry `packName.flag` (the display
//! name), `packIcon.png` and loader marker files (`.fmlversion`,
//! `.fbcmlversion`, `.quiltversion`, `.nfmlversion`). The XML is read
//! leniently since only its key names are known. Sign-ins (`config.prop`,
//! `userinfo.xml`, `secure.xml`) sit in the root, outside every instance

use std::path::{Path, PathBuf};

use crate::LauncherResult;
use oneclient_common::domain::GameLoader;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, version_json};

const INSTANCE_XML: &str = "instance.xml";
const GAME_DIR: &str = ".minecraft";

/// Loader marker files and the loader each stands for
const MARKERS: &[(&str, GameLoader)] = &[
    (".nfmlversion", GameLoader::NeoForge),
    (".fmlversion", GameLoader::Forge),
    (".quiltversion", GameLoader::Quilt),
    (".fbcmlversion", GameLoader::Fabric),
];

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        roots.push(dirs.data_dir().join("Crystal-Launcher"));
        let home = dirs.home_dir();
        if let Ok(text) = std::fs::read_to_string(home.join(".crystalinst")) {
            roots.push(super::tidy_path(&text));
        }
        roots.push(home.join("Crystal-Launcher"));
    }
    roots.retain(|root| looks_like_root(root));
    roots
}

pub fn looks_like_root(root: &Path) -> bool {
    std::fs::read_dir(root.join("instances")).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry.is_ok_and(|e| {
                e.path().join(GAME_DIR).is_dir()
                    && (e.path().join(INSTANCE_XML).is_file() || root.join("config.prop").is_file())
            })
        })
    })
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let mut instances = Vec::new();
    for dir in super::subfolders(&root.join("instances")).await {
        if let Some(instance) = read_instance(&dir).await {
            instances.push(instance);
        }
    }
    instances.sort_by_key(|instance| instance.name.to_lowercase());
    tracing::info!(instances = instances.len(), "detected Crystal Launcher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Crystal,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

/// `<key>value</key>` or `key="value"`, whichever the file uses
fn xml_value(xml: &str, key: &str) -> Option<String> {
    let element = xml
        .split_once(&format!("<{key}>"))
        .and_then(|(_, rest)| rest.split_once(&format!("</{key}>")))
        .map(|(value, _)| value);
    let attribute = || {
        xml.split_once(&format!("{key}=\""))
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(value, _)| value)
    };
    element
        .or_else(attribute)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && !v.contains('<'))
}

/// The version inside a loader's element: `<forge install="true"
/// version="47.2.0"/>` or `<forge><version>47.2.0</version></forge>`
fn xml_loader(xml: &str, tag: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}"))?;
    let rest = &xml[start..];
    let end = rest
        .find(&format!("</{tag}>"))
        .or_else(|| rest.find("/>").map(|at| at + 2))?;
    let element = &rest[..end];
    if element.contains("install=\"false\"") || element.contains("<install>false</install>") {
        return None;
    }
    xml_value(element, "version")
}

async fn read_instance(dir: &Path) -> Option<ExternalInstance> {
    let game_dir = dir.join(GAME_DIR);
    if !game_dir.is_dir() {
        return None;
    }
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let xml = polyio::read_to_string(dir.join(INSTANCE_XML))
        .await
        .unwrap_or_default();

    let from_folder = folder
        .strip_prefix("Vanilla_")
        .or_else(|| folder.strip_prefix("of_"))
        .filter(|v| version_json::looks_like_game_version(v))
        .map(str::to_string);
    let mc_version = xml_value(&xml, "mcversion")
        .filter(|v| version_json::looks_like_game_version(v))
        .or(from_folder)
        .or_else(|| version_json::game_version_in_id(&folder))?;

    let flag = polyio::read_to_string(dir.join("packName.flag"))
        .await
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let name = flag.or_else(|| xml_value(&xml, "name")).unwrap_or_else(|| {
        folder
            .strip_prefix("u.")
            .unwrap_or(&folder)
            .replace('_', " ")
    });

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::Crystal,
        folder.clone(),
        name,
        game_dir,
        mc_version.clone(),
    );

    let mut loader = None;
    for (marker, kind) in MARKERS {
        for place in [dir.to_path_buf(), dir.join(GAME_DIR)] {
            if let Ok(text) = polyio::read_to_string(place.join(marker)).await {
                let version = text.trim().to_string();
                loader = Some((*kind, Some(version).filter(|v| !v.is_empty())));
                break;
            }
        }
        if loader.is_some() {
            break;
        }
    }
    if loader.is_none() {
        loader = [
            ("neoforge", GameLoader::NeoForge),
            ("forge", GameLoader::Forge),
            ("quilt", GameLoader::Quilt),
            ("fabric", GameLoader::Fabric),
        ]
        .into_iter()
        .find_map(|(tag, kind)| xml_loader(&xml, tag).map(|v| (kind, Some(v))));
    }
    if let Some((kind, version)) = loader {
        instance.loader = kind;
        instance.loader_version = version.map(|v| super::strip_mc_prefix(&v, &mc_version));
    }
    if folder.starts_with("of_") {
        instance.skipped_parts.push("OptiFine".to_string());
    }
    instance.icon = Some(dir.join("packIcon.png")).filter(|icon| icon.is_file());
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

    #[test]
    fn xml_reads_elements_and_attributes() {
        let xml = r#"<instance mcversion="1.20.1"><name>Pack</name>
            <forge install="true" version="47.2.0"/><fabric install="false" version="0.15"/></instance>"#;
        assert_eq!(xml_value(xml, "mcversion").as_deref(), Some("1.20.1"));
        assert_eq!(xml_value(xml, "name").as_deref(), Some("Pack"));
        assert_eq!(xml_loader(xml, "forge").as_deref(), Some("47.2.0"));
        assert_eq!(xml_loader(xml, "fabric"), None);
    }

    #[tokio::test]
    async fn reads_instances_by_folder_and_marker() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(root.join("config.prop"), "crystal.accounts=secret").await;
        write(
            root.join("instances/Vanilla_1.21.4/.minecraft/options.txt"),
            "x",
        )
        .await;
        write(root.join("instances/of_1.19.4/.minecraft/options.txt"), "x").await;
        write(
            root.join("instances/u.Moje_Paczki/.minecraft/mods/a.jar"),
            "x",
        )
        .await;
        write(
            root.join("instances/u.Moje_Paczki/packName.flag"),
            "Moje Paczki",
        )
        .await;
        write(
            root.join("instances/u.Moje_Paczki/.fbcmlversion"),
            "0.16.10",
        )
        .await;
        write(
            root.join("instances/u.Moje_Paczki/instance.xml"),
            "<instance><mcversion>1.21.1</mcversion></instance>",
        )
        .await;
        write(root.join("instances/u.Moje_Paczki/packIcon.png"), "png").await;

        assert!(looks_like_root(root));
        let detection = detect_at(root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 3);

        let pack = detection
            .instances
            .iter()
            .find(|i| i.name == "Moje Paczki")
            .unwrap();
        assert_eq!(pack.mc_version, "1.21.1");
        assert_eq!(pack.loader, GameLoader::Fabric);
        assert_eq!(pack.loader_version.as_deref(), Some("0.16.10"));
        assert_eq!(
            pack.game_dir,
            root.join("instances/u.Moje_Paczki/.minecraft")
        );
        assert!(pack.icon.is_some());

        let optifine = detection
            .instances
            .iter()
            .find(|i| i.id == "of_1.19.4")
            .unwrap();
        assert_eq!(optifine.mc_version, "1.19.4");
        assert_eq!(optifine.skipped_parts, ["OptiFine"]);
    }
}
