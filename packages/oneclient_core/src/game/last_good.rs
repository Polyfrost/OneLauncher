//! Copies of the player's settings taken after each exit
//!
//! Windows can bring recently written files back full of zero bytes after a
//! hard stop, and by then the values only exist here

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use oneclient_cluster::SYNCED_SETTINGS;
use oneclient_content::modpacks::{MAX_SETTING_FILE_BYTES, MAX_SETTING_FILES, MAX_SETTINGS_BYTES};

use super::heal::probed_files;

pub(crate) const COPIES_DIR: &str = ".oneclient/last_good";

/// An empty file here marks a copy that could not be restored, the next exit
/// moves the copy over it instead of replacing it
pub(crate) const UNRESTORED_DIR: &str = ".oneclient/unrestored";

const RETRY_DELAY: Duration = Duration::from_millis(100);
const RETRIES_PER_FILE: u32 = 5;
/// Shared by the whole launch so a disk that fails every file costs 2 seconds
const RETRIES_PER_LAUNCH: u32 = 20;

static COPYING: Mutex<()> = Mutex::new(());

/// `idle` is asked before every file so a new launch stops the copying
#[tracing::instrument(skip(idle), level = "debug")]
pub(crate) async fn keep_copies(game_dir: &Path, idle: impl Fn(&Path) -> bool + Send + 'static) {
    let game_dir = game_dir.to_path_buf();

    let copying = tokio::task::spawn_blocking(move || {
        let _copying = COPYING.lock().unwrap_or_else(PoisonError::into_inner);
        let copied = copy_changed(&game_dir, || idle(&game_dir));
        if copied > 0 {
            tracing::info!(copied, game_dir = %game_dir.display(), "kept copies of changed settings");
        }
    });
    if let Err(err) = copying.await {
        tracing::warn!(error = %err, "keeping copies of the settings failed");
    }
}

fn copy_changed(game_dir: &Path, idle: impl Fn() -> bool) -> usize {
    if !idle() {
        return 0;
    }

    let copies = game_dir.join(COPIES_DIR);
    let unrestored = game_dir.join(UNRESTORED_DIR);
    drop_orphans(game_dir, &copies, &unrestored);

    let mut copied = 0;
    let mut files = 0;
    let mut bytes = 0;

    for source in settings_files(game_dir) {
        if !idle() {
            tracing::debug!(game_dir = %game_dir.display(), "game dir taken; leaving the other copies as they are");
            break;
        }

        let Ok(relative) = source.strip_prefix(game_dir) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&source) else {
            continue;
        };
        if meta.len() > MAX_SETTING_FILE_BYTES
            || bytes + meta.len() > MAX_SETTINGS_BYTES
            || files >= MAX_SETTING_FILES
        {
            continue;
        }
        files += 1;
        bytes += meta.len();

        match copy_if_changed(
            &source,
            &copies.join(relative),
            &unrestored.join(relative),
            &meta,
        ) {
            Ok(true) => copied += 1,
            Ok(false) => {}
            Err(err) => {
                tracing::debug!(file = %source.display(), error = %err, "could not keep a copy");
            }
        }
    }

    copied
}

fn settings_files(game_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for name in SYNCED_SETTINGS {
        let path = game_dir.join(name);
        if path.is_dir() {
            files.extend(probed_files(&path, true));
        } else if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            files.push(path);
        }
    }
    files
}

