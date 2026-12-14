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
    let mut report = SettingsImport::default();
    for file in collect_settings(src).await?.files {
        let dest = game_dir.join(polyio::sanitize_path(&file.path));
        if file.path == OPTIONS_NAME
            && let Ok(existing) = polyio::read_to_string(&dest).await
        {
            let incoming = polyio::read_to_string(&file.source).await?;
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

fn merge_options(existing: &str, incoming: &str) -> String {
    let incoming: Vec<(String, String)> = parse_options(incoming)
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
    fn merged_options_take_the_incoming_values_but_keep_the_version() {
        let existing = "version:4189\r\nfov:0.0\nlang:en_us";
        let incoming = "version:3953\nfov:1.0\nguiScale:2\nfov:0.5\n";
        assert_eq!(
            merge_options(existing, incoming),
            "version:4189\r\nfov:0.5\nlang:en_us\nguiScale:2\n"
        );
        assert_eq!(merge_options("", "fov:1.0"), "fov:1.0\n");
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
            ("options.txt", "version:3953\nfov:1.0\nguiScale:2\n"),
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

        assert_eq!(report, SettingsImport { copied: 3, kept: 1 });
        assert_eq!(
            files_under(dst),
            [
                "config/shared.json",
                "config/sodium-options.json",
                "options.txt",
                "optionsof.txt",
            ]
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("options.txt")).unwrap(),
            "version:4189\nfov:1.0\nlang:en_us\nguiScale:2\n"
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
}
