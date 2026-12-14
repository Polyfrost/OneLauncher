//! The game's own `options.txt` is the source of truth for the settings the
//! launcher exposes, so the game's crash fallback can still rewrite them

use std::collections::{HashMap, HashSet};
use std::path::Path;

use oneclient_common::domain::GraphicsBackend;
use oneclient_content::modpacks::collect_settings;

use crate::LauncherResult;
use crate::game::GameError;
use crate::state::LauncherState;

const OPTIONS_NAME: &str = "options.txt";
const GRAPHICS_BACKEND_KEY: &str = "preferredGraphicsBackend:";
const NOT_ONLY_BOOLEAN: &[&str] = &["renderClouds", "chatPreview", "ao"];

/// `None` until a game that has the option saves the file
pub async fn read_graphics_backend(game_dir: &Path) -> Option<GraphicsBackend> {
    let options = polyio::read_to_string(game_dir.join(OPTIONS_NAME))
        .await
        .ok()?;
    serde_json::from_str(find_graphics_backend(&options)?).ok()
}

/// Only replaces a line the game wrote itself, the game resets the option
/// in any file it has not upgraded yet
pub async fn write_graphics_backend(
    state: &LauncherState,
    game_dir: &Path,
    backend: GraphicsBackend,
) -> LauncherResult<()> {
    if let Some(running) = state.games.dir_in_use_by(game_dir, None) {
        return Err(GameError::AlreadyRunning(running).into());
    }
    let path = game_dir.join(OPTIONS_NAME);
    let options = polyio::read_to_string(&path).await.unwrap_or_default();
    let Some(current) = find_graphics_backend(&options) else {
        return Err(GameError::OptionsOutdated.into());
    };

    let updated = options.replacen(
        &format!("{GRAPHICS_BACKEND_KEY}{current}"),
        &format!("{GRAPHICS_BACKEND_KEY}{}", serde_json::to_string(&backend)?),
        1,
    );
    polyio::write_atomic(&path, updated).await?;
    Ok(())
}

fn find_graphics_backend(options: &str) -> Option<&str> {
    options
        .lines()
        .find_map(|line| line.strip_prefix(GRAPHICS_BACKEND_KEY))
}

pub async fn read_options(game_dir: &Path) -> Option<Vec<(String, String)>> {
    let options = polyio::read_to_string(game_dir.join(OPTIONS_NAME))
        .await
        .ok()?;
    Some(parse_options(&options))
}

pub async fn write_options(
    state: &LauncherState,
    game_dir: &Path,
    edits: &HashMap<String, String>,
) -> LauncherResult<()> {
    if let Some(running) = state.games.dir_in_use_by(game_dir, None) {
        return Err(GameError::AlreadyRunning(running).into());
    }
    let path = game_dir.join(OPTIONS_NAME);
    let options = polyio::read_to_string(&path).await?;
    polyio::write_atomic(&path, apply_options(&options, edits)).await?;
    Ok(())
}

