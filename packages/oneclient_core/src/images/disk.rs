use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use oneclient_common::paths;

const MAX_DISK_BYTES: u64 = 512 * 1024 * 1024;

/// Pruning goes well below the limit so the next few images do not trigger another pass
const PRUNED_DISK_BYTES: u64 = MAX_DISK_BYTES / 4 * 3;

/// Keeps the pass away from launcher start and lets a burst of downloads share one pass
const PRUNE_DELAY: Duration = Duration::from_secs(2 * 60);

/// How old a file's timestamp gets before a read renews it, so most reads write nothing
const RENEW_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

const HASH_LEN: usize = 40;

#[derive(Debug)]
pub(super) struct DiskBudget {
    /// Counts as full until the first pass has measured the folder
    bytes: AtomicU64,
    scheduled: AtomicBool,
}

impl Default for DiskBudget {
    fn default() -> Self {
        Self {
            bytes: AtomicU64::new(MAX_DISK_BYTES),
            scheduled: AtomicBool::new(false),
        }
    }
}

impl DiskBudget {
    /// Schedules a background pass once the cache may be over its limit
    pub(super) fn grew(self: &Arc<Self>, written: usize) {
        if !self.claim_pass(written as u64) {
            return;
        }

        let budget = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(PRUNE_DELAY).await;

            let pass = tokio::task::spawn_blocking(|| {
                let dir = paths::images_cache_dir().map_err(std::io::Error::other)?;
                // Moving the data folder fails if a file it listed disappears
                prune(
                    &dir,
                    MAX_DISK_BYTES,
                    PRUNED_DISK_BYTES,
                    crate::relocate::in_progress,
                )
            });
            match pass.await {
                Ok(Ok(left)) => budget.bytes.store(left, Ordering::Relaxed),
                Ok(Err(err)) => tracing::debug!("could not prune the image cache: {err}"),
                Err(err) => tracing::warn!("image cache pruning failed: {err}"),
            }
            budget.scheduled.store(false, Ordering::Release);
        });
    }

    fn claim_pass(&self, written: u64) -> bool {
        let total = self.bytes.fetch_add(written, Ordering::Relaxed) + written;
        total > MAX_DISK_BYTES && !self.scheduled.swap(true, Ordering::AcqRel)
    }
}

/// Reads a cached file and marks it as recently used, without making the caller wait for that
pub(super) async fn read_used(path: PathBuf) -> std::io::Result<Vec<u8>> {
    let source = path.clone();
    let (bytes, modified) = tokio::task::spawn_blocking(move || {
        let mut file = File::open(&source)?;
        let modified = file.metadata()?.modified()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        std::io::Result::Ok((bytes, modified))
    })
    .await
    .map_err(std::io::Error::other)??;

    if modified.elapsed().map_or(true, |age| age > RENEW_AFTER) {
        tokio::task::spawn_blocking(move || renew(&path));
    }
    Ok(bytes)
}

pub(super) async fn mark_used(path: PathBuf) {
    tokio::task::spawn_blocking(move || renew(&path)).await.ok();
}

fn renew(path: &Path) {
    let renewed = File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(SystemTime::now()));
    if let Err(err) = renewed {
        tracing::debug!(path = %path.display(), "could not mark a cached image as used: {err}");
    }
}

/// Deletes the least recently used images until `keep` bytes are left when the cache is over
/// `limit`, and returns the bytes that remain
fn prune(dir: &Path, limit: u64, keep: u64, stop: impl Fn() -> bool) -> std::io::Result<u64> {
    let mut files = Vec::new();
    let mut refreshed = HashSet::new();
    let mut total = 0u64;

    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let Some((hash, suffix)) = name.to_str().and_then(split_cache_name) else {
            continue;
        };
        // Describes the entry itself, so a link never counts as a file
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }

        if suffix == ".source.etag" {
            refreshed.insert(hash.to_string());
        }
        total += metadata.len();
        files.push((
            metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            metadata.len(),
            hash.to_string(),
            entry.path(),
        ));
    }

    if total <= limit {
        return Ok(total);
    }

    // Only version art is fetched with an ETag, and it has to stay available offline
    files.retain(|(_, _, hash, _)| !refreshed.contains(hash));
    files.sort_unstable_by_key(|(modified, ..)| *modified);

    let mut deleted = 0usize;
    for (_, size, _, path) in files {
        if total <= keep || stop() {
            break;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                total -= size;
                deleted += 1;
            }
            Err(err) => {
                tracing::debug!(path = %path.display(), "could not delete a cached image: {err}");
            }
        }
    }

    tracing::info!(deleted, left = total, "pruned the image cache");
    Ok(total)
}

