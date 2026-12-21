use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oneclient_common::paths;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use super::launcher::LauncherSettings;
use super::store::save_settings;

pub const FOLDER_NAME: &str = "OneClient";
const LOW_SPACE_BYTES: u64 = 5 * 1000 * 1000 * 1000;

const PROBE_NAME: &str = ".oneclient_write_test";

/// Left in a folder by every install that switches to it, so the install that
/// created the folder can tell that it is no longer its own to move or clear
pub const SHARED_MARKER: &str = ".oneclient_shared";

const OS_CLUTTER: &[&str] = &[
    ".DS_Store",
    ".localized",
    ".Spotlight-V100",
    ".Trashes",
    ".fseventsd",
    "desktop.ini",
    "Thumbs.db",
    "$RECYCLE.BIN",
    "System Volume Information",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirCheck {
    pub path: PathBuf,
    pub warning: Option<String>,
}

pub async fn looks_empty(dir: &Path, ignored: &[OsString]) -> bool {
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return true;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();

        if ignored.contains(&name) {
            continue;
        }

        let Some(name) = name.to_str() else {
            return false;
        };

        if !OS_CLUTTER
            .iter()
            .any(|junk| junk.eq_ignore_ascii_case(name))
        {
            return false;
        }
    }

    true
}

#[must_use]
pub fn is_shared(dir: &Path) -> bool {
    dir.join(SHARED_MARKER).exists()
}

pub async fn mark_shared(dir: &Path) -> Result<(), String> {
    polyio::write(dir.join(SHARED_MARKER), b"".as_slice())
        .await
        .map_err(|err| format!("Couldn't mark {} as shared: {err}", dir.display()))
}

#[must_use]
pub fn holds_game_data(dir: &Path) -> bool {
    dir.join(paths::DATABASE_FILE).is_file()
}

async fn has_current_schema(database: &Path) -> bool {
    for immutable in [true, false] {
        if has_table(database, immutable).await {
            return true;
        }
    }
    false
}

async fn has_table(database: &Path, immutable: bool) -> bool {
    let options = SqliteConnectOptions::new()
        .filename(database)
        .read_only(true)
        .immutable(immutable);
    let Ok(pool) = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
    else {
        return false;
    };

    let found = sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'cluster_artifacts'",
    )
    .fetch_optional(&pool)
    .await;
    pool.close().await;

    matches!(found, Ok(Some(_)))
}

