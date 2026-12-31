use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use oneclient_common::paths;
use parking_lot::Mutex;
use polyio::sha1_bytes;

use crate::state::LauncherState;

const MAX_DISK_BYTES: u64 = 512 * 1024 * 1024;

/// How old a file's timestamp gets before a read renews it, so most reads write nothing
const RENEW_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

const HASH_LEN: usize = 40;

static CLAIMED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

pub(crate) fn wait_for_deletion() {
    drop(CLAIMED.lock());
}

pub(crate) async fn prune_unused(state: &LauncherState) {
    tokio::task::spawn_blocking(sweep_unfinished_writes)
        .await
        .ok();

    let known_before = state.versions.has_both_manifests().await;
    let art = crate::versions::version_art_urls(state).await;
    if !known_before || !state.versions.has_both_manifests().await {
        tracing::debug!("not pruning the image cache; the version art is not fully known");
        return;
    }
    let protected: HashSet<String> = art.iter().map(|url| sha1_bytes(url.as_bytes())).collect();

    let pass = tokio::task::spawn_blocking(move || {
        let dir = paths::images_cache_dir().map_err(std::io::Error::other)?;
        prune(
            &dir,
            &protected,
            MAX_DISK_BYTES,
            crate::relocate::in_progress,
        )
    });
    match pass.await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::debug!("could not prune the image cache: {err}"),
        Err(err) => tracing::warn!("image cache pruning failed: {err}"),
    }
}

fn sweep_unfinished_writes() {
    let _guard = CLAIMED.lock();
    if crate::relocate::in_progress() {
        return;
    }
    let Ok(dir) = paths::images_cache_dir() else {
        return;
    };
    let sweep = polyio::sweep_temp_files(dir);
    if let Err(err) = tokio::runtime::Handle::current().block_on(sweep) {
        tracing::debug!("could not sweep unfinished image writes: {err}");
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

pub(super) async fn claim(path: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || {
        CLAIMED.lock().insert(path.clone());
        let exists = path.exists();
        if exists {
            renew(&path);
        }
        exists
    })
    .await
    .unwrap_or(false)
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

fn prune(
    dir: &Path,
    protected: &HashSet<String>,
    limit: u64,
    stop: impl Fn() -> bool,
) -> std::io::Result<()> {
    let mut files = Vec::new();
    let mut total = 0u64;

    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let Some(hash) = name.to_str().and_then(cache_hash) else {
            continue;
        };
        if protected.contains(hash) {
            continue;
        }
        // Describes the entry itself, so a link never counts as a file
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }

        total += metadata.len();
        files.push((
            metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            metadata.len(),
            entry.path(),
        ));
    }

    files.sort_unstable_by_key(|(modified, ..)| *modified);

    let mut deleted = 0usize;
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        let claimed = CLAIMED.lock();
        if stop() {
            break;
        }
        if claimed.contains(&path) {
            continue;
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

    if deleted > 0 {
        tracing::info!(deleted, left = total, "pruned the image cache");
    }
    Ok(())
}

/// Any other name is not ours to delete.
fn cache_hash(name: &str) -> Option<&str> {
    let (hash, suffix) = name.split_at_checked(HASH_LEN)?;
    if !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }

    if matches!(suffix, ".source" | ".source.etag") {
        return Some(hash);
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

    (edge_ok && ext_ok).then_some(hash)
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

        prune(dir.path(), &HashSet::new(), 200, || false).unwrap();
        assert_eq!(names(dir.path()), [recent, newest]);
    }

    #[test]
    fn prune_leaves_a_cache_within_the_limit_alone() {
        let dir = ScratchDir::new("images_prune_within");
        let name = format!("{}.source", hash('a'));
        put(dir.path(), &name, 300, 400);

        prune(dir.path(), &HashSet::new(), 300, || false).unwrap();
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
        assert_eq!(cache_hash(&format!("{a}_256.")), None);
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

        prune(dir.path(), &HashSet::new(), 0, || false).unwrap();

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

        prune(dir.path(), &HashSet::new(), 0, || false).unwrap();
        assert_eq!(names(dir.path()), [link]);
        assert_eq!(names(outside.path()), ["world.dat"]);
    }

    #[test]
    fn prune_keeps_version_art_outside_the_limit() {
        let dir = ScratchDir::new("images_prune_art");
        let art = hash('a');
        let protected = HashSet::from([art.clone()]);
        let art = [format!("{art}.source"), format!("{art}_512.webp")];
        for name in &art {
            put(dir.path(), name, 1000, 400);
        }
        let recent = format!("{}.source", hash('b'));
        let old = format!("{}.source", hash('c'));
        put(dir.path(), &recent, 100, 1);
        put(dir.path(), &old, 100, 2);

        prune(dir.path(), &protected, 100, || false).unwrap();
        let [source, sized] = art;
        assert_eq!(names(dir.path()), [source, sized, recent]);
    }

    #[tokio::test]
    async fn prune_keeps_a_claimed_file_even_when_it_is_read_only() {
        let dir = ScratchDir::new("images_prune_claimed");
        let claimed = format!("{}_256.png", hash('a'));
        put(dir.path(), &claimed, 100, 400);
        put(dir.path(), &format!("{}_256.png", hash('b')), 100, 1);
        let path = dir.join(&claimed);
        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();

        assert!(claim(path.clone()).await);
        assert!(!claim(dir.join("missing")).await);
        prune(dir.path(), &HashSet::new(), 0, || false).unwrap();
        assert_eq!(names(dir.path()), [claimed]);

        std::fs::set_permissions(&path, writable).unwrap();
    }

    #[test]
    fn prune_stops_when_told_to() {
        let dir = ScratchDir::new("images_prune_stop");
        let name = format!("{}.source", hash('a'));
        put(dir.path(), &name, 100, 400);

        prune(dir.path(), &HashSet::new(), 0, || true).unwrap();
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

        prune(dir.path(), &HashSet::new(), 0, || false).unwrap();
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

        prune(dir.path(), &HashSet::new(), 100, || false).unwrap();
        assert_eq!(names(dir.path()), [used]);
    }
}