/// Splits `<sha1>.source`, `<sha1>.source.etag` and `<sha1>_<edge>[.ext]` after the hash.
/// Any other name is not ours to delete.
fn split_cache_name(name: &str) -> Option<(&str, &str)> {
    let (hash, suffix) = name.split_at_checked(HASH_LEN)?;
    if !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }

    if matches!(suffix, ".source" | ".source.etag") {
        return Some((hash, suffix));
    }

    let sized = suffix.strip_prefix('_')?;
    let (edge, ext) = match sized.split_once('.') {
        Some((edge, ext)) => (edge, Some(ext)),
        None => (sized, None),
    };
    let edge_ok = !edge.is_empty() && edge.bytes().all(|b| b.is_ascii_digit());
    let ext_ok = ext.is_none_or(|ext| {
        (1..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    });

    (edge_ok && ext_ok).then_some((hash, suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use polyio::testing::ScratchDir;

    fn hash(digit: char) -> String {
        digit.to_string().repeat(HASH_LEN)
    }

    /// `age` is in days
    fn put(dir: &Path, name: &str, len: usize, age: u64) {
        let path = dir.join(name);
        std::fs::write(&path, vec![0; len]).unwrap();
        let modified = SystemTime::now() - Duration::from_secs(age * 24 * 60 * 60);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn prune_deletes_the_oldest_images_and_keeps_the_newest() {
        let dir = ScratchDir::new("images_prune_order");
        let oldest = format!("{}.source", hash('a'));
        let old = format!("{}_1600.gif", hash('b'));
        let recent = format!("{}_256", hash('c'));
        let newest = format!("{}_384.webp", hash('d'));
        put(dir.path(), &newest, 100, 1);
        put(dir.path(), &oldest, 100, 40);
        put(dir.path(), &recent, 100, 2);
        put(dir.path(), &old, 100, 30);

        assert_eq!(prune(dir.path(), 300, 200, || false).unwrap(), 200);
        assert_eq!(names(dir.path()), [recent, newest]);
    }

    #[test]
    fn prune_leaves_a_cache_within_the_limit_alone() {
        let dir = ScratchDir::new("images_prune_within");
        let name = format!("{}.source", hash('a'));
        put(dir.path(), &name, 300, 400);

        assert_eq!(prune(dir.path(), 300, 0, || false).unwrap(), 300);
        assert_eq!(names(dir.path()), [name]);
    }

    #[test]
    fn prune_only_touches_the_caches_own_files() {
        let dir = ScratchDir::new("images_prune_foreign");
        let a = hash('a');
        let foreign = [
            "notes.txt".to_string(),
            a.clone(),
            format!("{a}.png"),
            format!("{a}_.png"),
            format!("{a}_+256.png"),
            format!("{a}_256.toolong"),
            format!("{a}_256.png.bak"),
            format!("{}_256.png", hash('g')),
            format!("{}_256.png", &a[1..]),
            format!(".{a}.source.1.2.tmp"),
        ];
        // Windows drops the trailing dot when it creates such a file
        assert_eq!(split_cache_name(&format!("{a}_256.")), None);
        for name in &foreign {
            put(dir.path(), name, 100, 400);
        }

        let local = dir.join("local");
        std::fs::create_dir(&local).unwrap();
        let icon = format!("{}.source", hash('b'));
        put(&local, &icon, 100, 400);
        let folder = format!("{}_512.png", hash('c'));
        std::fs::create_dir(dir.join(&folder)).unwrap();
        put(&dir.join(&folder), &icon, 100, 400);

        for name in [".source", "_0", "_256", "_1600.gif", "_2560.webp"] {
            put(dir.path(), &format!("{}{name}", hash('d')), 100, 400);
        }

        assert_eq!(prune(dir.path(), 0, 0, || false).unwrap(), 0);

        let mut expected = foreign.to_vec();
        expected.extend(["local".to_string(), folder.clone()]);
        expected.sort();
        assert_eq!(names(dir.path()), expected);
        assert_eq!(names(&local), std::slice::from_ref(&icon));
        assert_eq!(names(&dir.join(&folder)), [icon]);
    }

    #[cfg(unix)]
    #[test]
    fn prune_does_not_follow_links() {
        let dir = ScratchDir::new("images_prune_links");
        let outside = ScratchDir::new("images_prune_links_target");
        put(outside.path(), "world.dat", 100, 400);
        let link = format!("{}.source", hash('a'));
        std::os::unix::fs::symlink(outside.join("world.dat"), dir.join(&link)).unwrap();

        assert_eq!(prune(dir.path(), 0, 0, || false).unwrap(), 0);
        assert_eq!(names(dir.path()), [link]);
        assert_eq!(names(outside.path()), ["world.dat"]);
    }

    #[test]
    fn prune_keeps_version_art() {
        let dir = ScratchDir::new("images_prune_art");
        let art = hash('a');
        let art = [
            format!("{art}.source"),
            format!("{art}.source.etag"),
            format!("{art}_512.webp"),
        ];
        for name in &art {
            put(dir.path(), name, 100, 400);
        }
        put(dir.path(), &format!("{}.source", hash('b')), 100, 1);

        assert_eq!(prune(dir.path(), 0, 0, || false).unwrap(), 300);
        assert_eq!(names(dir.path()), art);
    }

    #[test]
    fn prune_stops_when_told_to() {
        let dir = ScratchDir::new("images_prune_stop");
        let name = format!("{}.source", hash('a'));
        put(dir.path(), &name, 100, 400);

        assert_eq!(prune(dir.path(), 0, 0, || true).unwrap(), 100);
        assert_eq!(names(dir.path()), [name]);
    }

    #[cfg(windows)]
    #[test]
    fn prune_skips_a_file_that_is_in_use() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = ScratchDir::new("images_prune_in_use");
        let busy = format!("{}.source", hash('a'));
        put(dir.path(), &busy, 100, 400);
        put(dir.path(), &format!("{}.source", hash('b')), 100, 1);
        let _held = File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join(&busy))
            .unwrap();

        assert_eq!(prune(dir.path(), 0, 0, || false).unwrap(), 100);
        assert_eq!(names(dir.path()), [busy]);
    }

    #[tokio::test]
    async fn a_read_image_outlives_a_newer_unused_one() {
        let dir = ScratchDir::new("images_prune_used");
        let used = format!("{}_256.png", hash('a'));
        let unused = format!("{}_256.png", hash('b'));
        put(dir.path(), &used, 100, 40);
        put(dir.path(), &unused, 100, 5);

        assert_eq!(read_used(dir.join(&used)).await.unwrap().len(), 100);
        let renewed = || {
            let modified = std::fs::metadata(dir.join(&used)).unwrap().modified();
            modified.unwrap().elapsed().unwrap_or_default() < RENEW_AFTER
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            while !renewed() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        assert_eq!(prune(dir.path(), 100, 100, || false).unwrap(), 100);
        assert_eq!(names(dir.path()), [used]);
    }

    #[test]
    fn passes_run_only_when_over_the_limit_and_one_at_a_time() {
        let budget = DiskBudget::default();
        assert!(budget.claim_pass(1));
        assert!(!budget.claim_pass(1));

        budget.bytes.store(PRUNED_DISK_BYTES, Ordering::Relaxed);
        budget.scheduled.store(false, Ordering::Relaxed);
        assert!(!budget.claim_pass(MAX_DISK_BYTES - PRUNED_DISK_BYTES));
        assert!(budget.claim_pass(1));
    }
}
