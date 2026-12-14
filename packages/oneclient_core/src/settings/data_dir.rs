use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oneclient_common::paths;

use super::launcher::LauncherSettings;
use super::store::{load_settings, save_settings};

pub const FOLDER_NAME: &str = "OneClient";
const LOW_SPACE_BYTES: u64 = 5 * 1000 * 1000 * 1000;

const PROBE_NAME: &str = ".oneclient_write_test";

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

pub async fn resolve(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|name| name == FOLDER_NAME) || looks_empty(picked, &[]).await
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
    let chosen = prepare(picked.as_deref()).await?;
    settings.data_dir.clone_from(&chosen);

    save_settings(&settings)
        .await
        .map_err(|err| format!("Couldn't save your settings: {err}"))?;

    if let Some(chosen) = chosen {
        paths::set_data_dir(chosen);
    }

    Ok(())
}

#[must_use]
pub fn unreachable(dir: &Path) -> Option<std::io::Error> {
    if is_default(dir) {
        return None;
    }

    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => std::fs::read_dir(dir).err(),
        Ok(_) => Some(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            "not a folder",
        )),
        Err(err) => Some(err),
    }
}

async fn prepare(picked: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(picked) = picked else {
        return Ok(None);
    };

    let checked = check(picked).await?;

    polyio::create_dir_all(&checked.path)
        .await
        .map_err(|err| format!("Couldn't create {}: {err}", checked.path.display()))?;

    Ok(Some(checked.path))
}

async fn prepare_existing(picked: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let chosen = match picked {
        Some(dir)
            if polyio::try_exists(dir.join(paths::DATABASE_FILE))
                .await
                .unwrap_or(false) =>
        {
            Some(check_exact(dir).await?.path)
        }
        _ => prepare(picked).await?,
    };

    let target = chosen.clone().map_or_else(default_path, Ok)?;
    if crate::relocate::incomplete(&target) {
        return Err(format!(
            "A move into {} never finished, so it doesn't hold all your data. Choose another folder.",
            target.display()
        ));
    }

    Ok(chosen)
}

pub async fn switch(picked: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let chosen = prepare_existing(picked).await?;

    let mut settings = load_settings(None).await;
    settings.data_dir.clone_from(&chosen);
    settings.previous_data_dir = None;

    save_settings(&settings)
        .await
        .map_err(|err| format!("Couldn't save your settings: {err}"))?;

    if let Some(chosen) = &chosen {
        paths::set_data_dir(chosen.clone());
    }

    Ok(chosen)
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

    #[test]
    fn a_folder_that_is_gone_is_reported_and_not_made_again() {
        let root = polyio::testing::ScratchDir::new("data_dir_gone");
        let gone = root
            .join("run")
            .join("media")
            .join("old-name")
            .join(FOLDER_NAME);

        let err = unreachable(&gone).expect("a missing folder can't be used");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(
            !root.join("run").exists(),
            "checking must not create the folder or any parent of it"
        );
    }

    #[test]
    fn a_folder_that_is_there_is_usable() {
        let root = polyio::testing::ScratchDir::new("data_dir_there");
        std::fs::create_dir_all(root.path()).unwrap();

        assert!(unreachable(root.path()).is_none());

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[test]
    fn a_file_in_place_of_the_folder_is_reported_and_left_alone() {
        let root = polyio::testing::ScratchDir::new("data_dir_file");
        std::fs::create_dir_all(root.path()).unwrap();
        let file = root.join(FOLDER_NAME);
        std::fs::write(&file, b"mine").unwrap();

        assert!(unreachable(&file).is_some());
        assert_eq!(std::fs::read(&file).unwrap(), b"mine");

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_behind_a_locked_parent_is_reported() {
        use std::os::unix::fs::PermissionsExt;

        let root = polyio::testing::ScratchDir::new("data_dir_locked");
        let locked = root.join("media");
        std::fs::create_dir_all(locked.join(FOLDER_NAME)).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let blocked = std::fs::metadata(locked.join(FOLDER_NAME)).is_err();
        let result = unreachable(&locked.join(FOLDER_NAME));

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(root.path()).ok();

        if blocked {
            assert_eq!(
                result.map(|err| err.kind()),
                Some(std::io::ErrorKind::PermissionDenied)
            );
        }
    }

    #[tokio::test]
    async fn going_back_to_the_default_touches_no_folder() {
        assert_eq!(prepare(None).await.unwrap(), None);
    }

    #[tokio::test]
    async fn choosing_again_makes_only_the_chosen_folder_and_keeps_what_is_there() {
        let root = polyio::testing::ScratchDir::new("data_dir_rechoose");
        let drive = root.join("New Volume");
        std::fs::create_dir_all(&drive).unwrap();
        std::fs::write(drive.join("holiday.jpg"), b"mine").unwrap();

        let chosen = prepare(Some(&drive)).await.unwrap();

        assert_eq!(chosen, Some(drive.join(FOLDER_NAME)));
        assert!(drive.join(FOLDER_NAME).is_dir());
        assert_eq!(std::fs::read(drive.join("holiday.jpg")).unwrap(), b"mine");
        let mut names: Vec<_> = std::fs::read_dir(&drive)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, [FOLDER_NAME, "holiday.jpg"]);

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn choosing_the_old_folder_again_uses_it_as_it_is() {
        let root = polyio::testing::ScratchDir::new("data_dir_reconnected");
        let old = root.join(FOLDER_NAME);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("user_data.db"), b"db").unwrap();

        assert_eq!(prepare(Some(&old)).await.unwrap(), Some(old.clone()));
        assert_eq!(std::fs::read(old.join("user_data.db")).unwrap(), b"db");
        assert_eq!(std::fs::read_dir(&old).unwrap().count(), 1);

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn an_existing_data_folder_is_used_whatever_its_name() {
        let root = polyio::testing::ScratchDir::new("data_dir_named");
        let data = root.join("MC Data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(paths::DATABASE_FILE), b"db").unwrap();

        assert_eq!(
            prepare_existing(Some(&data)).await.unwrap(),
            Some(data.clone())
        );
        assert!(!data.join(FOLDER_NAME).exists());

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn a_half_moved_folder_is_not_used() {
        let root = polyio::testing::ScratchDir::new("data_dir_half_moved");
        let half = root.join(FOLDER_NAME);
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join(crate::relocate::IN_PROGRESS_MARKER), b"").unwrap();

        assert!(prepare_existing(Some(&half)).await.is_err());

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_locked_folder_is_reported() {
        use std::os::unix::fs::PermissionsExt;

        let root = polyio::testing::ScratchDir::new("data_dir_locked_self");
        let locked = root.join(FOLDER_NAME);
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let blocked = std::fs::read_dir(&locked).is_err();
        let result = unreachable(&locked);

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(root.path()).ok();

        if blocked {
            assert_eq!(
                result.map(|err| err.kind()),
                Some(std::io::ErrorKind::PermissionDenied)
            );
        }
    }
}
