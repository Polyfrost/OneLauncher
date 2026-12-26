use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::imageops::FilterType;

const PACKAGED_ICON_NAMES: &[&str] = &["oneclient_app", "org.polyfrost.OneClient", "oneclient"];

const SIZES: &[(&str, u32)] = &[
    ("32x32", 32),
    ("48x48", 48),
    ("64x64", 64),
    ("128x128", 128),
    ("256x256", 256),
    ("256x256@2", 512),
    ("512x512", 512),
];

pub fn apply(png: Option<&[u8]>, dir: &Path, _launcher: Option<&Path>) -> Result<()> {
    let theme = host_data_dir()
        .context("no user data directory")?
        .join("icons/hicolor");
    if !sync(png, dir, &theme)? {
        return Ok(());
    }

    std::fs::File::open(&theme)?.set_modified(std::time::SystemTime::now())?;
    crate::register::refresh_gnome_icons();
    if let Err(err) = refresh_kde_icons() {
        tracing::debug!("could not announce the icon change: {err}");
    }
    let _ = std::process::Command::new("kbuildsycoca6").output();
    Ok(())
}

pub fn needs_restart() -> bool {
    if std::env::var_os("FLATPAK_ID").is_some() {
        return true;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let plasma_6 = std::env::var("KDE_SESSION_VERSION").is_ok_and(|version| version == "6");
    let x11 = std::env::var_os("WAYLAND_DISPLAY").is_none();
    !desktop.split(':').any(|desktop| match desktop {
        "GNOME" | "Budgie" => true,
        "KDE" => plasma_6,
        "XFCE" | "X-Cinnamon" | "MATE" | "LXQt" => x11,
        _ => false,
    })
}

fn sync(png: Option<&[u8]>, dir: &Path, theme: &Path) -> Result<bool> {
    let mut changed = false;
    if let Some(png) = png {
        std::fs::create_dir_all(dir)?;
        let source = image::load_from_memory(png)?;
        for (_, edge) in SIZES {
            source
                .resize(*edge, *edge, FilterType::Lanczos3)
                .save(dir.join(format!("{edge}.png")))?;
        }
    }

    for (size, edge) in SIZES {
        let apps = theme.join(size).join("apps");
        let image = dir.join(format!("{edge}.png"));
        for name in PACKAGED_ICON_NAMES {
            let link = apps.join(format!("{name}.png"));
            let ours = std::fs::read_link(&link).is_ok_and(|target| target == image);
            if png.is_none() && ours {
                std::fs::remove_file(&link)?;
                changed = true;
            } else if png.is_some() && !ours && link.symlink_metadata().is_err() {
                std::fs::create_dir_all(&apps)?;
                std::os::unix::fs::symlink(&image, &link)?;
                changed = true;
            }
        }
    }
    Ok(changed)
}

fn host_data_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    if std::env::var_os("FLATPAK_ID").is_none() {
        return Some(dirs.data_dir().to_path_buf());
    }
    Some(
        std::env::var_os("HOST_XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| dirs.home_dir().join(".local/share")),
    )
}

fn refresh_kde_icons() -> zbus::Result<()> {
    const ALL_GROUPS: i32 = 0;
    zbus::blocking::Connection::session()?.emit_signal(
        None::<&str>,
        "/KIconLoader",
        "org.kde.KIconLoader",
        "iconChanged",
        &(ALL_GROUPS,),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("oneclient-app-icon-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        (root.join("config"), root.join("hicolor"))
    }

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(256, 256)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn every_package_name_and_size_is_covered_then_cleaned_up() {
        let (dir, theme) = scratch("round-trip");
        assert!(sync(Some(&png()), &dir, &theme).unwrap());
        for (size, edge) in SIZES {
            for name in PACKAGED_ICON_NAMES {
                let path = theme.join(size).join("apps").join(format!("{name}.png"));
                assert_eq!(image::image_dimensions(path).unwrap(), (*edge, *edge));
            }
        }
        assert!(!sync(Some(&png()), &dir, &theme).unwrap());

        assert!(sync(None, &dir, &theme).unwrap());
        for (size, _) in SIZES {
            let apps = theme.join(size).join("apps");
            assert_eq!(std::fs::read_dir(apps).unwrap().count(), 0);
        }
        assert!(!sync(None, &dir, &theme).unwrap());
    }

    #[test]
    fn an_icon_the_user_chose_is_kept() {
        let (dir, theme) = scratch("custom");
        let custom = theme.join("128x128/apps/oneclient_app.png");
        std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
        std::fs::write(&custom, b"custom").unwrap();

        sync(Some(&png()), &dir, &theme).unwrap();
        sync(None, &dir, &theme).unwrap();
        assert_eq!(std::fs::read(&custom).unwrap(), b"custom");
    }
}