pub async fn export_options(
    game_dir: &Path,
    edits: &HashMap<String, String>,
    dest: &Path,
) -> LauncherResult<()> {
    let options = polyio::read_to_string(game_dir.join(OPTIONS_NAME)).await?;
    polyio::write(dest, apply_options(&options, edits)).await?;
    Ok(())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SettingsImport {
    pub copied: usize,
    pub kept: usize,
    pub skipped: usize,
}

pub async fn import_game_settings(
    state: &LauncherState,
    cluster_id: i64,
    src: &Path,
) -> LauncherResult<SettingsImport> {
    let game_dir = state.clusters.get(cluster_id).await?.game_dir()?;
    if let Some(running) = state.games.dir_in_use_by(&game_dir, None) {
        return Err(GameError::AlreadyRunning(running).into());
    }
    copy_settings(src, &game_dir).await
}

async fn copy_settings(src: &Path, game_dir: &Path) -> LauncherResult<SettingsImport> {
    let scan = collect_settings(src).await?;
    let mut report = SettingsImport {
        skipped: scan.skipped.len(),
        ..SettingsImport::default()
    };
    for file in scan.files {
        let dest = game_dir.join(polyio::sanitize_path(&file.path));
        if file.path == OPTIONS_NAME
            && let Ok(existing) = polyio::read_to_string(&dest).await
        {
            let incoming = polyio::read_to_string(&file.source).await?;
            let backup = dest.with_extension("txt.bak");
            if !polyio::try_exists(&backup).await? {
                polyio::write_atomic(&backup, existing.as_bytes()).await?;
            }
            polyio::write_atomic(&dest, merge_options(&existing, &incoming)).await?;
            report.copied += 1;
        } else if polyio::try_exists(&dest).await? {
            report.kept += 1;
        } else {
            if let Some(parent) = dest.parent() {
                polyio::create_dir_all(parent).await?;
            }
            polyio::copy(&file.source, &dest).await?;
            report.copied += 1;
        }
    }
    Ok(report)
}

pub async fn has_game_settings(dir: &Path) -> bool {
    collect_settings(dir)
        .await
        .is_ok_and(|scan| !scan.files.is_empty() || !scan.skipped.is_empty())
}

/// The game upgrades the whole file from its `version` line, and its key fixes
/// throw on values already in the newer format, so files of two versions are
/// never mixed: the incoming file is taken as it stands and upgraded on load
fn merge_options(existing: &str, incoming_text: &str) -> String {
    if options_version(existing) != options_version(incoming_text) {
        return incoming_text.to_string();
    }
    let incoming: Vec<(String, String)> = parse_options(incoming_text)
        .into_iter()
        .filter(|(key, _)| key != "version")
        .collect();
    let edits: HashMap<String, String> = incoming.iter().cloned().collect();
    let mut merged = apply_options(existing, &edits);
    let mut present: HashSet<String> = parse_options(existing)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    for (key, _) in incoming {
        if present.insert(key.clone()) {
            if !merged.is_empty() && !merged.ends_with('\n') {
                merged.push('\n');
            }
            merged.push_str(&format!("{key}:{}\n", edits[&key]));
        }
    }
    merged
}

/// Files from before 1.9 have no `version` line, which the game reads as 0
fn options_version(options: &str) -> u32 {
    parse_options(options)
        .into_iter()
        .find(|(key, _)| key == "version")
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0)
}