async fn database_writable(dir: &Path) -> Result<(), String> {
    for suffix in ["", "-wal", "-shm"] {
        let file = dir.join(format!("{}{suffix}", paths::DATABASE_FILE));
        if suffix.is_empty() || file.exists() {
            tokio::fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .await
                .map_err(|err| format!("Can't write to {}: {err}", file.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn write_test_database(dir: &Path) {
    let options = SqliteConnectOptions::new()
        .filename(dir.join(paths::DATABASE_FILE))
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE cluster_artifacts (id INTEGER)")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

pub async fn resolve(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|name| name == FOLDER_NAME)
        || holds_game_data(picked)
        || looks_empty(picked, &[]).await
    {
        picked.to_path_buf()
    } else {
        picked.join(FOLDER_NAME)
    }
}

pub fn default_path() -> Result<PathBuf, String> {
    paths::config_dir()
        .map(Path::to_path_buf)
        .map_err(|err| format!("Couldn't work out where OneClient keeps its settings: {err}"))
}

#[must_use]
pub fn is_default(dir: &Path) -> bool {
    default_path().is_ok_and(|home| home == dir)
}

pub async fn check(picked: &Path) -> Result<DataDirCheck, String> {
    check_exact(&resolve(picked).await).await
}

pub async fn check_exact(path: &Path) -> Result<DataDirCheck, String> {
    let path = path.to_path_buf();

    if crate::relocate::incomplete(&path) {
        return Err(format!(
            "{} holds a move that was interrupted. Delete the game files it copied there, but keep \
             any settings.json, auth.json, themes and logs, and try again.",
            path.display()
        ));
    }

    if holds_game_data(&path) && !has_current_schema(&path.join(paths::DATABASE_FILE)).await {
        return Err(format!(
            "{} holds data this version of OneClient can't open. If it is from the old OneClient, \
             import it instead.",
            path.display()
        ));
    }

    if holds_game_data(&path) {
        database_writable(&path).await?;
    }

    let existed = polyio::try_exists(&path).await.unwrap_or(false);
    polyio::create_dir_all(&path)
        .await
        .map_err(|err| format!("Couldn't create {}: {err}", path.display()))?;

    let probe = path.join(PROBE_NAME);
    let writable = polyio::write(&probe, b"".as_slice()).await;
    polyio::remove_file(&probe).await.ok();

    if let Err(err) = writable {
        if !existed {
            polyio::remove_dir(&path).await.ok();
        }
        return Err(format!("Can't write to {}: {err}", path.display()));
    }

    if !existed {
        polyio::remove_dir(&path).await.ok();
    }

    Ok(DataDirCheck {
        warning: low_space_warning(&path),
        path,
    })
}

pub async fn apply(picked: Option<PathBuf>) -> Result<(), String> {
    let mut settings = LauncherSettings::default();
    let mut chosen = None;

    if let Some(picked) = picked {
        let checked = check(&picked).await?;

        polyio::create_dir_all(&checked.path)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", checked.path.display()))?;

        settings.data_dir_adopted = holds_game_data(&checked.path);
        if settings.data_dir_adopted {
            mark_shared(&checked.path).await?;
        }
        settings.data_dir = Some(checked.path.clone());
        chosen = Some(checked.path);
    }

    save_settings(&settings)
        .await
        .map_err(|err| format!("Couldn't save your settings: {err}"))?;

    if let Some(chosen) = chosen {
        paths::set_data_dir(chosen);
    }

    Ok(())
}

/// Whether `path` sits inside a Windows OneDrive folder, where syncing thousands of
/// small files and locked game files tends to break installs and eat cloud storage
#[must_use]
pub fn in_onedrive(path: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }

    let roots: Vec<PathBuf> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();

    under_any(path, &roots)
}

// Windows paths are case-insensitive, so compare lowercased
fn under_any(path: &Path, roots: &[PathBuf]) -> bool {
    let target = PathBuf::from(path.to_string_lossy().to_lowercase());

    roots
        .iter()
        .filter(|root| !root.as_os_str().is_empty())
        .any(|root| target.starts_with(root.to_string_lossy().to_lowercase()))
}

fn low_space_warning(path: &Path) -> Option<String> {
    let available = available_space(path)?;
    if available >= LOW_SPACE_BYTES {
        return None;
    }

    Some(format!(
        "Only {} free here. Minecraft, its libraries and a Java runtime need a few GB before you \
		 install anything.",
        crate::storage::format_bytes(available)
    ))
}

pub(crate) fn available_space(path: &Path) -> Option<u64> {
    let target = polyio::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

    sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|disk| target.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(sysinfo::Disk::available_space)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Drive-letter paths only parse as separate folders on Windows
    #[cfg(windows)]
    #[test]
    fn folders_inside_onedrive_are_spotted_whatever_the_case() {
        let roots = [
            PathBuf::new(),
            PathBuf::from(r"C:\Users\Steve\OneDrive"),
            PathBuf::from(r"C:\Users\Steve\OneDrive - Contoso"),
        ];

        let inside = [
            r"c:\users\steve\onedrive\Games\OneClient",
            r"C:\Users\Steve\OneDrive",
            r"C:\Users\Steve\OneDrive\Documents\OneClient",
            r"C:\Users\Steve\OneDrive - Contoso\OneClient",
        ];
        for path in inside {
            assert!(under_any(Path::new(path), &roots), "{path} is in OneDrive");
        }

        let outside = [
            r"C:\Users\Steve\OneDriveBackup",
            r"C:\Users\Steve\AppData\Roaming\OneClient",
            r"D:\Games\OneClient",
        ];
        for path in outside {
            assert!(
                !under_any(Path::new(path), &roots),
                "{path} is not in OneDrive"
            );
        }
    }

    #[tokio::test]
    async fn a_folder_with_things_in_it_gets_a_folder_of_its_own() {
        let root = polyio::testing::ScratchDir::new("data_dir_busy");
        let dir = root.path();
        polyio::create_dir_all(dir).await.unwrap();
        polyio::write(dir.join("holiday.jpg"), b"mine".as_slice())
            .await
            .unwrap();

        assert_eq!(resolve(dir).await, dir.join(FOLDER_NAME));

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn an_old_oneclient_database_is_refused() {
        let root = polyio::testing::ScratchDir::new("data_dir_v1");
        let dir = root.join("OneClient");
        polyio::create_dir_all(&dir).await.unwrap();

        let options = SqliteConnectOptions::new()
            .filename(dir.join(paths::DATABASE_FILE))
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE cluster_packages (id INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;

        assert!(check(&dir).await.is_err());

        polyio::remove_file(dir.join(paths::DATABASE_FILE))
            .await
            .unwrap();
        polyio::write(dir.join(paths::DATABASE_FILE), b"not a database".as_slice())
            .await
            .unwrap();
        assert!(check(&dir).await.is_err());

        polyio::remove_file(dir.join(paths::DATABASE_FILE))
            .await
            .unwrap();
        write_test_database(&dir).await;
        assert_eq!(check(&dir).await.unwrap().path, dir);
    }

    #[tokio::test]
    async fn a_schema_still_in_the_write_ahead_log_is_seen() {
        let root = polyio::testing::ScratchDir::new("data_dir_wal");
        let database = root.join(paths::DATABASE_FILE);

        let options = SqliteConnectOptions::new()
            .filename(&database)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .pragma("wal_autocheckpoint", "0");
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE cluster_artifacts (id INTEGER)")
            .execute(&writer)
            .await
            .unwrap();

        assert!(!has_table(&database, true).await);
        assert!(has_current_schema(&database).await);

        writer.close().await;
    }

    #[tokio::test]
    async fn a_data_folder_under_another_name_is_used_as_it_stands() {
        let root = polyio::testing::ScratchDir::new("data_dir_renamed");
        let dir = root.join("Games");
        polyio::create_dir_all(dir.join("clusters")).await.unwrap();
        write_test_database(&dir).await;

        assert_eq!(
            resolve(&dir).await,
            dir,
            "game data from another install must not get a folder nested inside it"
        );
        assert_eq!(check(&dir).await.unwrap().path, dir);

        polyio::write(
            dir.join(crate::relocate::IN_PROGRESS_MARKER),
            b"".as_slice(),
        )
        .await
        .unwrap();
        assert!(check(&dir).await.is_err());

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn an_empty_folder_is_used_as_it_stands() {
        let root = polyio::testing::ScratchDir::new("data_dir_empty");
        let dir = root.path();
        polyio::create_dir_all(dir).await.unwrap();

        assert_eq!(
            resolve(dir).await,
            dir.to_path_buf(),
            "a folder made for this should not get another one inside it"
        );

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_folder_the_finder_has_been_in_still_counts_as_empty() {
        let root = polyio::testing::ScratchDir::new("data_dir_clutter");
        let dir = root.path();
        polyio::create_dir_all(dir).await.unwrap();
        polyio::write(dir.join(".DS_Store"), b"junk".as_slice())
            .await
            .unwrap();

        assert_eq!(
            resolve(dir).await,
            dir.to_path_buf(),
            "the folder looks empty to the person who picked it"
        );

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn resolving_twice_does_not_nest() {
        let root = polyio::testing::ScratchDir::new("data_dir_nest");
        let dir = root.path();
        polyio::create_dir_all(dir).await.unwrap();
        polyio::write(dir.join("holiday.jpg"), b"mine".as_slice())
            .await
            .unwrap();

        let once = resolve(dir).await;
        assert_eq!(resolve(&once).await, once);

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn the_settings_that_stayed_behind_do_not_make_the_default_folder_look_busy() {
        let root = polyio::testing::ScratchDir::new("data_dir_settled");
        let dir = root.path();
        polyio::create_dir_all(dir).await.unwrap();
        polyio::write(dir.join("settings.json"), b"{}".as_slice())
            .await
            .unwrap();

        let settled = [OsString::from("settings.json")];

        assert!(
            looks_empty(dir, &settled).await,
            "moving back in has to be allowed over the settings that never left"
        );

        polyio::create_dir_all(dir.join("clusters")).await.unwrap();

        assert!(
            !looks_empty(dir, &settled).await,
            "game data already sitting there is another matter"
        );

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_data_folder_whose_database_is_read_only_is_refused() {
        let root = polyio::testing::ScratchDir::new("data_dir_read_only_db");
        let dir = root.join("OneClient");
        polyio::create_dir_all(&dir).await.unwrap();
        write_test_database(&dir).await;
        let database = dir.join(paths::DATABASE_FILE);

        let mut permissions = std::fs::metadata(&database).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&database, permissions.clone()).unwrap();

        let refused = check(&dir).await;

        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&database, permissions).unwrap();

        assert!(
            refused.is_err(),
            "switching to it would leave the launcher unable to start"
        );
        assert_eq!(check(&dir).await.unwrap().path, dir);
    }

    #[tokio::test]
    async fn a_writable_folder_passes_and_is_not_left_behind() {
        let root = polyio::testing::ScratchDir::new("data_dir_check");
        polyio::create_dir_all(root.path()).await.unwrap();

        polyio::write(root.join("holiday.jpg"), b"mine".as_slice())
            .await
            .unwrap();

        let checked = check(root.path()).await.unwrap();
        assert_eq!(checked.path, root.join(FOLDER_NAME));
        assert!(
            !checked.path.exists(),
            "a folder the user has not confirmed yet is litter"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }
}
