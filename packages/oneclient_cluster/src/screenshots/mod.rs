use std::path::{Path, PathBuf};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::cluster::Cluster;
use crate::error::ClusterResult;
use oneclient_common::paths;

#[derive(Debug, Error)]
pub enum ScreenshotsError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("path is not inside a cluster directory: {0}")]
    InvalidPath(String),
    #[error("failed to move file to trash: {0}")]
    Trash(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenshotInfo {
    pub name: String,
    pub size_bytes: u64,
    pub created: DateTime<Utc>,
    pub resolution: Option<(u32, u32)>,
    pub path: PathBuf,
}

fn is_image(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")
}

fn ensure_in_clusters(path: &Path) -> ClusterResult<PathBuf> {
    polyio::ensure_under(
        path,
        [
            paths::clusters_dir()?,
            paths::shared_minecraft_dir()?,
            paths::shared_groups_dir()?,
        ],
    )?
    .ok_or_else(|| ScreenshotsError::InvalidPath(path.display().to_string()).into())
}

#[tracing::instrument(level = "debug", skip(cluster), fields(cluster_id = cluster.id))]
pub fn list_cluster_screenshots(cluster: &Cluster) -> ClusterResult<Vec<ScreenshotInfo>> {
    let dir = cluster.game_dir()?.join("screenshots");
    let mut out = Vec::new();

    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(out);
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };

        if !is_image(name) {
            continue;
        }

        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };

        if !meta.is_file() {
            continue;
        }

        let created = meta
            .created()
            .or_else(|_| meta.modified())
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now());

        let resolution = image::image_dimensions(&path).ok();

        out.push(ScreenshotInfo {
            name: name.to_string(),
            size_bytes: meta.len(),
            created,
            resolution,
            path,
        });
    }

    out.sort_by_key(|s| std::cmp::Reverse(s.created));
    Ok(out)
}

#[tracing::instrument(level = "debug")]
pub fn load_screenshot(path: &Path, max_edge: Option<u32>) -> ClusterResult<Bytes> {
    load_picked_image(&ensure_in_clusters(path)?, max_edge)
}

pub fn load_picked_image(path: &Path, max_edge: Option<u32>) -> ClusterResult<Bytes> {
    let raw = std::fs::read(path).map_err(ScreenshotsError::Io)?;
    let resized = max_edge.and_then(|edge| thumbnail(&raw, edge));
    // The UI draws PNG and JPEG; anything else (the WebP icons other
    // launchers keep) is turned into a PNG, or it would not show at all
    Ok(resized
        .or_else(|| (!drawable(&raw)).then(|| as_png(&raw)).flatten())
        .unwrap_or_else(|| Bytes::from(raw)))
}

fn drawable(raw: &[u8]) -> bool {
    matches!(
        image::guess_format(raw),
        Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg) | Err(_)
    )
}

fn as_png(raw: &[u8]) -> Option<Bytes> {
    let img = image::load_from_memory(raw).ok()?;
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(Bytes::from(out))
}

pub(crate) fn thumbnail(raw: &[u8], max_edge: u32) -> Option<Bytes> {
    let img = image::load_from_memory(raw).ok()?;
    if img.width().max(img.height()) <= max_edge {
        return None;
    }
    let resized = img.resize(max_edge, max_edge, image::imageops::FilterType::Triangle);

    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    resized
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    Some(Bytes::from(out))
}

#[tracing::instrument(level = "debug")]
pub fn delete_screenshot(path: &Path) -> ClusterResult<()> {
    let path = ensure_in_clusters(path)?;

    // TODO maybe async?
    match trash::delete(&path) {
        Ok(()) => Ok(()),
        Err(err) => Err(ScreenshotsError::Trash(err.to_string()).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_png(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);

        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oneclient-picked-{tag}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cover.png");

        let image = image::RgbImage::new(4, 3);
        image.save(&path).unwrap();

        path
    }

    #[test]
    fn a_file_the_user_picked_outside_the_launcher_folders_still_loads() {
        let path = scratch_png("outside");

        let bytes = load_picked_image(&path, None).expect("a picked file reads");
        assert!(!bytes.is_empty());

        assert!(
            load_screenshot(&path, None).is_err(),
            "the screenshot loader must keep refusing paths outside the launcher folders"
        );
    }

    #[test]
    fn a_missing_picked_file_is_an_error_not_an_empty_image() {
        let missing = std::env::temp_dir().join("oneclient-picked-missing-does-not-exist.png");

        assert!(load_picked_image(&missing, None).is_err());
    }

    #[test]
    fn a_webp_icon_comes_back_as_a_png() {
        let png = scratch_png("webp");
        let webp = png.with_file_name("icon.webp");
        image::open(&png).unwrap().save(&webp).unwrap();

        for edge in [None, Some(64)] {
            let bytes = load_picked_image(&webp, edge).expect("a webp icon reads");
            assert_eq!(
                image::guess_format(&bytes).ok(),
                Some(image::ImageFormat::Png)
            );
        }
    }
}
