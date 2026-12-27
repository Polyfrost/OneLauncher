//! Copies of the player's settings taken after each exit
//!
//! Windows can bring recently written files back full of zero bytes after a
//! hard stop, and by then the values only exist here

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use oneclient_cluster::SYNCED_SETTINGS;
use oneclient_content::modpacks::{MAX_SETTING_FILE_BYTES, MAX_SETTING_FILES, MAX_SETTINGS_BYTES};

use super::heal::probed_files;

pub(crate) const COPIES_DIR: &str = ".oneclient/last_good";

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
    drop_orphans(game_dir, &copies);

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

        match copy_if_changed(&source, &copies.join(relative), &meta) {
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

fn copy_if_changed(source: &Path, copy: &Path, meta: &fs::Metadata) -> std::io::Result<bool> {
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

    if let Ok(kept) = fs::read(copy) {
        if kept == bytes {
            // Mods that save on every exit would otherwise cost a flush each
            fs::File::options()
                .write(true)
                .open(copy)?
                .set_modified(modified)?;
            return Ok(false);
        }
        if looks_cut_off(source, &kept, &bytes) {
            tracing::warn!(file = %source.display(), "file looks damaged; keeping its older copy");
            return Ok(false);
        }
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

/// Puts the copy of `damaged` back in its place and leaves everything as it was
/// when there is no usable one
pub(super) fn restore(game_dir: &Path, damaged: &Path) -> bool {
    let Ok(relative) = damaged.strip_prefix(game_dir) else {
        return false;
    };
    let copy = game_dir.join(COPIES_DIR).join(relative);

    let bytes = match fs::read(&copy) {
        Ok(bytes) if !is_blank(&bytes) => bytes,
        Ok(_) => return false,
        Err(err) => {
            if err.kind() != ErrorKind::NotFound {
                tracing::warn!(file = %copy.display(), error = %err, "could not read a kept copy");
            }
            return false;
        }
    };

    match put_back(&copy, damaged, &bytes) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(file = %damaged.display(), error = %err, "could not restore a kept copy");
            false
        }
    }
}

/// Not flushed since the copy stays and the launch is waiting on this
fn put_back(copy: &Path, damaged: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let permissions = fs::metadata(damaged)?.permissions();
    let staged = stage(damaged, bytes, fs::metadata(copy)?.modified()?, false)?;

    if fs::rename(&staged, damaged).is_err() {
        // Windows refuses to rename over a read-only file, and an antivirus can
        // be holding the staged one
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_file(damaged);
        fs::write(damaged, bytes)?;
    }

    let _ = fs::set_permissions(damaged, permissions);
    Ok(())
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

/// Compared with the older copy because neither sign means anything alone: some
/// formats hold zero bytes, and some mods write JSON that ends in a comment
fn looks_cut_off(source: &Path, kept: &[u8], new: &[u8]) -> bool {
    if new.contains(&0) && !kept.contains(&0) {
        return true;
    }

    let (kept_text, new_text) = (kept.trim_ascii(), new.trim_ascii());
    let closes = |text: &[u8]| {
        matches!(
            (text.first(), text.last()),
            (Some(b'{'), Some(b'}')) | (Some(b'['), Some(b']'))
        )
    };
    if closes(kept_text) && kept_text.first() == new_text.first() && !closes(new_text) {
        return true;
    }

    // The game ends every line it writes here including the last
    source.file_name().is_some_and(|name| name == "options.txt")
        && kept.ends_with(b"\n")
        && !new.ends_with(b"\n")
}

/// A missing settings folder is not proof that its files were deleted, so their
/// copies stay
fn drop_orphans(game_dir: &Path, copies: &Path) {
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
            if gone {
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
    fn a_damaged_file_never_replaces_its_copy() {
        for (name, good, damaged) in [
            ("config/a.json", &b"{\"a\":1}\n"[..], &[0u8; 9][..]),
            ("config/a.json", b"{\"a\":1}\n", b""),
            ("config/a.json", b"{\"a\":1}\n", b"{\"a\""),
            ("config/a.json", b"[1, 2]", b"[1, "),
            ("config/a.toml", b"a = 1\nb = 2\n", b"a = 1\n\0\0\0\0"),
            ("options.txt", b"fov:0.5\nlang:en_us\n", b"fov:0.5\nlan"),
        ] {
            let dir = ScratchDir::new("last-good-damaged");
            write(&dir, name, good);
            copy_changed(dir.path(), || true);
            rewrite(&dir, name, damaged);

            assert_eq!(copy_changed(dir.path(), || true), 0, "{name} {damaged:?}");
            assert_eq!(copies(&dir)[name], good, "{name} {damaged:?}");
        }
    }

    #[test]
    fn ordinary_edits_replace_the_copy() {
        for (name, old, new) in [
            ("config/a.json", &b"{\"a\":1}"[..], &b"{}"[..]),
            ("config/a.json", b"{} // note", b"{\"a\":1} // note"),
            ("config/a.toml", b"a = 1\n", b"a = 2"),
            ("config/a.bin", b"\x01\0", b"\x02\0\0"),
            ("options.txt", b"fov:0.5\n", b"fov:1.0\nlang:en_us\n"),
        ] {
            let dir = ScratchDir::new("last-good-edit");
            write(&dir, name, old);
            copy_changed(dir.path(), || true);
            rewrite(&dir, name, new);

            assert_eq!(copy_changed(dir.path(), || true), 1, "{name} {new:?}");
            assert_eq!(copies(&dir)[name], new, "{name}");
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
