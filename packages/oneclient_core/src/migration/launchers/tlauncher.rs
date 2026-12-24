//! TLauncher and Legacy Launcher (once "TL Legacy") both keep their
//! settings in `.tlauncher` (`tlauncher` without the dot on macOS) and run
//! the versions in a `.minecraft`'s `versions/` folder; neither has
//! profiles of its own
//!
//! - TLauncher reads `tlauncher-2.0.properties` (`minecraft.gamedir`, the
//!   default `.minecraft` when empty). Its modpacks are versions whose json
//!   has a `modpack` object, and run in `versions/<id>/`. Sign-ins:
//!   `TlauncherProfiles.json` in the game folder
//! - Legacy Launcher reads `legacy.properties` there, or the installer's
//!   `<brand>/Minecraft/tl.properties` (game in `.../Minecraft/game`), and
//!   can give each version or version family its own folder in
//!   `home/<id>` or `home/<family>` (`minecraft.gamedir.separate`).
//!   Sign-ins: `tlauncher_profiles.json` in the game folder
//!
//! Both sign-in files are never copied

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;

use super::{ExternalDetection, ExternalLauncher, ExternalSettings, version_json};

const TL_SETTINGS: &str = "tlauncher-2.0.properties";
const TL_ACCOUNTS: &str = "TlauncherProfiles.json";
const LEGACY_SETTINGS: &str = "legacy.properties";
const LEGACY_INSTALLED: &str = "tl.properties";
const LEGACY_ACCOUNTS: &str = "tlauncher_profiles.json";

fn system_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "windows")]
    let dir = dirs.data_dir().join(".tlauncher");
    #[cfg(target_os = "macos")]
    let dir = dirs.data_dir().join("tlauncher");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let dir = dirs.home_dir().join(".tlauncher");
    Some(dir)
}

/// Java `.properties`: `key=value`, `\` escapes (`C\:\\Users`), and `\u00E9`
/// in UTF-16 for anything past ASCII
pub(super) fn parse_properties(text: &str) -> HashMap<String, String> {
    let unescape = |s: &str| {
        let mut out: Vec<u16> = Vec::with_capacity(s.len());
        let push = |out: &mut Vec<u16>, c: char| out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        let mut rest = s.chars();
        while let Some(c) = rest.next() {
            if c != '\\' {
                push(&mut out, c);
                continue;
            }
            match rest.next() {
                Some('n') => push(&mut out, '\n'),
                Some('t') => push(&mut out, '\t'),
                Some('u') => match rest
                    .as_str()
                    .get(..4)
                    .and_then(|hex| u16::from_str_radix(hex, 16).ok())
                {
                    Some(unit) => {
                        out.push(unit);
                        rest = rest.as_str()[4..].chars();
                    }
                    None => push(&mut out, 'u'),
                },
                Some(other) => push(&mut out, other),
                None => {}
            }
        }
        String::from_utf16_lossy(&out)
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(['#', '!']))
        .filter_map(|line| {
            let at = line.find(['=', ':'])?;
            Some((unescape(line[..at].trim()), unescape(line[at + 1..].trim())))
        })
        .collect()
}

async fn read_properties(path: &Path) -> HashMap<String, String> {
    polyio::read_to_string(path)
        .await
        .map(|text| parse_properties(&text))
        .unwrap_or_default()
}

/// The game folder a settings file names, or the default `.minecraft`
fn game_dir(props: &HashMap<String, String>, base: &Path) -> Option<PathBuf> {
    match props
        .get("minecraft.gamedir")
        .filter(|dir| !dir.trim().is_empty())
    {
        Some(dir) => {
            let dir = super::tidy_path(dir);
            Some(if dir.is_absolute() {
                dir
            } else {
                base.join(dir)
            })
        }
        None => super::super::vanilla::old_root(),
    }
    .filter(|dir| dir.join("versions").is_dir())
}

