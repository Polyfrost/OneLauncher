//! Lunar shows each version on a poster it downloads, and keeps in its web
//! cache: one index block per download (`data_1`, Chromium's block file
//! format) with the address it came from and the file its body is in

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::art::keep;

const ADDRESS: &str = "/versions/thumbnails/";
const HEADER: usize = 8192;
const BLOCK: usize = 256;
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_POSTER_BYTES: u64 = 8 * 1024 * 1024;

/// The series Lunar puts a version under: `1.21` for 1.21.11, `26` for 26.2
pub(super) fn series(version: &str) -> Option<String> {
    let mut parts = version.split('.').map(|part| {
        let digits = part
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(part.len());
        part[..digits].parse::<u32>().ok()
    });
    match parts.next()?? {
        1 => Some(format!("1.{}", parts.next()??)),
        year => Some(year.to_string()),
    }
}

pub(super) async fn posters(cache: &Path) -> HashMap<String, PathBuf> {
    match web_cache() {
        Some(dir) => posters_from(&dir, cache).await,
        None => HashMap::new(),
    }
}

fn web_cache() -> Option<PathBuf> {
    let config = directories::BaseDirs::new()?.config_dir().to_path_buf();
    let dir = config.join("lunarclient").join("Cache").join("Cache_Data");
    dir.is_dir().then_some(dir)
}

async fn posters_from(dir: &Path, cache: &Path) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    let Some(index) = read_up_to(&dir.join("data_1"), MAX_INDEX_BYTES).await else {
        return found;
    };
    for entry in index.get(HEADER..).unwrap_or_default().chunks_exact(BLOCK) {
        let Some((series, file, size)) = poster(entry) else {
            continue;
        };
        // Named by size too, so a new poster takes an old one's place
        let out = cache.join(format!("{series}-{size}.png"));
        if !out.is_file() {
            let body = dir.join(format!("f_{file:06x}"));
            let Some(bytes) = read_up_to(&body, MAX_POSTER_BYTES).await else {
                continue;
            };
            if bytes.len() != size
                || image::guess_format(&bytes).is_err()
                || keep(&out, bytes).await.is_none()
            {
                continue;
            }
        }
        found.insert(series, out);
    }
    found
}

async fn read_up_to(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let size = tokio::fs::metadata(path).await.ok()?.len();
    if size > limit {
        return None;
    }
    polyio::read(path).await.ok()
}

fn poster(entry: &[u8]) -> Option<(String, u32, usize)> {
    let number = |at: usize| Some(u32::from_le_bytes(entry.get(at..at + 4)?.try_into().ok()?));
    let length = usize::try_from(number(32)?).ok()?;
    let key = std::str::from_utf8(entry.get(96..96usize.checked_add(length)?)?).ok()?;
    let (_, name) = key.split_once(ADDRESS)?;
    let series = name.strip_suffix(".png")?.replace('_', ".");
    if series.is_empty() || !series.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    // The body's address; its top bits say it is in a file of its own
    let address = number(60)?;
    (address >> 28 == 8).then_some((
        series,
        address & 0x0fff_ffff,
        usize::try_from(number(44)?).ok()?,
    ))
}