pub fn changed_options(
    entries: &[(String, String)],
    edits: &HashMap<String, String>,
) -> HashMap<String, String> {
    edits
        .iter()
        .filter(|(name, value)| !entries.iter().any(|(k, v)| k == *name && v == *value))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

pub fn is_boolean_option(key: &str, value: &str) -> bool {
    matches!(value, "true" | "false") && !NOT_ONLY_BOOLEAN.contains(&key)
}

fn parse_options(options: &str) -> Vec<(String, String)> {
    options
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn apply_options(options: &str, edits: &HashMap<String, String>) -> String {
    options
        .split_inclusive('\n')
        .map(|chunk| {
            let line = chunk.trim_end_matches(['\r', '\n']);
            match line.split_once(':') {
                Some((key, value)) if edits.get(key).is_some_and(|new| new != value) => {
                    format!("{key}:{}{}", edits[key], &chunk[line.len()..])
                }
                _ => chunk.to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_options_drops_untouched_values() {
        let entries = parse_options("fov:0.0\nlang:en_us");
        let edits = HashMap::from([
            ("fov".to_string(), "1.0".to_string()),
            ("lang".to_string(), "en_us".to_string()),
        ]);
        assert_eq!(
            changed_options(&entries, &edits),
            HashMap::from([("fov".to_string(), "1.0".to_string())])
        );
    }

    #[test]
    fn boolean_options_skip_mixed_keys() {
        assert!(is_boolean_option("fullscreen", "false"));
        assert!(!is_boolean_option("renderClouds", "true"));
        assert!(!is_boolean_option("chatPreview", "true"));
        assert!(!is_boolean_option("ao", "true"));
        assert!(!is_boolean_option("lang", "\"true\""));
        assert!(!is_boolean_option("fov", "0.0"));
    }

    #[test]
    fn edits_only_changed_lines() {
        let options =
            "version:3465\r\nfov:0.0\nlang:en_us\nbroken line\nkey_key.attack:key.mouse.left";
        assert_eq!(
            parse_options(options)[3],
            ("key_key.attack".to_string(), "key.mouse.left".to_string())
        );

        let edits = HashMap::from([
            ("version".to_string(), "3465".to_string()),
            ("fov".to_string(), "1.0".to_string()),
            ("key_key.attack".to_string(), "key.keyboard.f".to_string()),
            ("missing".to_string(), "x".to_string()),
        ]);
        assert_eq!(
            apply_options(options, &edits),
            "version:3465\r\nfov:1.0\nlang:en_us\nbroken line\nkey_key.attack:key.keyboard.f"
        );
    }

    #[test]
    fn options_of_the_same_version_are_merged_key_by_key() {
        let existing = "version:4189\r\nfov:0.0\nlang:en_us";
        let incoming = "version:4189\nfov:1.0\nguiScale:2\nfov:0.5\n";
        assert_eq!(
            merge_options(existing, incoming),
            "version:4189\r\nfov:0.5\nlang:en_us\nguiScale:2\n"
        );
        assert_eq!(merge_options("", "fov:1.0"), "fov:1.0\n");
        assert_eq!(
            merge_options("key_key.attack:-100\nfov:0.0", "fov:1.0"),
            "key_key.attack:-100\nfov:1.0"
        );
    }

    #[test]
    fn options_of_another_version_replace_the_file_so_the_game_upgrades_them() {
        let existing = "version:4189\nkey_key.attack:key.mouse.left\nfov:0.0\n";
        let legacy = "key_key.attack:-100\nkey_key.jump:57\nfov:1.0\n";
        assert_eq!(merge_options(existing, legacy), legacy);

        let older = "version:3953\nfov:1.0\n";
        assert_eq!(merge_options(existing, older), older);

        let newer = "version:4325\nfov:1.0\n";
        assert_eq!(merge_options(existing, newer), newer);

        assert_eq!(options_version(legacy), 0);
        assert_eq!(options_version("version: 4189 \n"), 4189);
    }

    fn files_under(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                    found.push(rel.replace('\\', "/"));
                }
            }
        }
        found.sort();
        found
    }

    #[tokio::test]
    async fn settings_import_touches_only_setting_files() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());

        for (file, body) in [
            ("options.txt", "version:4189\nfov:1.0\nguiScale:2\n"),
            ("optionsof.txt", "ofFogType:3"),
            ("optionsLC.txt", "{}"),
            ("servers.dat", "x"),
            ("config/sodium-options.json", "{\"new\":true}"),
            ("config/shared.json", "{\"from\":\"lunar\"}"),
            ("config/account-token.json", "secret"),
            ("mods/sodium.jar", "x"),
            ("saves/world/level.dat", "x"),
        ] {
            let path = src.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        std::fs::create_dir_all(dst.join("config")).unwrap();
        std::fs::write(
            dst.join("options.txt"),
            "version:4189\nfov:0.0\nlang:en_us\n",
        )
        .unwrap();
        std::fs::write(dst.join("config/shared.json"), "{\"from\":\"user\"}").unwrap();

        let report = copy_settings(src, dst).await.unwrap();

        assert_eq!(
            report,
            SettingsImport {
                copied: 3,
                kept: 1,
                skipped: 0
            }
        );
        assert_eq!(
            files_under(dst),
            [
                "config/shared.json",
                "config/sodium-options.json",
                "options.txt",
                "options.txt.bak",
                "optionsof.txt",
            ]
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("options.txt.bak")).unwrap(),
            "version:4189\nfov:0.0\nlang:en_us\n"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("options.txt")).unwrap(),
            "version:4189\nfov:1.0\nlang:en_us\nguiScale:2\n"
        );

        copy_settings(src, dst).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.join("options.txt.bak")).unwrap(),
            "version:4189\nfov:0.0\nlang:en_us\n"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("config/shared.json")).unwrap(),
            "{\"from\":\"user\"}"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("config/sodium-options.json")).unwrap(),
            "{\"new\":true}"
        );
    }

    #[tokio::test]
    async fn settings_import_without_options_copies_the_file() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());
        std::fs::write(src.join("options.txt"), "version:3953\nfov:1.0\n").unwrap();

        copy_settings(src, dst).await.unwrap();

        assert_eq!(
            std::fs::read_to_string(dst.join("options.txt")).unwrap(),
            "version:3953\nfov:1.0\n"
        );
    }

    #[tokio::test]
    async fn settings_presence_ignores_folders_without_setting_files() {
        let dir = polyio::tempdir().await.expect("dir");
        let dir = dir.dir_path();
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/sodium.jar"), "x").unwrap();
        assert!(!has_game_settings(dir).await);

        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config/huge.json"),
            vec![b' '; 2 * 1024 * 1024 + 1],
        )
        .unwrap();
        assert!(has_game_settings(dir).await);
        let dst = polyio::tempdir().await.expect("dst dir");
        let report = copy_settings(dir, dst.dir_path()).await.unwrap();
        assert_eq!(report.skipped, 1);

        std::fs::write(dir.join("options.txt"), "fov:1.0\n").unwrap();
        assert!(has_game_settings(dir).await);
    }
}