/// What applies to every version: TLauncher and Legacy Launcher keep no
/// per-version settings
fn shared_settings(props: &HashMap<String, String>, memory_key: &str) -> ExternalSettings {
    let resolution = props.get("minecraft.size").and_then(|size| {
        let (w, h) = size.split_once([';', 'x', ','])?;
        let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
        (w > 0 && h > 0).then_some((w, h))
    });
    ExternalSettings {
        mem_max: props
            .get(memory_key)
            .and_then(|mb| mb.trim().parse::<u32>().ok())
            .filter(|mb| *mb >= 512),
        jvm_args: props
            .get("minecraft.javaargs")
            .map(|args| args.trim().to_string())
            .filter(|args| !args.is_empty()),
        resolution,
        fullscreen: props
            .get("minecraft.fullscreen")
            .filter(|on| on.as_str() == "true")
            .map(|_| true),
        ..ExternalSettings::default()
    }
}

// --------------------------------------------------------------- TLauncher

pub fn default_root() -> Option<PathBuf> {
    system_dir().filter(|dir| dir.join(TL_SETTINGS).is_file())
}

/// The settings folder, or a game folder TLauncher signed in to
pub fn looks_like_root(root: &Path) -> bool {
    root.join(TL_SETTINGS).is_file()
        || (root.join(TL_ACCOUNTS).is_file() && root.join("versions").is_dir())
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_root(root) {
        return Ok(None);
    }
    let props = read_properties(&root.join(TL_SETTINGS)).await;
    let game_dir = if root.join(TL_ACCOUNTS).is_file() && root.join("versions").is_dir() {
        Some(root.to_path_buf())
    } else {
        game_dir(&props, root)
    };
    let Some(game_dir) = game_dir else {
        return Ok(None);
    };
    let settings = shared_settings(&props, "minecraft.memory.ram2");
    let versions_dir = game_dir.join("versions");

    let mut instances = Vec::new();
    for id in version_json::list_versions(&versions_dir).await {
        let json = super::read_json_file(&version_json::version_file(&versions_dir, &id))
            .await
            .unwrap_or(Value::Null);
        let additional =
            super::read_json_file(&versions_dir.join(&id).join("TLauncherAdditional.json"))
                .await
                .unwrap_or(Value::Null);
        let modpack = [&json["modpack"], &additional["modpack"]]
            .into_iter()
            .find(|pack| pack.is_object())
            .cloned();

        // A modpack runs in its own version folder
        let dir = if modpack.is_some() {
            versions_dir.join(&id)
        } else {
            game_dir.clone()
        };
        let Some(mut instance) =
            version_json::version_instance(ExternalLauncher::TLauncher, &versions_dir, &id, dir)
                .await
        else {
            continue;
        };
        instance.settings = settings.clone();
        if let Some(pack) = modpack {
            if let Some(name) = pack["name"].as_str().filter(|n| !n.trim().is_empty()) {
                instance.name = name.to_string();
            }
            if pack["modpackMemory"].as_bool() == Some(true) {
                instance.settings.mem_max = pack["memory"]
                    .as_u64()
                    .and_then(|mb| u32::try_from(mb).ok())
                    .filter(|mb| *mb >= 512);
            }
            instance.hints.client_profile = false;
            // The version's own files, not the game's
            instance.layout.exclude = version_json::version_files(&id);
        }
        instances.push(instance);
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected TLauncher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::TLauncher,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

// --------------------------------------------------------- Legacy Launcher

pub fn default_legacy_roots() -> Vec<PathBuf> {
    let Some(system) = system_dir() else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    if system.join(LEGACY_SETTINGS).is_file() {
        roots.push(system.clone());
    }
    // The installer puts each brand in `<brand>/Minecraft` with its own file
    for brand in std::fs::read_dir(&system).into_iter().flatten().flatten() {
        let dir = brand.path().join("Minecraft");
        if dir.join(LEGACY_INSTALLED).is_file() {
            roots.push(dir);
        }
    }
    roots
}

pub fn looks_like_legacy_root(root: &Path) -> bool {
    root.join(LEGACY_SETTINGS).is_file()
        || root.join(LEGACY_INSTALLED).is_file()
        || (root.join(LEGACY_ACCOUNTS).is_file() && root.join("versions").is_dir())
}

#[tracing::instrument]
pub async fn detect_legacy_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    if !looks_like_legacy_root(root) {
        return Ok(None);
    }
    let mut props = read_properties(&root.join(LEGACY_SETTINGS)).await;
    if props.is_empty() {
        props = read_properties(&root.join(LEGACY_INSTALLED)).await;
    }
    let game_dir = if root.join(LEGACY_ACCOUNTS).is_file() && root.join("versions").is_dir() {
        Some(root.to_path_buf())
    } else {
        game_dir(&props, root)
    };
    let Some(game_dir) = game_dir else {
        return Ok(None);
    };
    let settings = shared_settings(&props, "minecraft.xmx");
    let separate = props
        .get("minecraft.gamedir.separate")
        .map(String::as_str)
        .unwrap_or("none");
    let versions_dir = game_dir.join("versions");

    let mut instances = Vec::new();
    for id in version_json::list_versions(&versions_dir).await {
        let dir = legacy_game_dir(&game_dir, &versions_dir, &id, separate).await;
        let Some(mut instance) = version_json::version_instance(
            ExternalLauncher::LegacyLauncher,
            &versions_dir,
            &id,
            dir,
        )
        .await
        else {
            continue;
        };
        instance.settings = settings.clone();
        instances.push(instance);
    }
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
    tracing::info!(instances = instances.len(), "detected Legacy Launcher");

    Ok(Some(ExternalDetection {
        launcher: ExternalLauncher::LegacyLauncher,
        root: root.to_path_buf(),
        instances,
        problem: None,
    }))
}

/// `home/<id>` or `home/<family>` when the version got a folder of its own
async fn legacy_game_dir(
    game_dir: &Path,
    versions_dir: &Path,
    id: &str,
    separate: &str,
) -> PathBuf {
    let home = game_dir.join("home");
    let own = home.join(id);
    let family = match separate {
        "family" | "true" => family(versions_dir, id)
            .await
            .map(|family| home.join(family)),
        _ => None,
    };
    [(separate == "version").then_some(own), family]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .unwrap_or_else(|| game_dir.to_path_buf())
}

/// The version's `family`, or the one Legacy Launcher would give it:
/// `Forge-<parent>` / `Fabric-<parent>` for loaders, the parent's otherwise
async fn family(versions_dir: &Path, id: &str) -> Option<String> {
    let json = super::read_json_file(&version_json::version_file(versions_dir, id)).await?;
    if let Some(family) = json["family"].as_str() {
        return Some(family.to_string());
    }
    let parent = json["inheritsFrom"].as_str().unwrap_or(id);
    let lower = id.to_ascii_lowercase();
    if lower.contains("forge") {
        Some(format!("Forge-{parent}"))
    } else if lower.contains("fabric") {
        Some(format!("Fabric-{parent}"))
    } else {
        Some(parent.to_string())
    }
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
    fn properties_unescape_paths() {
        let props = parse_properties(
            "# comment\nminecraft.gamedir=C\\:\\\\Games\\\\mc\nminecraft.size=925;530\n",
        );
        assert_eq!(props["minecraft.gamedir"], "C:\\Games\\mc");
        assert_eq!(props["minecraft.size"], "925;530");
        let props = parse_properties("a=C\\:\\\\Jos\\u00E9\\\\\\uD83C\\uDFAE\nb=\\uXYZ\n");
        assert_eq!(props["a"], "C:\\José\\🎮");
        assert_eq!(props["b"], "uXYZ");
    }

    #[tokio::test]
    async fn tlauncher_lists_versions_and_modpacks() {
        let dir = polyio::tempdir().await.unwrap();
        let system = dir.dir_path().join(".tlauncher");
        let mc = dir.dir_path().join("games/.minecraft");
        write(
            system.join(TL_SETTINGS),
            &format!(
                "minecraft.gamedir={}\nminecraft.memory.ram2=3072\nminecraft.javaargs=-XX\\:+UseG1GC\nminecraft.size=1280;720\n",
                mc.display().to_string().replace('\\', "\\\\").replace(':', "\\:")
            ),
        )
        .await;
        write(mc.join(TL_ACCOUNTS), "{}").await;
        write(
            mc.join("versions/ForgeOptiFine 1.12.2/ForgeOptiFine 1.12.2.json"),
            r#"{"id":"ForgeOptiFine 1.12.2","jar":"1.12.2","type":"modified","libraries":[
                {"name":"net.minecraftforge:forge:1.12.2-14.23.5.2854"},{"name":"optifine:OptiFine:1.12.2_HD_U_G5"}]}"#,
        )
        .await;
        write(
            mc.join("versions/1.21.4/1.21.4.json"),
            r#"{"id":"1.21.4","libraries":[]}"#,
        )
        .await;
        write(
            mc.join("versions/RLCraft/RLCraft.json"),
            r#"{"id":"RLCraft","jar":"1.12.2","modpack":{"id":5,"name":"RLCraft","modpackMemory":true,"memory":6144},
                "libraries":[{"name":"net.minecraftforge:forge:1.12.2-14.23.5.2860"}]}"#,
        )
        .await;
        write(mc.join("versions/RLCraft/saves/World/level.dat"), "x").await;

        let detection = detect_at(&system).await.unwrap().unwrap();
        assert_eq!(detection.instances.len(), 3);
        let by_id = |id: &str| detection.instances.iter().find(|i| i.id == id).unwrap();

        let forge = by_id("ForgeOptiFine 1.12.2");
        assert_eq!(forge.mc_version, "1.12.2");
        assert_eq!(forge.loader, GameLoader::Forge);
        assert_eq!(forge.skipped_parts, ["OptiFine"]);
        assert_eq!(forge.game_dir, mc);
        assert_eq!(forge.settings.mem_max, Some(3072));
        assert_eq!(forge.settings.jvm_args.as_deref(), Some("-XX:+UseG1GC"));
        assert_eq!(forge.settings.resolution, Some((1280, 720)));

        let vanilla = by_id("1.21.4");
        assert!(vanilla.hints.client_profile);

        let pack = by_id("RLCraft");
        assert_eq!(pack.game_dir, mc.join("versions/RLCraft"));
        assert_eq!(pack.settings.mem_max, Some(6144));
        assert!(!pack.hints.client_profile);
        assert!(pack.layout.exclude.contains(&"RLCraft.json".to_string()));
    }

    #[tokio::test]
    async fn legacy_launcher_finds_separate_folders() {
        let dir = polyio::tempdir().await.unwrap();
        let root = dir.dir_path().join("Legacy/Minecraft");
        let mc = root.join("game");
        write(
            root.join(LEGACY_INSTALLED),
            &format!(
                "minecraft.gamedir={}\nminecraft.gamedir.separate=family\nminecraft.xmx=auto\n",
                mc.display()
                    .to_string()
                    .replace('\\', "\\\\")
                    .replace(':', "\\:")
            ),
        )
        .await;
        write(
            mc.join("versions/Fabric 1.20.1/Fabric 1.20.1.json"),
            r#"{"id":"Fabric 1.20.1","inheritsFrom":"1.20.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.15.7"}]}"#,
        )
        .await;
        write(mc.join("versions/1.20.1/1.20.1.json"), r#"{"id":"1.20.1"}"#).await;
        write(mc.join("home/Fabric-1.20.1/options.txt"), "x").await;

        let detection = detect_legacy_at(&root).await.unwrap().unwrap();
        let fabric = detection
            .instances
            .iter()
            .find(|i| i.id == "Fabric 1.20.1")
            .unwrap();
        assert_eq!(fabric.mc_version, "1.20.1");
        assert_eq!(fabric.loader, GameLoader::Fabric);
        assert_eq!(fabric.game_dir, mc.join("home/Fabric-1.20.1"));
        assert_eq!(fabric.settings.mem_max, None);

        let vanilla = detection
            .instances
            .iter()
            .find(|i| i.id == "1.20.1")
            .unwrap();
        assert_eq!(vanilla.game_dir, mc);
    }
}
