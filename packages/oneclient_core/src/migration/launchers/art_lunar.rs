//! Lunar shows each version on a poster it downloads, and keeps in its web
//! cache: one index block per download (`data_1`, Chromium's block file
//! format) with the address it came from and the file its body is in

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::art::keep;

/// What a poster's address ends with: `.../versions/thumbnails/1_21.png`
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

/// Lunar's posters by series, copied into `cache`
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

/// A poster's series, body file and size, when that is what the entry is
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, file: u32, size: u32) -> Vec<u8> {
        let mut block = vec![0; BLOCK];
        block[32..36].copy_from_slice(&(key.len() as u32).to_le_bytes());
        block[44..48].copy_from_slice(&size.to_le_bytes());
        block[60..64].copy_from_slice(&(0x8000_0000 | file).to_le_bytes());
        block[96..96 + key.len()].copy_from_slice(key.as_bytes());
        block
    }

    #[test]
    fn versions_have_lunars_series() {
        assert_eq!(series("1.21.11").as_deref(), Some("1.21"));
        assert_eq!(series("1.8.9").as_deref(), Some("1.8"));
        assert_eq!(series("26.2").as_deref(), Some("26"));
        assert_eq!(series("1"), None);
        assert_eq!(series("snapshot"), None);
    }

    #[tokio::test]
    async fn posters_come_from_lunars_own_cache() {
        let dir = polyio::tempdir().await.unwrap();
        let (web, cache) = (dir.dir_path().join("web"), dir.dir_path().join("cache"));
        polyio::create_dir_all(&web).await.unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(3, 4)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let size = png.len() as u32;
        let at = |name: &str| format!("1/0/https://images.example{ADDRESS}{name}");

        let mut index = vec![0; HEADER];
        index.extend(entry(&at("1_21.png"), 0x2d, size));
        // Not pictures, not posters, not there, or not a plain name
        index.extend(entry(&at("26.png"), 0x2c, 5));
        index.extend(entry("1/0/https://images.example/other.png", 0x2d, size));
        index.extend(entry(&at("1_8.png"), 0x99, size));
        index.extend(entry(&at("../../1.png"), 0x2d, size));
        index.extend([0xff; 100]);
        polyio::write(web.join("data_1"), index).await.unwrap();
        polyio::write(web.join("f_00002d"), png.clone())
            .await
            .unwrap();
        polyio::write(web.join("f_00002c"), b"hello".to_vec())
            .await
            .unwrap();

        let found = posters_from(&web, &cache).await;
        assert_eq!(found.keys().collect::<Vec<_>>(), ["1.21"]);
        assert_eq!(polyio::read(&found["1.21"]).await.unwrap(), png);
    }

    #[test]
    fn a_broken_entry_is_no_poster() {
        let mut broken = entry("1/0/x/versions/thumbnails/26.png", 1, 1);
        broken[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(poster(&broken), None);
        assert_eq!(poster(&[]), None);
    }
}
