use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::file_content::url_handler_entry;
use crate::scheme;

fn handler_name() -> String {
    format!("{}-url-handler.desktop", scheme())
}

fn applications_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.data_dir().join("applications"))
}

pub fn register(exe: &Path) -> Result<()> {
    if std::env::var_os("FLATPAK_ID").is_some() {
        return Ok(());
    }

    let dir = applications_dir().context("no user data directory")?;
    let path = dir.join(handler_name());
    let entry = url_handler_entry(exe, scheme(), oneclient_common::identity::current().binary);

    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == entry) {
        return Ok(());
    }

    std::fs::create_dir_all(&dir)?;
    std::fs::write(&path, entry)?;
    announce(&dir);

    tracing::info!(scheme = scheme(), "registered the url scheme");
    Ok(())
}

fn announce(dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(dir)
        .output();
    let _ = std::process::Command::new("xdg-mime")
        .args([
            "default",
            &handler_name(),
            &format!("x-scheme-handler/{}", scheme()),
        ])
        .output();
}

pub fn is_registered() -> bool {
    applications_dir().is_some_and(|dir| dir.join(handler_name()).is_file())
}
