use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use oneclient_common::domain::ContentType;

use super::last_good::{Restore, Restorer};

const PROBE_LEN: usize = 4096;

const MAX_PROBE_BYTES: u64 = 32 * 1024 * 1024;

const BULK_NAMES: [&str; 4] = ["cache", "repo", "backup", "log"];

const NEVER_PROBED: [&str; 8] = [
    "db", "sqlite", "sqlite3", "wal", "shm", "journal", "lock", "idx",
];

const SWEPT_DIRS: [&str; 1] = ["config"];

const SWEPT_CONTENT: [(ContentType, bool); 3] = [
    (ContentType::Mod, true),
    (ContentType::ResourcePack, false),
    (ContentType::Shader, false),
];

#[tracing::instrument(level = "debug")]
pub async fn clear_zeroed_mods(cluster_dir: &Path) -> usize {
    let mods_dir = cluster_dir.join(ContentType::Mod.folder_name());

    tokio::task::spawn_blocking(move || {
        let cleared = sweep_dir(&mods_dir, true, None).removed;

        if cleared > 0 {
            tracing::info!(
                cleared,
                mods_dir = %mods_dir.display(),
                "cleared zero-filled files; affected mods will regenerate defaults"
            );
        }

        cleared
    })
    .await
    .unwrap_or(0)
}

#[tracing::instrument(level = "debug")]
pub async fn clear_zeroed_files(game_dir: &Path) -> usize {
    let game_dir = game_dir.to_path_buf();

    tokio::task::spawn_blocking(move || {
        let mut restorer = Restorer::new(&game_dir);
        let mut swept = sweep_dir(&game_dir, false, Some(&mut restorer));

        for dir in SWEPT_DIRS {
            swept += sweep_dir(&game_dir.join(dir), true, Some(&mut restorer));
        }

        for (content_type, recurse) in SWEPT_CONTENT {
            swept += sweep_dir(&game_dir.join(content_type.folder_name()), recurse, None);
        }

        if swept.restored > 0 {
            tracing::info!(
                restored = swept.restored,
                game_dir = %game_dir.display(),
                "restored zero-filled settings from their last good copies"
            );
        }

        if swept.removed > 0 {
            tracing::info!(
                cleared = swept.removed,
                game_dir = %game_dir.display(),
                "cleared zero-filled files; affected mods will regenerate defaults"
            );
        }

        swept.restored + swept.removed
    })
    .await
    .unwrap_or(0)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Swept {
    restored: usize,
    removed: usize,
}

impl std::ops::AddAssign for Swept {
    fn add_assign(&mut self, other: Self) {
        self.restored += other.restored;
        self.removed += other.removed;
    }
}

fn sweep_dir(root: &Path, recurse: bool, mut restorer: Option<&mut Restorer>) -> Swept {
    let mut swept = Swept::default();

    for path in probed_files(root, recurse) {
        if !is_zeroed(&path) {
            continue;
        }

        let restored = restorer
            .as_deref_mut()
            .map_or(Restore::NoCopy, |restorer| restorer.restore(&path));
        match restored {
            Restore::Restored => {
                swept.restored += 1;
                tracing::warn!(
                    file = %path.display(),
                    "restored the last good copy of a file zero-filled by an unclean shutdown"
                );
                continue;
            }
            // Still zero-filled so the next launch tries again
            Restore::Failed => continue,
            Restore::NoCopy => {}
        }

        match fs::remove_file(&path) {
            Ok(()) => {
                swept.removed += 1;
                tracing::warn!(
                    file = %path.display(),
                    "removed zero-filled file left by an unclean shutdown"
                );
            }
            Err(err) => tracing::warn!(
                file = %path.display(),
                error = %err,
                "failed to remove zero-filled file"
            ),
        }
    }

    swept
}

pub(super) fn probed_files(root: &Path, recurse: bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };

            let path = entry.path();

            if file_type.is_dir() {
                if recurse && !names_bulk_data(&path) {
                    stack.push(path);
                }
            } else if file_type.is_file() && worth_probing(&path) {
                files.push(path);
            }
        }
    }

    files
}

fn names_bulk_data(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| {
                    let word = word.strip_suffix(['s', 'S']).unwrap_or(word);
                    BULK_NAMES
                        .iter()
                        .any(|needle| word.eq_ignore_ascii_case(needle))
                })
        })
}

fn worth_probing(path: &Path) -> bool {
    !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            NEVER_PROBED
                .iter()
                .any(|skip| ext.eq_ignore_ascii_case(skip))
        })
}

fn is_zeroed(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };

    let mut buf = [0u8; PROBE_LEN];
    let mut read_so_far = 0u64;

    loop {
        let read = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return false,
        };

        if buf[..read].iter().any(|&b| b != 0) {
            return false;
        }

        read_so_far += read as u64;

        if read_so_far > MAX_PROBE_BYTES {
            return false;
        }
    }

    read_so_far > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_names_match_whole_words_only() {
        for bulk in [
            "cache",
            "logs",
            "backups",
            "catharsis-repo-cache",
            "meowdding-repo-cache",
            "config_backup.json",
        ] {
            assert!(names_bulk_data(Path::new(bulk)), "{bulk} should be skipped");
        }

        for swept in [
            "NoChatReports",
            "NCR-Common.json",
            "crash-reports",
            "catalog.json",
        ] {
            assert!(
                !names_bulk_data(Path::new(swept)),
                "{swept} should be swept"
            );
        }
    }
}
