use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use reqwest::Method;
use tokio::sync::Mutex;

use crate::{LauncherError, LauncherResult};
use oneclient_common::paths;
use oneclient_net::RequestClient;
use oneclient_net::RequestError;
use oneclient_net::{EtagPolicy, fetch_cached};
use polyio::sha1_bytes;

use disk::DiskBudget;

mod disk;

pub const DEFAULT_IMAGE_EDGE: u32 = 1200;

pub const PREVIEW_IMAGE_EDGE: u32 = 512;
pub const BACKGROUND_IMAGE_EDGE: u32 = 2560;

/// Image urls come from untrusted remote descriptions, so cap what is fetched and decoded.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Every decoded image also stays on disk
/// one entry per (url, max_edge) pair for every image during the lifetme of the program
const MEMORY_CACHE_BUDGET: usize = 32 * 1024 * 1024;

#[derive(Debug, Default)]
struct MemoryCache {
    entries: HashMap<String, Bytes>,
    order: VecDeque<String>,
    bytes: usize,
}

impl MemoryCache {
    fn get(&mut self, key: &str) -> Option<Bytes> {
        let hit = self.entries.get(key)?.clone();
        if let Some(at) = self.order.iter().position(|k| k == key) {
            self.order.remove(at);
        }
        self.order.push_back(key.to_string());
        Some(hit)
    }

    fn remove(&mut self, key: &str) {
        if let Some(dropped) = self.entries.remove(key) {
            self.bytes -= dropped.len();
            if let Some(at) = self.order.iter().position(|k| k == key) {
                self.order.remove(at);
            }
        }
    }

    fn insert(&mut self, key: String, value: Bytes) {
        // A single oversized image must not evict the entire cache to store itself.
        if value.len() > MEMORY_CACHE_BUDGET {
            return;
        }

        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.len();
            if let Some(at) = self.order.iter().position(|k| *k == key) {
                self.order.remove(at);
            }
        }

        self.bytes += value.len();
        self.entries.insert(key.clone(), value);
        self.order.push_back(key);

