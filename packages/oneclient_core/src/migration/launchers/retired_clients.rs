//! Two PvP clients that have shut down but whose folders players still
//! have: Salwyrr (`.Salwyrr`) and PvPLounge (`.pvplounge`)
//!
//! Both are closed source and little is known about their layout, so only
//! the player's game is brought over: worlds, options, servers, packs. Each
//! game folder found becomes a client profile. Neither loaded mods of the
//! player's own, so none are read
//!
//! - Salwyrr kept its launcher settings in `launcher.save` (Java
//!   properties, `version` among them) and, in its later launcher, one
//!   game folder per version in `instances/<version>/`. Its sign-ins
//!   (`launcher_profile.dat`, `accounts.json`, `.auth_cache.json`) are
//!   never copied
//! - PvPLounge ran 1.7 and 1.8 straight out of `.pvplounge`

use std::path::{Path, PathBuf};

use crate::LauncherResult;
use oneclient_common::domain::ContentType;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, version_json};

/// Their own files inside the game folder
const SALWYRR_EXCLUDE: &[&str] = &["instances", "launcher.save", "jre", "runtime", "versions"];

fn dotted(name: &str) -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "linux")]
    let root = dirs.home_dir().join(name);
    #[cfg(not(target_os = "linux"))]
    let root = dirs.data_dir().join(name);
    Some(root)
}

// ----------------------------------------------------------------- Salwyrr

pub fn default_salwyrr_root() -> Option<PathBuf> {
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut candidates: Vec<PathBuf> = dotted(".Salwyrr").into_iter().collect();
    #[cfg(target_os = "macos")]
    if let Some(dirs) = directories::BaseDirs::new() {
        candidates.push(dirs.data_dir().join("Salwyrr"));
        candidates.push(dirs.home_dir().join(".Salwyrr"));
    }
    candidates.into_iter().find(|root| looks_like_salwyrr(root))
}

pub fn looks_like_salwyrr(root: &Path) -> bool {
    root.join("launcher.save").is_file()
        || root.join("launcher_profile.dat").is_file()
        || (root.join("instances").is_dir()
            && root
                .file_name()
                .is_some_and(|name| name.to_string_lossy().to_lowercase().contains("salwyrr")))
}

#[tracing::instrument]
pub async fn detect_salwyrr_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_salwyrr(root) {
        return Ok(None);
    }
    let save = polyio::read_to_string(root.join("launcher.save"))
        .await
        .unwrap_or_default();
    let selected = save.lines().find_map(|line| {
        let (key, value) = line.split_once('=').or_else(|| line.split_once(':'))?;
        (key.trim() == "version")
            .then(|| value.trim().to_string())
            .filter(|v| version_json::looks_like_game_version(v))
    });

    let mut instances = Vec::new();
    for dir in super::subfolders(&root.join("instances")).await {
        let Some(version) = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|v| version_json::looks_like_game_version(v))
        else {
            continue;
        };
        instances.push(client_profile(
            ExternalLauncher::Salwyrr,
            &version,
            format!("Salwyrr {version}"),
            dir,
            root,
            &[],
        ));
    }
    // The older launcher ran the game in the root itself
    if instances.is_empty() && has_game(root) {
        let version = selected.unwrap_or_else(|| "1.8.9".to_string());
        instances.push(client_profile(
            ExternalLauncher::Salwyrr,
            &version,
            format!("Salwyrr {version}"),
            root.to_path_buf(),
            root,
            SALWYRR_EXCLUDE,
        ));
    }
    for instance in &mut instances {
        instance.hints.last_played = last_played(&instance.game_dir).await;
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Salwyrr");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::Salwyrr,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

// --------------------------------------------------------------- PvPLounge

pub fn default_pvplounge_root() -> Option<PathBuf> {
    dotted(".pvplounge").filter(|root| looks_like_pvplounge(root))
}

pub fn looks_like_pvplounge(root: &Path) -> bool {
    root.file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(".pvplounge"))
        && has_game(root)
}

#[tracing::instrument]
pub async fn detect_pvplounge_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_pvplounge(root) {
        return Ok(None);
    }
    let log = polyio::read_to_string(root.join("logs").join("latest.log"))
        .await
        .unwrap_or_default();
    let version = if log.contains("1.7.10") {
        "1.7.10"
    } else {
        "1.8.9"
    };
    let mut instance = client_profile(
        ExternalLauncher::PvpLounge,
        version,
        format!("PvPLounge {version}"),
        root.to_path_buf(),
        root,
        &["versions", "jre", "runtime"],
    );
    instance.hints.last_played = last_played(root).await;
    tracing::info!("detected PvPLounge");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::PvpLounge,
        root: root.to_path_buf(),
        instances: vec![instance],
        problem: None,
    }))
}

// ------------------------------------------------------------------ shared

fn has_game(dir: &Path) -> bool {
    ["options.txt", "saves", "servers.dat", "resourcepacks"]
        .iter()
        .any(|entry| dir.join(entry).exists())
}

fn client_profile(
    launcher: ExternalLauncher,
    version: &str,
    name: String,
    game_dir: PathBuf,
    root: &Path,
    exclude: &[&str],
) -> ExternalInstance {
    let mut instance =
        ExternalInstance::blank(launcher, version, name, game_dir, version.to_string());
    // Whatever sits in their mods folder is the client's own
    instance.layout.content_dirs = vec![(ContentType::Mod, root.join(".no-player-mods"))];
    instance.layout.exclude = exclude.iter().map(|s| (*s).to_string()).collect();
    instance.hints.client_profile = true;
    instance
}

async fn last_played(game_dir: &Path) -> Option<i64> {
    super::modified_secs(&game_dir.join("logs").join("latest.log"))
        .await
        .or(super::modified_secs(&game_dir.join("options.txt")).await)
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
    async fn salwyrr_reads_its_version_folders_or_the_root() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".Salwyrr");
        write(root.join("launcher.save"), "ram=4096\nversion=1.8.9\n").await;
        write(root.join("launcher_profile.dat"), "secret").await;
        write(root.join("options.txt"), "x").await;
        write(root.join("mods/salwyrr-core.jar"), "x").await;

        let detection = detect_salwyrr_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 1);
        let only = &detection.instances[0];
        assert_eq!(only.mc_version, "1.8.9");
        assert_eq!(only.game_dir, root);
        assert!(only.hints.client_profile);
        assert!(!only.content_dir(ContentType::Mod).exists());

        write(root.join("instances/1.8.9/options.txt"), "x").await;
        write(root.join("instances/1.21.4/options.txt"), "x").await;
        let detection = detect_salwyrr_at(&root).await.unwrap().unwrap();
        let mut versions: Vec<&str> = detection
            .instances
            .iter()
            .map(|i| i.mc_version.as_str())
            .collect();
        versions.sort_unstable();
        assert_eq!(versions, ["1.21.4", "1.8.9"]);
    }

    #[tokio::test]
    async fn pvplounge_is_its_own_game_folder() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join(".pvplounge");
        write(root.join("options.txt"), "x").await;
        write(root.join("logs/latest.log"), "Minecraft 1.7.10").await;

        assert!(looks_like_pvplounge(&root));
        let detection = detect_pvplounge_at(&root).await.unwrap().unwrap();
        assert_eq!(detection.instances[0].mc_version, "1.7.10");
        assert_eq!(detection.instances[0].game_dir, root);
    }
}
