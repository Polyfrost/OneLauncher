use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oneclient_common::paths;

use super::launcher::LauncherSettings;
use super::store::save_settings;
use crate::relocate;

pub const FOLDER_NAME: &str = "OneClient";
const LOW_SPACE_BYTES: u64 = 5 * 1000 * 1000 * 1000;

const PROBE_NAME: &str = ".oneclient_write_test";
const LINK_PROBE_NAME: &str = ".oneclient_link_test";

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

pub(crate) fn is_os_clutter(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        OS_CLUTTER
            .iter()
            .any(|junk| junk.eq_ignore_ascii_case(name))
    })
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

        if !is_os_clutter(name.as_ref())
            && !name.starts_with(PROBE_NAME)
            && !name.starts_with(LINK_PROBE_NAME)
        {
            return false;
        }
    }

    true
}

#[must_use]
pub fn holds_game_data(dir: &Path) -> bool {
    dir.join(paths::DATABASE_FILE).is_file()
}

#[must_use]
pub fn unavailable(dir: &Path, expects_game_data: bool) -> bool {
    !dir.is_dir() || (expects_game_data && !holds_game_data(dir))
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
    let path = resolve(picked).await;

    if holds_game_data(&path) {
        if relocate::incomplete(&path) {
            return Err(format!(
                "{} holds a move that was interrupted. Pick another folder.",
                path.display()
            ));
        }

        if let Some(reason) = relocate::moved_away(&path).await {
            return Err(reason);
        }
    }

    check_exact(&path).await
}

pub async fn adopt(path: &Path) -> Result<(), String> {
    if !holds_game_data(path) {
        return Ok(());
    }

    let id = relocate::install_id().await?;
    relocate::claim(path, &id).await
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

    let result = match writable {
        Err(err) => Err(format!("Can't write to {}: {err}", path.display())),
        Ok(()) if !links_work(&path).await => Err(format!(
            "{} is on a drive that can't hold folder links (exFAT, FAT32 or a network drive?). Pick a folder on an NTFS, ext4, APFS or similar drive.",
            path.display()
        )),
        Ok(()) => Ok(()),
    };

    if !existed {
        polyio::remove_dir(&path).await.ok();
    }
    result?;

    Ok(DataDirCheck {
        warning: low_space_warning(&path),
        path,
    })
}

async fn links_work(dir: &Path) -> bool {
    let unique = uuid::Uuid::new_v4().simple();
    let target = dir.join(format!("{LINK_PROBE_NAME}_{unique}"));
    let link = dir.join(format!("{LINK_PROBE_NAME}_{unique}_link"));

    if polyio::create_dir(&target).await.is_err() {
        return false;
    }

    let linked = polyio::symlink_dir_relative(&target, &link).await.is_ok();
    let works = linked && polyio::read_dir(&link).await.is_ok();

    if linked {
        polyio::remove_symlink_dir(&link).await.ok();
    }
    polyio::remove_dir(&target).await.ok();
    works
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
        settings.data_dir = Some(checked.path.clone());
        chosen = Some(checked.path);
    }

    if let Some(chosen) = &chosen {
        adopt(chosen).await?;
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

    #[test]
    fn a_missing_or_emptied_adopted_folder_is_unavailable() {
        let root = polyio::testing::ScratchDir::new("data_dir_unavailable");
        let dir = root.path().join("OneClient");

        assert!(unavailable(&dir, false));
        assert!(unavailable(&dir, true));

        std::fs::create_dir_all(&dir).unwrap();
        assert!(!unavailable(&dir, false));
        assert!(
            unavailable(&dir, true),
            "an adopted folder without its database"
        );

        std::fs::write(dir.join(paths::DATABASE_FILE), b"").unwrap();
        assert!(!unavailable(&dir, true));
    }

    #[test]
    fn an_empty_mount_point_of_a_folder_used_before_is_unavailable() {
        let root = polyio::testing::ScratchDir::new("data_dir_unmounted");
        let mount = root.path().join("games");
        std::fs::create_dir_all(&mount).unwrap();
        let mut settings = LauncherSettings {
            data_dir: Some(mount.clone()),
            ..LauncherSettings::default()
        };

        assert!(!unavailable(&mount, settings.expects_game_data()));

        settings.data_dir_seen = true;
        assert!(
            unavailable(&mount, settings.expects_game_data()),
            "the partition is not mounted, so a fresh database would land on the mount point"
        );
    }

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
    async fn a_renamed_data_folder_is_used_as_it_stands() {
        let root = polyio::testing::ScratchDir::new("data_dir_renamed");
        let dir = root.join("Games");
        polyio::create_dir_all(dir.join("clusters")).await.unwrap();
        polyio::write(dir.join(paths::DATABASE_FILE), b"db".as_slice())
            .await
            .unwrap();

        assert!(holds_game_data(&dir));
        assert_eq!(
            resolve(&dir).await,
            dir,
            "game data from another install must not get a folder nested inside it"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    async fn game_data(dir: &Path) {
        polyio::create_dir_all(dir.join("clusters")).await.unwrap();
        polyio::write(dir.join(paths::DATABASE_FILE), b"db".as_slice())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn onboarding_refuses_a_data_folder_that_moved_or_is_half_copied() {
        let root = polyio::testing::ScratchDir::new("data_dir_onboarding_refuse");

        let moved = root.join("Moved");
        game_data(&moved).await;
        polyio::write(
            moved.join(relocate::MOVED_MARKER),
            b"E:\\OneClient".as_slice(),
        )
        .await
        .unwrap();
        let refused = check(&moved).await.unwrap_err();
        assert!(refused.contains("E:\\OneClient"), "{refused}");

        let half = root.join("Half");
        game_data(&half).await;
        polyio::write(half.join(relocate::IN_PROGRESS_MARKER), b"".as_slice())
            .await
            .unwrap();
        assert!(check(&half).await.is_err());

        let shared = root.join("Shared");
        game_data(&shared).await;
        assert_eq!(check(&shared).await.unwrap().path, shared);
    }

    #[tokio::test]
    async fn onboarding_into_a_data_folder_only_adds_this_install_s_claim() {
        let _state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("data_dir_onboarding_claim");
        let shared = root.join("Shared");
        game_data(&shared).await;

        adopt(&shared).await.unwrap();

        let id = relocate::install_id().await.unwrap();
        let mut top: Vec<_> = std::fs::read_dir(&shared)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        top.sort();
        assert_eq!(
            top,
            [
                OsString::from(relocate::CLAIMS_DIR),
                OsString::from("clusters"),
                OsString::from(paths::DATABASE_FILE)
            ]
        );
        let claims: Vec<_> = std::fs::read_dir(shared.join(relocate::CLAIMS_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(claims, [OsString::from(id)]);

        let empty = root.join("Empty");
        polyio::create_dir_all(&empty).await.unwrap();
        adopt(&empty).await.unwrap();
        assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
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
    async fn checking_a_folder_that_exists_leaves_no_probes() {
        let root = polyio::testing::ScratchDir::new("data_dir_check_exact");
        polyio::create_dir_all(root.path()).await.unwrap();
        let mine = root.join(format!("{LINK_PROBE_NAME}_link"));
        polyio::write(&mine, b"mine".as_slice()).await.unwrap();

        let checked = check_exact(root.path()).await.unwrap();
        assert_eq!(checked.path, root.path());
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);

        std::fs::remove_dir_all(root.path()).ok();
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
        let left: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![OsString::from("holiday.jpg")]);

        std::fs::remove_dir_all(root.path()).ok();
    }
}