        while self.bytes > MEMORY_CACHE_BUDGET {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(dropped) = self.entries.remove(&oldest) {
                self.bytes -= dropped.len();
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ImageCacheStore {
    memory: Mutex<MemoryCache>,
    disk: Arc<DiskBudget>,
}

impl ImageCacheStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    pub async fn get(
        &self,
        net: &RequestClient,
        url: &str,
        max_edge: u32,
    ) -> LauncherResult<Bytes> {
        let mem_key = Self::mem_key(url, max_edge);
        if let Some(hit) = self.memory.lock().await.get(&mem_key) {
            return Ok(hit);
        }

        let path = Self::disk_path(url, max_edge)?;

        if let Ok(bytes) = disk::read_used(path.clone()).await
            && !exceeds_edge(&bytes, max_edge)
        {
            let bytes = Bytes::from(bytes);
            self.memory.lock().await.insert(mem_key, bytes.clone());
            return Ok(bytes);
        }

        let source = Self::source_path(url)?;

        // icon unpacked for a jar is already on disk
        let raw = match paths::local_image_path(url) {
            Some(source) => Bytes::from(polyio::read(&source).await?),
            None => match polyio::read(&source).await {
                Ok(original) => Bytes::from(original),
                Err(_) => {
                    let original = download(net, url).await?;
                    if let Some(parent) = source.parent() {
                        polyio::create_dir_all(parent).await?;
                    }
                    match polyio::write_atomic(&source, &original).await {
                        Ok(()) => self.disk.grew(original.len()),
                        Err(err) => {
                            tracing::warn!("failed to persist original image for {url}: {err}");
                        }
                    }
                    original
                }
            },
        };
        let Some(bytes) = downscale_if_oversized(raw, max_edge).await else {
            polyio::remove_file(&path).await.ok();
            return Err(refused(url, "too large to decode"));
        };

        if let Some(parent) = path.parent() {
            polyio::create_dir_all(parent).await?;
        }
        match polyio::write(&path, &bytes).await {
            Ok(()) => self.disk.grew(bytes.len()),
            Err(err) => tracing::warn!("failed to persist cached image for {url}: {err}"),
        }

        self.memory.lock().await.insert(mem_key, bytes.clone());

        Ok(bytes)
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    pub async fn prefetch(
        &self,
        net: &RequestClient,
        url: &str,
        edges: &[u32],
    ) -> LauncherResult<()> {
        let mut missing = Vec::new();
        for edge in edges {
            let path = Self::disk_path(url, *edge)?;
            if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
                missing.push((*edge, path));
            }
        }

        if missing.is_empty() {
            return Ok(());
        }

        let raw = match paths::local_image_path(url) {
            Some(source) => Bytes::from(polyio::read(&source).await?),
            None => download(net, url).await?,
        };

        let edges: Vec<u32> = missing.iter().map(|(edge, _)| *edge).collect();
        let sized = downscale_each_if_oversized(raw, edges).await;

        for ((_, path), bytes) in missing.into_iter().zip(sized) {
            let Some(bytes) = bytes else {
                continue;
            };
            if let Some(parent) = path.parent() {
                polyio::create_dir_all(parent).await?;
            }
            match polyio::write(&path, &bytes).await {
                Ok(()) => self.disk.grew(bytes.len()),
                Err(err) => tracing::warn!("failed to persist prefetched image for {url}: {err}"),
            }
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    pub async fn refresh(
        &self,
        net: &RequestClient,
        url: &str,
        edges: &[u32],
    ) -> LauncherResult<()> {
        ensure_fetchable(net, url)?;

        let source = Self::source_path(url)?;
        if let Some(parent) = source.parent() {
            polyio::create_dir_all(parent).await?;
        }

        let Some(fetched) = fetch_cached(net, url, &source, EtagPolicy::CommitNow).await? else {
            return self.prefetch(net, url, edges).await;
        };

        if fetched.bytes.len() > MAX_IMAGE_BYTES {
            return Err(refused(url, "body is too large"));
        }

        if fetched.changed {
            self.disk.grew(fetched.bytes.len());
        }

        let mut stale = Vec::new();
        for edge in edges {
            let path = Self::disk_path(url, *edge)?;
            if fetched.changed || !tokio::fs::try_exists(&path).await.unwrap_or(false) {
                stale.push((*edge, path));
            }
        }

        if stale.is_empty() {
            return Ok(());
        }

        let raw = Bytes::from(fetched.bytes);
        let edges: Vec<u32> = stale.iter().map(|(edge, _)| *edge).collect();
        let sized = downscale_each_if_oversized(raw, edges).await;

        for ((edge, path), bytes) in stale.into_iter().zip(sized) {
            let Some(bytes) = bytes else {
                continue;
            };
            if let Some(parent) = path.parent() {
                polyio::create_dir_all(parent).await?;
            }
            if let Err(err) = polyio::write(&path, &bytes).await {
                tracing::warn!("failed to persist refreshed image for {url}: {err}");
                continue;
            }
            self.disk.grew(bytes.len());
            self.memory.lock().await.remove(&Self::mem_key(url, edge));
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    pub async fn ensure_on_disk(
        &self,
        net: &RequestClient,
        url: &str,
        max_edge: u32,
    ) -> LauncherResult<PathBuf> {
        let path = Self::disk_path(url, max_edge)?;
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            // The caller copies the file later, so it must not be the next one to go
            disk::mark_used(path.clone()).await;
            return Ok(path);
        }

        self.prefetch(net, url, &[max_edge]).await?;

        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            Ok(path)
        } else {
            Err(refused(url, "the image could not be cached on disk"))
        }
    }

    fn mem_key(url: &str, max_edge: u32) -> String {
        format!("{max_edge}|{url}")
    }

    fn source_path(url: &str) -> LauncherResult<PathBuf> {
        let name = format!("{}.source", sha1_bytes(url.as_bytes()));
        Ok(paths::images_cache_dir()?.join(name))
    }

    fn disk_path(url: &str, max_edge: u32) -> LauncherResult<PathBuf> {
        let mut name = sha1_bytes(url.as_bytes());
        name.push('_');
        name.push_str(&max_edge.to_string());
        if let Some(ext) = extension_from_url(url) {
            name.push('.');
            name.push_str(&ext);
        }
        Ok(paths::images_cache_dir()?.join(name))
    }
}

static DECODE_LIMIT: std::sync::LazyLock<tokio::sync::Semaphore> =
    std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(2));

async fn downscale_if_oversized(bytes: Bytes, max_edge: u32) -> Option<Bytes> {
    if max_edge == 0 {
        return Some(bytes);
    }

    downscale_each_if_oversized(bytes, vec![max_edge]).await.pop().flatten()
}

fn exceeds_edge(bytes: &[u8], max_edge: u32) -> bool {
    max_edge != 0
        && image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
            .is_some_and(|(w, h)| w.max(h) > max_edge)
}

/// Icons come out of user supplied jars so the decoder gets a ceiling rather
/// than whatever the file's header claims
pub const MAX_DECODE_EDGE: u32 = 8192;
pub const MAX_DECODE_ALLOC: u64 = 128 * 1024 * 1024;

fn decode_limited(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    reader.limits(limits);

    reader
        .with_guessed_format()?
        .decode()
        .inspect_err(|err| tracing::warn!("refused to decode an image: {err}"))
}

fn encode_downscaled(img: &image::DynamicImage, max_edge: u32) -> Option<Bytes> {
    let resized = img.resize(max_edge, max_edge, image::imageops::FilterType::Lanczos3);

    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    if resized.color().has_alpha() {
        resized
            .write_to(&mut cursor, image::ImageFormat::Png)
            .ok()?;
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 85)
            .encode_image(&resized)
            .ok()?;
    }

    Some(Bytes::from(out))
}

fn downscale_each(bytes: &Bytes, edges: &[u32]) -> Vec<Option<Bytes>> {
    let img = match decode_limited(bytes) {
        Ok(img) => img,
        Err(image::ImageError::Limits(_)) => return vec![None; edges.len()],
        Err(_) => return vec![Some(bytes.clone()); edges.len()],
    };

    edges
        .iter()
        .map(|edge| {
            if img.width().max(img.height()) <= *edge {
                Some(bytes.clone())
            } else {
                encode_downscaled(&img, *edge)
            }
        })
        .collect()
}

async fn downscale_each_if_oversized(bytes: Bytes, edges: Vec<u32>) -> Vec<Option<Bytes>> {
    let _permit = DECODE_LIMIT.acquire().await;
    let count = edges.len();

    tokio::task::spawn_blocking(move || downscale_each(&bytes, &edges))
        .await
        .unwrap_or_else(|_| vec![None; count])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Bytes {
        let mut out = Vec::new();
        image::RgbaImage::new(w, h)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        Bytes::from(out)
    }

    #[test]
    fn downscale_each_refuses_oversized_and_passes_unknown() {
        let huge = png(MAX_DECODE_EDGE + 1, 1);
        assert!(exceeds_edge(&huge, 384));
        assert_eq!(downscale_each(&huge, &[384]), vec![None]);

        let small = png(10, 10);
        assert_eq!(downscale_each(&small, &[384]), vec![Some(small.clone())]);
        assert!(!exceeds_edge(&small, 384));

        let unknown = Bytes::from_static(b"RIFF\0\0\0\0WEBPVP8 ");
        assert_eq!(downscale_each(&unknown, &[384]), vec![Some(unknown.clone())]);
    }
}

#[tracing::instrument(level = "debug", skip(net))]
fn ensure_fetchable(net: &RequestClient, url: &str) -> LauncherResult<reqwest::Url> {
    let parsed: reqwest::Url = url.parse().map_err(RequestError::from)?;

    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(refused(url, "unsupported scheme"));
    }
    // SSRF guard: refuse non-public hosts unless the user deliberately
    // configured that host as the custom API endpoint / meta URL base,
    // which is what makes `localhost` dev backends reachable
    if !is_public_host(&parsed) && !net.config().allows_host(&parsed) {
        return Err(refused(url, "host is not public"));
    }

    Ok(parsed)
}

async fn download(net: &RequestClient, url: &str) -> LauncherResult<Bytes> {
    let parsed = ensure_fetchable(net, url)?;

    let request = reqwest::Request::new(Method::GET, parsed);
    let mut res = net.send(request).await?;

    if res
        .content_length()
        .is_some_and(|len| len > MAX_IMAGE_BYTES as u64)
    {
        return Err(refused(url, "declared body is too large"));
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(RequestError::from)? {
        if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
            return Err(refused(url, "body is too large"));
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(Bytes::from(bytes))
}

fn refused(url: &str, reason: &str) -> LauncherError {
    LauncherError::StdIoError(std::io::Error::other(format!(
        "refused to fetch image {url}: {reason}"
    )))
}

fn is_public_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');

    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return is_public_ip(ip);
    }

    let host = host.to_ascii_lowercase();
    host != "localhost" && !host.ends_with(".localhost")
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 0x40)
        }
        std::net::IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_public_ip(ip.into()),
            None => {
                !(ip.is_loopback()
                    || ip.is_unspecified()
                    || (ip.segments()[0] & 0xfe00) == 0xfc00
                    || (ip.segments()[0] & 0xffc0) == 0xfe80)
            }
        },
    }
}

fn extension_from_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.')?.1;
    if ext.is_empty() || ext.len() > 5 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}
