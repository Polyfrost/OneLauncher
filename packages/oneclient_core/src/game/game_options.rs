//! The game's own `options.txt` is the source of truth for the settings the
//! launcher exposes, so the game's crash fallback can still rewrite them

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use oneclient_common::domain::GraphicsBackend;

use crate::LauncherResult;
use crate::game::GameError;
use crate::state::LauncherState;

const OPTIONS_NAME: &str = "options.txt";
const GRAPHICS_BACKEND_KEY: &str = "preferredGraphicsBackend:";
const KEYBIND_PREFIX: &str = "key_";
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

pub(crate) async fn keep_keybinds(
    state: &LauncherState,
    game_dir: &Path,
    keybinds: &mut BTreeMap<String, String>,
) -> LauncherResult<()> {
    if let Some(running) = state.games.dir_in_use_by(game_dir, None) {
        return Err(GameError::AlreadyRunning(running).into());
    }
    let path = game_dir.join(OPTIONS_NAME);
    if !polyio::try_exists(&path).await? {
        return Ok(());
    }
    let mut options = polyio::read(&path).await?;
    let char_per_byte: String = options.iter().copied().map(char::from).collect();
    if let Some(missing) = missing_keybinds(&char_per_byte, keybinds) {
        options.extend(missing.chars().map(|c| c as u8));
        polyio::write_atomic(&path, options).await?;
    }
    Ok(())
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

fn is_key_code(value: &str) -> bool {
    value.starts_with(|c: char| c == '-' || c.is_ascii_digit())
}

fn missing_keybinds(options: &str, keybinds: &mut BTreeMap<String, String>) -> Option<String> {
    if options.trim().is_empty() {
        return None;
    }
    let current: BTreeMap<String, String> = parse_options(options)
        .into_iter()
        .filter(|(key, _)| key.starts_with(KEYBIND_PREFIX))
        .collect();
    let newline = if options.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let missing: String = keybinds
        .iter()
        .filter(|(key, value)| {
            !current.contains_key(*key)
                && !current
                    .values()
                    .any(|v| is_key_code(v) != is_key_code(value))
        })
        .map(|(key, value)| format!("{key}:{value}{newline}"))
        .collect();
    keybinds.extend(current);
    if missing.is_empty() {
        return None;
    }
    let separator = if options.ends_with('\n') { "" } else { newline };
    Some(format!("{separator}{missing}"))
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
    fn keybinds_of_mods_that_were_off_come_back() {
        let mut keybinds = BTreeMap::new();
        let before =
            "fov:0.0\r\nkey_key.jump:key.keyboard.space\r\nkey_mod.zoom:key.keyboard.c\r\n";
        assert_eq!(missing_keybinds(before, &mut keybinds), None);

        let without_mod = "fov:1.0\r\nkey_key.jump:key.keyboard.j\r\n";
        let missing = missing_keybinds(without_mod, &mut keybinds).unwrap();
        assert_eq!(missing, "key_mod.zoom:key.keyboard.c\r\n");

        let restored = format!("{without_mod}{missing}");
        assert_eq!(missing_keybinds(&restored, &mut keybinds), None);
        assert_eq!(keybinds["key_key.jump"], "key.keyboard.j");
        assert_eq!(
            missing_keybinds("fov:1.0", &mut keybinds).unwrap(),
            "\nkey_key.jump:key.keyboard.j\nkey_mod.zoom:key.keyboard.c\n"
        );
        assert_eq!(missing_keybinds("", &mut keybinds), None);
    }

    #[test]
    fn keybinds_stay_out_of_a_file_with_the_other_format() {
        let modern = "key_key.jump:key.keyboard.space\nkey_mod.zoom:key.keyboard.c\n";
        let legacy = "key_key.jump:57\nkey_mod.zoom:46\n";
        for (saved, options) in [
            (modern, "key_key.jump:-100\n"),
            (legacy, "key_key.jump:scancode.7\n"),
        ] {
            let mut keybinds = BTreeMap::new();
            assert_eq!(missing_keybinds(saved, &mut keybinds), None);
            assert_eq!(missing_keybinds(options, &mut keybinds), None);
        }
    }

    #[tokio::test]
    async fn keeping_keybinds_only_touches_options_txt() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let dir = polyio::testing::ScratchDir::new("keep_keybinds");
        let options = dir.join(OPTIONS_NAME);
        let other = dir.join("optionsof.txt");
        let mut keybinds =
            BTreeMap::from([("key_mod.zoom".to_string(), "key.keyboard.c".to_string())]);

        keep_keybinds(&state, dir.path(), &mut keybinds)
            .await
            .unwrap();
        assert!(!polyio::try_exists(&options).await.unwrap());

        polyio::write(&options, "").await.unwrap();
        keep_keybinds(&state, dir.path(), &mut keybinds)
            .await
            .unwrap();
        assert_eq!(polyio::read_to_string(&options).await.unwrap(), "");

        polyio::write(
            &options,
            b"key_Caf\xe9:key.keyboard.x\nkey_mod.zoom:key.keyboard.c\n",
        )
        .await
        .unwrap();
        keep_keybinds(&state, dir.path(), &mut keybinds)
            .await
            .unwrap();
        polyio::write(&options, b"resourcePacks:[\"Caf\xe9.zip\"]\n")
            .await
            .unwrap();
        keep_keybinds(&state, dir.path(), &mut keybinds)
            .await
            .unwrap();
        assert_eq!(
            polyio::read(&options).await.unwrap()[..],
            b"resourcePacks:[\"Caf\xe9.zip\"]\nkey_Caf\xe9:key.keyboard.x\nkey_mod.zoom:key.keyboard.c\n"[..]
        );
        keybinds.retain(|key, _| key == "key_mod.zoom");

        polyio::write(&options, "fov:0.0\nkey_key.jump:key.keyboard.j\n")
            .await
            .unwrap();
        polyio::write(&other, "key_key.jump:key.keyboard.space\n")
            .await
            .unwrap();
        keep_keybinds(&state, dir.path(), &mut keybinds)
            .await
            .unwrap();
        assert_eq!(
            polyio::read_to_string(&options).await.unwrap(),
            "fov:0.0\nkey_key.jump:key.keyboard.j\nkey_mod.zoom:key.keyboard.c\n"
        );
        assert_eq!(
            polyio::read_to_string(&other).await.unwrap(),
            "key_key.jump:key.keyboard.space\n"
        );
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, [OPTIONS_NAME, "optionsof.txt"]);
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
}
