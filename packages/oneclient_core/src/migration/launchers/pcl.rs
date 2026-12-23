//! PCL (Plain Craft Launcher 2, and its Community Edition) and BakaXL, two
//! portable launchers that run the versions of a `.minecraft` next to
//! their executable, usually each version isolated in `versions/<id>/`
//!
//! PCL keeps per-version settings in `versions/<id>/PCL/Setup.ini`
//! (`Key:Value` lines) or, in the Community Edition, `PCL/config.v1.yml`;
//! the game folders it knows are listed in the registry
//! (`HKCU\Software\PCL`, `LaunchFolders`: `Name>Path\|...`) or in
//! `%APPDATA%\PCLCE\config.v1.json`. Its custom memory is a slider position,
//! not megabytes. Sign-ins live in the registry and the CE config, never in
//! a game folder
//!
//! BakaXL is closed source: its `BakaXL/` folder sits next to `.minecraft`,
//! whose versions run isolated unless the version folder holds no game

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::LauncherResult;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, version_json};

const PCL_DIR: &str = "PCL";
const SETUP_FILES: &[&str] = &["Setup.ini", "setup.ini", "config.v1.yml"];
const BAKAXL_DIR: &str = "BakaXL";

/// `Key:Value` (Setup.ini) and `Key: Value` (YAML) alike; quotes dropped
fn parse_setup(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty() || key.starts_with('#') || key.contains(' ') {
                return None;
            }
            let value = value.trim().trim_matches(['"', '\'']);
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

async fn read_setup(dir: &Path) -> HashMap<String, String> {
    for file in SETUP_FILES {
        if let Ok(text) = polyio::read_to_string(dir.join(file)).await {
            return parse_setup(&text);
        }
    }
    HashMap::new()
}

/// `Name>Path\|Name2>Path2\` into the paths
fn launch_folders(list: &str) -> Vec<PathBuf> {
    list.split('|')
        .filter_map(|entry| {
            let path = entry.split_once('>').map_or(entry, |(_, path)| path);
            Some(super::tidy_path(path)).filter(|p| !p.as_os_str().is_empty())
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn registry_folders() -> Vec<PathBuf> {
    ["Software\\PCL", "Software\\PCLDebug"]
        .iter()
        .filter_map(|path| windows_registry::CURRENT_USER.open(path).ok())
        .filter_map(|key| key.get_string("LaunchFolders").ok())
        .flat_map(|list| launch_folders(&list))
        .collect()
}

#[cfg(not(target_os = "windows"))]
fn registry_folders() -> Vec<PathBuf> {
    Vec::new()
}

fn community_folders() -> Vec<PathBuf> {
    let Some(dirs) = directories::BaseDirs::new() else {
        return Vec::new();
    };
    [
        dirs.data_dir().join("PCLCE").join("config.v1.json"),
        dirs.data_dir().join(".PCLCE").join("Config.json"),
    ]
    .iter()
    .filter_map(|file| std::fs::read_to_string(file).ok())
    .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    .filter_map(|json| json["LaunchFolders"].as_str().map(launch_folders))
    .flatten()
    .collect()
}

/// PCL writes its own folder into each version it ran
fn has_pcl_versions(game_dir: &Path) -> bool {
    std::fs::read_dir(game_dir.join("versions")).is_ok_and(|mut entries| {
        entries.any(|entry| entry.is_ok_and(|e| e.path().join(PCL_DIR).is_dir()))
    })
}

pub fn default_roots() -> Vec<PathBuf> {
    let mut candidates = registry_folders();
    candidates.extend(community_folders());
    candidates.extend(super::super::vanilla::old_root());
    let mut roots: Vec<PathBuf> = Vec::new();
    for dir in candidates {
        if has_pcl_versions(&dir) && !roots.iter().any(|known| super::same_folder(known, &dir)) {
            roots.push(dir);
        }
    }
    roots
}

/// The launcher's folder (`PCL/` next to `.minecraft`) or a game folder
pub fn looks_like_root(root: &Path) -> bool {
    root.join(PCL_DIR).join("Setup.ini").is_file()
        || root.join(PCL_DIR).join("config.v1.yml").is_file()
        || has_pcl_versions(root)
        || has_pcl_versions(&root.join(".minecraft"))
}

pub fn looks_like_bakaxl_root(root: &Path) -> bool {
    let beside = |dir: &Path| dir.join(BAKAXL_DIR).is_dir() || dir.join("BakaXL.exe").is_file();
    (beside(root) && root.join(".minecraft").join("versions").is_dir())
        || (root.join("versions").is_dir() && root.parent().is_some_and(beside))
}

fn game_dir_of(root: &Path) -> PathBuf {
    if root.join("versions").is_dir() {
        root.to_path_buf()
    } else {
        root.join(".minecraft")
    }
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let mut game_dirs = vec![game_dir_of(root)];
    // The folder picked last in the launcher, `$` meaning beside it
    let global = read_setup(&root.join(PCL_DIR)).await;
    if let Some(selected) = global.get("LaunchFolderSelect").filter(|s| !s.is_empty()) {
        let dir = match selected.strip_prefix('$') {
            Some(relative) => root.join(super::tidy_path(relative)),
            None => super::tidy_path(selected),
        };
        if dir.join("versions").is_dir() && !game_dirs.iter().any(|d| super::same_folder(d, &dir)) {
            game_dirs.push(dir);
        }
    }
    let instances = read_game_dirs(ExternalLauncher::Pcl, &game_dirs).await;
    tracing::info!(instances = instances.len(), "detected PCL");
    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Pcl,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

#[tracing::instrument]
pub async fn detect_bakaxl_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_bakaxl_root(root) {
        return Ok(None);
    }
    let instances = read_game_dirs(ExternalLauncher::BakaXl, &[game_dir_of(root)]).await;
    tracing::info!(instances = instances.len(), "detected BakaXL");
    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::BakaXl,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

async fn read_game_dirs(
    launcher: ExternalLauncher,
    game_dirs: &[PathBuf],
) -> Vec<ExternalInstance> {
    let mut instances = Vec::new();
    for game_dir in game_dirs {
        let versions_dir = game_dir.join("versions");
        for id in version_json::list_versions(&versions_dir).await {
            if let Some(instance) = read_version(launcher, game_dir, &id).await {
                instances.push(instance);
            }
        }
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    instances
}

async fn read_version(
    launcher: ExternalLauncher,
    game_dir: &Path,
    id: &str,
) -> Option<ExternalInstance> {
    let versions_dir = game_dir.join("versions");
    let version_dir = versions_dir.join(id);
    let setup = read_setup(&version_dir.join(PCL_DIR)).await;
    let get = |key: &str| setup.get(key).map(String::as_str).filter(|v| !v.is_empty());

    let isolated = match get("VersionArgumentIndieV2") {
        Some(v) if v.eq_ignore_ascii_case("true") => true,
        Some(v) if v.eq_ignore_ascii_case("false") => false,
        _ => match get("VersionArgumentIndie") {
            Some("1") => true,
            Some("2") => false,
            _ => version_json::holds_game(&version_dir),
        },
    };
    let run_dir = if isolated {
        version_dir.clone()
    } else {
        game_dir.to_path_buf()
    };
    let mut instance = version_json::version_instance(launcher, &versions_dir, id, run_dir).await?;
    if isolated {
        instance.layout.exclude = version_json::version_files(id);
    }
    if get("VersionRamType") == Some("1") {
        instance.settings.mem_max = get("VersionRamCustom")
            .and_then(|v| v.parse::<f64>().ok())
            .map(slider_mb)
            .filter(|mb| *mb >= 512);
    }
    instance.settings.jvm_args = get("VersionAdvanceJvm").map(str::to_string);
    instance.icon = ["Logo.png", "logo.png"]
        .iter()
        .map(|icon| version_dir.join(PCL_DIR).join(icon))
        .find(|icon| icon.is_file());
    Some(instance)
}

/// PCL's memory slider position in megabytes: tenths of a gigabyte up to
/// 1.5 GB, halves up to 8 GB, whole gigabytes up to 16, then twos
fn slider_mb(position: f64) -> u32 {
    let gb = if position <= 12. {
        position * 0.1 + 0.3
    } else if position <= 25. {
        (position - 12.) * 0.5 + 1.5
    } else if position <= 33. {
        (position - 25.) + 8.
    } else {
        (position - 33.) * 2. + 16.
    };
    (gb * 1024.).round() as u32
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

    #[test]
    fn slider_positions_become_megabytes() {
        assert_eq!(slider_mb(12.), 1536);
        assert_eq!(slider_mb(25.), 8192);
        assert_eq!(slider_mb(29.), 12288);
        assert_eq!(slider_mb(35.), 20480);
        assert_eq!(
            launch_folders("Main>D:\\Games\\.minecraft\\|Other>E:\\mc\\"),
            vec![
                super::super::tidy_path("D:\\Games\\.minecraft"),
                super::super::tidy_path("E:\\mc")
            ]
        );
    }

    #[tokio::test]
    async fn pcl_reads_isolated_versions() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join("PCL2");
        let mc = root.join(".minecraft");
        write(
            root.join("PCL/Setup.ini"),
            "LaunchFolderSelect:$.minecraft\\\r\n",
        )
        .await;
        write(
            mc.join("versions/1.20.1-Fabric 0.15.7/1.20.1-Fabric 0.15.7.json"),
            r#"{"id":"1.20.1-Fabric 0.15.7","inheritsFrom":"1.20.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.15.7"}]}"#,
        )
        .await;
        write(
            mc.join("versions/1.20.1-Fabric 0.15.7/PCL/Setup.ini"),
            "VersionArgumentIndieV2:True\r\nVersionRamType:1\r\nVersionRamCustom:25\r\nVersionFabric:0.15.7\r\n",
        )
        .await;
        write(
            mc.join("versions/1.20.1-Fabric 0.15.7/saves/W/level.dat"),
            "x",
        )
        .await;
        write(mc.join("versions/1.20.1/1.20.1.json"), r#"{"id":"1.20.1"}"#).await;

        assert!(looks_like_root(&root));
        let detection = detect_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 2);
        let fabric = detection
            .instances
            .iter()
            .find(|i| i.loader == GameLoader::Fabric)
            .unwrap();
        assert_eq!(fabric.mc_version, "1.20.1");
        assert_eq!(fabric.game_dir, mc.join("versions/1.20.1-Fabric 0.15.7"));
        assert_eq!(fabric.settings.mem_max, Some(8192));
        assert!(fabric.layout.exclude.contains(&"PCL".to_string()));

        let vanilla = detection
            .instances
            .iter()
            .find(|i| i.id == "1.20.1")
            .unwrap();
        assert_eq!(vanilla.game_dir, mc);
    }

    #[tokio::test]
    async fn bakaxl_sits_beside_its_game_folder() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path();
        write(root.join("BakaXL/settings.dat"), "x").await;
        write(
            root.join(".minecraft/versions/1.21.4/1.21.4.json"),
            r#"{"id":"1.21.4"}"#,
        )
        .await;
        write(root.join(".minecraft/versions/1.21.4/options.txt"), "x").await;

        assert!(looks_like_bakaxl_root(root));
        let detection = detect_bakaxl_at(root).await.unwrap().unwrap();
        assert_eq!(
            detection.instances[0].game_dir,
            root.join(".minecraft/versions/1.21.4")
        );
    }
}