fn copy_if_changed(
    source: &Path,
    copy: &Path,
    unrestored: &Path,
    meta: &fs::Metadata,
) -> std::io::Result<bool> {
    let modified = meta.modified()?;
    if fs::metadata(copy).is_ok_and(|kept| {
        kept.len() == meta.len() && kept.modified().is_ok_and(|at| at == modified)
    }) {
        return Ok(false);
    }

    let mut bytes = Vec::new();
    let mut file = fs::File::open(source)?;
    file.read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if after.len() != bytes.len() as u64 || after.modified()? != modified || is_blank(&bytes) {
        return Ok(false);
    }

    if fs::read(copy).is_ok_and(|kept| kept == bytes) {
        clear_mark(unrestored);
        // Mods that save on every exit would otherwise cost a flush each
        fs::File::options()
            .write(true)
            .open(copy)?
            .set_modified(modified)?;
        return Ok(false);
    }

    if is_marked(unrestored) && copy.exists() {
        fs::rename(copy, unrestored)?;
        tracing::warn!(
            file = %source.display(),
            kept = %unrestored.display(),
            "kept the settings that could not be restored"
        );
    }

    if let Some(parent) = copy.parent() {
        fs::create_dir_all(parent)?;
    }
    let staged = stage(copy, &bytes, modified, true)?;
    let placed = polyio::set_owner_only(&staged).and_then(|()| fs::rename(&staged, copy));
    if placed.is_err() {
        let _ = fs::remove_file(&staged);
    }
    placed.map(|()| true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Restore {
    Restored,
    NoCopy,
    Failed,
}

pub(super) struct Restorer<'a> {
    game_dir: &'a Path,
    retries: u32,
}

impl<'a> Restorer<'a> {
    pub(super) fn new(game_dir: &'a Path) -> Self {
        Self {
            game_dir,
            retries: RETRIES_PER_LAUNCH,
        }
    }

    /// `damaged` is left as it was unless this returns [`Restore::Restored`]
    pub(super) fn restore(&mut self, damaged: &Path) -> Restore {
        let Ok(relative) = damaged.strip_prefix(self.game_dir) else {
            return Restore::NoCopy;
        };
        let copy = self.game_dir.join(COPIES_DIR).join(relative);
        let unrestored = self.game_dir.join(UNRESTORED_DIR).join(relative);

        let mut attempts = 0;
        loop {
            match put_back(&copy, damaged) {
                Ok(true) => {
                    clear_mark(&unrestored);
                    return Restore::Restored;
                }
                Ok(false) => return Restore::NoCopy,
                Err(err) if attempts == RETRIES_PER_FILE || self.retries == 0 => {
                    tracing::warn!(file = %damaged.display(), error = %err, "could not restore a kept copy");
                    if let Err(err) = mark(&unrestored) {
                        tracing::warn!(file = %unrestored.display(), error = %err, "could not protect a kept copy");
                    }
                    return Restore::Failed;
                }
                Err(_) => {
                    attempts += 1;
                    self.retries -= 1;
                    std::thread::sleep(RETRY_DELAY);
                }
            }
        }
    }
}

/// `false` when there is no usable copy. Not flushed since the copy stays and
/// the launch is waiting on this
fn put_back(copy: &Path, damaged: &Path) -> std::io::Result<bool> {
    let bytes = match fs::read(copy) {
        Ok(bytes) if !is_blank(&bytes) => bytes,
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let permissions = fs::metadata(damaged)?.permissions();
    let staged = stage(damaged, &bytes, fs::metadata(copy)?.modified()?, false)?;

    // Windows refuses to rename over a read-only file
    if cfg!(windows) && permissions.readonly() {
        let mut writable = permissions.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        let _ = fs::set_permissions(damaged, writable);
    }
    let placed = fs::rename(&staged, damaged);
    if placed.is_err() {
        let _ = fs::remove_file(&staged);
    }
    let _ = fs::set_permissions(damaged, permissions);
    placed.map(|()| true)
}

fn mark(unrestored: &Path) -> std::io::Result<()> {
    if let Some(parent) = unrestored.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::File::create(unrestored).map(drop)
}

fn is_marked(unrestored: &Path) -> bool {
    fs::metadata(unrestored).is_ok_and(|meta| meta.is_file() && meta.len() == 0)
}

fn clear_mark(unrestored: &Path) {
    if is_marked(unrestored) {
        let _ = fs::remove_file(unrestored);
    }
}

/// The kept timestamp is how the next exit tells that nothing changed
fn stage(
    target: &Path,
    bytes: &[u8],
    modified: SystemTime,
    flush: bool,
) -> std::io::Result<PathBuf> {
    let staged = polyio::temp_sibling(target);
    let written = fs::File::create(&staged).and_then(|mut file| {
        file.write_all(bytes)?;
        file.set_modified(modified)?;
        if flush { file.sync_all() } else { Ok(()) }
    });
    if let Err(err) = written {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    Ok(staged)
}

fn is_blank(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

/// A missing settings folder is not proof that its files were deleted, so their
/// copies stay
fn drop_orphans(game_dir: &Path, copies: &Path, unrestored: &Path) {
    let mut dirs = vec![copies.to_path_buf()];
    let mut seen = Vec::new();

    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let copy = entry.path();
            if kind.is_dir() {
                dirs.push(copy.clone());
                seen.push(copy);
                continue;
            }

            let Ok(relative) = copy.strip_prefix(copies) else {
                continue;
            };
            let source = game_dir.join(relative);
            let root = game_dir.join(relative.components().next().unwrap_or(Component::CurDir));
            if root != source && !root.is_dir() {
                continue;
            }
            let gone = match fs::symlink_metadata(&source) {
                Ok(meta) => !meta.is_file(),
                Err(err) => err.kind() == ErrorKind::NotFound,
            };
            if gone && !is_marked(&unrestored.join(relative)) {
                let _ = fs::remove_file(&copy);
            }
        }
    }

    for dir in seen.into_iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::time::Duration;

    use polyio::testing::ScratchDir;

    use super::*;
    use crate::game::heal::clear_zeroed_files;

    fn write(dir: &ScratchDir, name: &str, bytes: &[u8]) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// Every write gets its own timestamp however coarse the file system's are
    fn rewrite(dir: &ScratchDir, name: &str, bytes: &[u8]) {
        let path = dir.join(name);
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before + Duration::from_secs(10))
            .unwrap();
    }

    /// What NTFS leaves after a hard stop: the size and time are right, the data is not
    fn zero(dir: &ScratchDir, name: &str) {
        let path = dir.join(name);
        let meta = fs::metadata(&path).unwrap();
        fs::write(&path, vec![0; meta.len() as usize]).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
    }

    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let name = path.strip_prefix(root).unwrap().to_string_lossy();
                    files.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
                }
            }
        }
        files
    }

    fn copies(dir: &ScratchDir) -> BTreeMap<String, Vec<u8>> {
        tree(&dir.join(COPIES_DIR))
    }

    fn names(files: &BTreeMap<String, Vec<u8>>) -> Vec<&str> {
        files.keys().map(String::as_str).collect()
    }

    #[test]
    fn only_settings_are_copied_and_nothing_else_changes() {
        let dir = ScratchDir::new("last-good-scope");
        for name in [
            "options.txt",
            "servers.dat",
            "config/a.json",
            "config/deep/er/b.toml",
            "config/cache/c.json",
            "config/data.sqlite",
            ".oneclient-materialized.json",
            ".oneclient/bundle_overrides.json",
            "usercache.json",
            "saves/World/level.dat",
            "mods/mod.jar",
            "resourcepacks/pack.zip",
        ] {
            write(&dir, name, name.as_bytes());
        }
        let too_big = vec![b'x'; MAX_SETTING_FILE_BYTES as usize + 1];
        write(&dir, "config/big.json", &too_big);
        let before = tree(dir.path());

        assert_eq!(copy_changed(dir.path(), || true), 4);

        let kept = copies(&dir);
        assert_eq!(
            names(&kept),
            [
                "config/a.json",
                "config/deep/er/b.toml",
                "options.txt",
                "servers.dat"
            ]
        );
        assert!(kept.iter().all(|(name, bytes)| bytes == name.as_bytes()));

        let mut after = tree(dir.path());
        after.retain(|name, _| !name.starts_with(COPIES_DIR));
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn only_zeroed_files_are_restored() {
        let dir = ScratchDir::new("last-good-restore");
        for name in ["options.txt", "config/deep/a.json", "config/healthy.json"] {
            write(&dir, name, b"good");
        }
        write(&dir, "config/gone.json", b"good");
        copy_changed(dir.path(), || true);

        write(&dir, "config/healthy.json", b"newer");
        write(&dir, "config/uncopied.json", b"never copied");
        write(&dir, "mods/data.json", b"mod data");
        write(&dir, "saves/World/level.dat", &[0; 32]);
        fs::remove_file(dir.join("config/gone.json")).unwrap();
        for name in [
            "options.txt",
            "config/deep/a.json",
            "config/uncopied.json",
            "mods/data.json",
        ] {
            zero(&dir, name);
        }
        let mut expected = tree(dir.path());
        expected.insert("options.txt".into(), b"good".to_vec());
        expected.insert("config/deep/a.json".into(), b"good".to_vec());
        expected.remove("config/uncopied.json");
        expected.remove("mods/data.json");

        assert_eq!(clear_zeroed_files(dir.path()).await, 4);
        assert_eq!(tree(dir.path()), expected);
        assert_eq!(
            copy_changed(dir.path(), || true),
            1,
            "only healthy.json changed"
        );
    }

    #[tokio::test]
    async fn a_zeroed_copy_is_never_put_back() {
        let dir = ScratchDir::new("last-good-zeroed-copy");
        write(&dir, "options.txt", &[0; 16]);
        write(&dir, &format!("{COPIES_DIR}/options.txt"), &[0; 16]);

        assert_eq!(clear_zeroed_files(dir.path()).await, 1);
        assert!(!dir.join("options.txt").exists());
    }

    #[test]
    fn a_blank_file_never_replaces_its_copy() {
        for blank in [&[0u8; 9][..], b""] {
            let dir = ScratchDir::new("last-good-blank");
            write(&dir, "config/a.json", b"{}");
            copy_changed(dir.path(), || true);
            rewrite(&dir, "config/a.json", blank);

            assert_eq!(copy_changed(dir.path(), || true), 0);
            assert_eq!(copies(&dir)["config/a.json"], b"{}");
        }
    }

    #[test]
    fn a_toml_file_that_once_ended_in_an_array_is_still_copied() {
        let dir = ScratchDir::new("last-good-toml");
        write(&dir, "config/a.toml", b"[section]\nlist = [1]");
        copy_changed(dir.path(), || true);
        rewrite(&dir, "config/a.toml", b"[section]\nlist = [1]\non = true");

        assert_eq!(copy_changed(dir.path(), || true), 1);
        assert_eq!(
            copies(&dir)["config/a.toml"],
            b"[section]\nlist = [1]\non = true"
        );
    }

    /// Stands in for a copy that cannot be put back: nothing can be staged in a
    /// read-only folder
    #[cfg(unix)]
    fn lock_dir(dir: &ScratchDir, name: &str, locked: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if locked { 0o555 } else { 0o755 };
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_restore_leaves_the_file_and_works_on_the_next_launch() {
        let dir = ScratchDir::new("last-good-failed");
        write(&dir, "config/a.json", b"good");
        copy_changed(dir.path(), || true);
        zero(&dir, "config/a.json");

        lock_dir(&dir, "config", true);
        assert_eq!(clear_zeroed_files(dir.path()).await, 0);
        lock_dir(&dir, "config", false);
        assert_eq!(fs::read(dir.join("config/a.json")).unwrap(), [0; 4]);

        assert_eq!(copy_changed(dir.path(), || true), 0);
        assert_eq!(clear_zeroed_files(dir.path()).await, 1);
        assert_eq!(fs::read(dir.join("config/a.json")).unwrap(), b"good");
        assert!(tree(&dir.join(UNRESTORED_DIR)).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn defaults_written_after_a_failed_restore_do_not_replace_the_good_copy() {
        let dir = ScratchDir::new("last-good-defaults");
        write(&dir, "config/a.json", b"good");
        write(&dir, "config/b.json", b"good");
        copy_changed(dir.path(), || true);
        zero(&dir, "config/a.json");
        zero(&dir, "config/b.json");
        lock_dir(&dir, "config", true);
        clear_zeroed_files(dir.path()).await;
        lock_dir(&dir, "config", false);

        rewrite(&dir, "config/a.json", b"defaults");
        fs::remove_file(dir.join("config/b.json")).unwrap();
        for contents in [&b"defaults"[..], b"played on"] {
            rewrite(&dir, "config/a.json", contents);
            assert_eq!(copy_changed(dir.path(), || true), 1);
            assert_eq!(copies(&dir)["config/a.json"], contents);
            assert_eq!(copies(&dir)["config/b.json"], b"good");
            assert_eq!(tree(&dir.join(UNRESTORED_DIR))["config/a.json"], b"good");
        }
    }

    #[test]
    fn retries_stop_when_the_launch_has_used_them_up() {
        let dir = ScratchDir::new("last-good-retries");
        write(&dir, "options.txt", &[0; 4]);
        fs::create_dir_all(dir.join(COPIES_DIR).join("options.txt")).unwrap();
        let mut restorer = Restorer {
            game_dir: dir.path(),
            retries: 2,
        };

        for _ in 0..2 {
            assert_eq!(restorer.restore(&dir.join("options.txt")), Restore::Failed);
            assert_eq!(restorer.retries, 0);
        }
    }

    #[test]
    fn a_file_saved_without_changes_is_not_copied_again() {
        let dir = ScratchDir::new("last-good-unchanged");
        write(&dir, "config/a.json", b"{}");
        assert_eq!(copy_changed(dir.path(), || true), 1);
        assert_eq!(copy_changed(dir.path(), || true), 0);

        rewrite(&dir, "config/a.json", b"{}");
        assert_eq!(copy_changed(dir.path(), || true), 0);

        let modified = |name: &str| fs::metadata(dir.join(name)).unwrap().modified().unwrap();
        assert_eq!(
            modified(&format!("{COPIES_DIR}/config/a.json")),
            modified("config/a.json")
        );
    }

    #[test]
    fn a_new_launch_stops_the_copying() {
        let dir = ScratchDir::new("last-good-busy");
        for name in ["options.txt", "config/a.json", "config/b.json"] {
            write(&dir, name, b"good");
        }
        assert_eq!(copy_changed(dir.path(), || false), 0);
        assert!(!dir.join(COPIES_DIR).exists());

        let asked = Cell::new(0);
        let idle = || {
            asked.set(asked.get() + 1);
            asked.get() <= 2
        };
        assert_eq!(copy_changed(dir.path(), idle), 1);
        assert_eq!(names(&copies(&dir)), ["options.txt"]);
    }

    #[test]
    fn copies_of_deleted_files_go_but_a_missing_folder_keeps_them() {
        let dir = ScratchDir::new("last-good-orphans");
        for name in ["options.txt", "config/a.json", "config/old/b.json"] {
            write(&dir, name, b"good");
        }
        copy_changed(dir.path(), || true);
        write(&dir, &format!("{COPIES_DIR}/config/.a.json.1.0.tmp"), b"go");

        fs::rename(dir.join("config"), dir.join("away")).unwrap();
        copy_changed(dir.path(), || true);
        assert_eq!(copies(&dir).len(), 4);

        fs::rename(dir.join("away"), dir.join("config")).unwrap();
        fs::remove_dir_all(dir.join("config/old")).unwrap();
        fs::remove_file(dir.join("options.txt")).unwrap();
        copy_changed(dir.path(), || true);
        assert_eq!(names(&copies(&dir)), ["config/a.json"]);
        assert!(!dir.join(COPIES_DIR).join("config/old").exists());
        assert_eq!(names(&tree(&dir.join("config"))), ["a.json"]);
    }

    #[tokio::test]
    async fn a_read_only_file_is_copied_and_restored_read_only() {
        let dir = ScratchDir::new("last-good-read-only");
        let lock = |locked: bool| {
            let path = dir.join("options.txt");
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(locked);
            fs::set_permissions(&path, permissions).unwrap();
        };
        for value in [&b"fov:0.1\n"[..], b"fov:0.25\n"] {
            write(&dir, "options.txt", value);
            lock(true);
            assert_eq!(copy_changed(dir.path(), || true), 1);
            lock(false);
        }
        zero(&dir, "options.txt");
        lock(true);

        assert_eq!(clear_zeroed_files(dir.path()).await, 1);
        let path = dir.join("options.txt");
        assert_eq!(fs::read(&path).unwrap(), b"fov:0.25\n");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        lock(false);
    }
}
