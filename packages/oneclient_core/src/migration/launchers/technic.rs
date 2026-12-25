//! The Technic Launcher lists its installed modpacks in `installedPacks`
//! under `.technic` (`technic` without the dot on macOS); each pack's
//! folder (`modpacks/<slug>` unless moved) is its game directory, with the
//! version it runs in `bin/version.json`
//!
//! Technic keeps no per-pack settings, play times or display names on disk
//! (names come from its website), and its sign-ins (`users.json`, `oauth/`)
//! sit in the root, outside every pack

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::LauncherResult;

use super::{ExternalDetection, ExternalInstance, ExternalLauncher, version_json};

const PACKS_FILE: &str = "installedPacks";

pub fn default_root() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    #[cfg(target_os = "windows")]
    let base = dirs.data_dir().join(".technic");
    #[cfg(target_os = "macos")]
    let base = dirs.data_dir().join("technic");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = dirs.home_dir().join(".technic");
    let root = relocated(&base).unwrap_or(base);
    looks_like_root(&root).then_some(root)
}

fn relocated(base: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(base.join("settings.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json["directory"]
        .as_str()
        .filter(|dir| *dir != "portable" && !dir.trim().is_empty())
        .map(super::tidy_path)
        .filter(|dir| dir.join(PACKS_FILE).is_file())
}

pub fn looks_like_root(root: &Path) -> bool {
    root.join(PACKS_FILE).is_file()
}

#[tracing::instrument]
pub async fn detect_at(root: &Path) -> LauncherResult<Option<ExternalDetection>> {
    let Some(json) = super::read_json_file(&root.join(PACKS_FILE)).await else {
        return Ok(None);
    };
    let Some(packs) = json["installedPacks"].as_object() else {
        return Ok(None);
    };

    let mut instances = Vec::new();
    for (slug, pack) in packs {
        let dir = pack_dir(root, slug, pack);
        if let Some(instance) = read_pack(root, slug, &dir).await {
            instances.push(instance);
        }
    }
    Ok(Some(ExternalDetection::by_name(
        ExternalLauncher::Technic,
        root,
        instances,
    )))
}

/// `%MODPACKS%\<slug>` and `launcher\...` are relative to the root;
/// anything else is a path of its own
fn pack_dir(root: &Path, slug: &str, pack: &Value) -> PathBuf {
    let Some(directory) = pack["directory"].as_str().filter(|d| !d.trim().is_empty()) else {
        return root.join("modpacks").join(slug);
    };
    let relative = |rest: &str| -> PathBuf {
        rest.split(['\\', '/'])
            .filter(|part| !part.is_empty() && *part != "..")
            .collect()
    };
    if let Some(rest) = directory.strip_prefix("%MODPACKS%") {
        root.join("modpacks").join(relative(rest))
    } else if let Some(rest) = directory.strip_prefix("launcher") {
        root.join(relative(rest))
    } else {
        super::tidy_path(directory)
    }
}

async fn read_pack(root: &Path, slug: &str, dir: &Path) -> Option<ExternalInstance> {
    let bin = dir.join("bin");
    let info = version_json::read_version_file(&bin.join("version.json"), &bin).await?;

    let mut instance = ExternalInstance::blank(
        ExternalLauncher::Technic,
        slug,
        pretty_name(slug),
        dir.to_path_buf(),
        info.mc_version,
    );
    instance.loader = info.loader;
    instance.loader_version = info.loader_version;
    instance.unsupported_loader = info.unsupported_loader;
    instance.skipped_parts = info.skipped_parts;
    instance.icon = ["icon.png", "logo.png"]
        .iter()
        .map(|icon| root.join("assets").join("packs").join(slug).join(icon))
        .find(|icon| icon.is_file());
    instance.hints.last_played = super::modified_secs(&dir.join("logs").join("latest.log")).await;
    // The pack's runtime files; the launcher downloads them again
    instance.layout.exclude = vec!["bin".to_string()];
    Some(instance)
}

/// Technic names packs on its website; their slugs read well enough
/// (`tekkit-legends` as "Tekkit Legends")
fn pretty_name(slug: &str) -> String {
    slug.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}
