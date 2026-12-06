use std::ffi::OsString;
use std::path::{Path, PathBuf};

use oneclient_common::paths;

use super::launcher::LauncherSettings;
use super::store::save_settings;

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
    let mut chosen = None;

    if let Some(picked) = picked {
        let checked = check(&picked).await?;

        polyio::create_dir_all(&checked.path)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", checked.path.display()))?;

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

    let roots: Vec<PathBuf> = ONEDRIVE_VARS
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();

    in_onedrive_under(path, &roots)
}

const ONEDRIVE_VARS: [&str; 3] = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

fn in_onedrive_under(path: &Path, roots: &[PathBuf]) -> bool {
    let target = normalized(path);

    let under_root = roots
        .iter()
        .map(|root| normalized(root))
        .filter(|root| !root.is_empty())
        .any(|root| target == root || target.starts_with(&format!("{root}/")));

    under_root
        || target
            .split('/')
            .any(|part| part == "onedrive" || part.starts_with("onedrive - "))
}

// Windows paths are case-insensitive, so compare lowercased
fn normalized(path: &Path) -> String {
    let text = path.to_string_lossy().to_lowercase().replace('\\', "/");
    let text = if let Some(rest) = text.strip_prefix("//?/unc/") {
        format!("//{rest}")
    } else if let Some(rest) = text.strip_prefix("//?/") {
        rest.to_owned()
    } else {
        text
    };

    text.trim_end_matches('/').to_owned()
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
    fn onedrive_folders_are_spotted_whatever_the_case() {
        let roots = [
            PathBuf::new(),
            PathBuf::from(r"C:\Users\Steve\OneDrive"),
            PathBuf::from(r"C:\Users\Steve\OneDrive - Contoso"),
        ];

        let inside = [
            r"c:\users\steve\onedrive\Games\OneClient",
            r"C:\Users\Steve\OneDrive",
            r"C:\Users\Steve\OneDrive\",
            r"C:\Users\Steve\OneDrive\Documents\OneClient",
            r"\\?\C:\Users\Steve\OneDrive\Documents\OneClient",
            r"C:/Users/Steve/OneDrive - Contoso/OneClient",
        ];
        for path in inside {
            assert!(
                in_onedrive_under(Path::new(path), &roots),
                "{path} is in OneDrive"
            );
        }

        let outside = [
            r"C:\Users\Steve\OneDriveBackup",
            r"C:\Users\Steve\AppData\Roaming\Polyfrost\OneClient",
            r"D:\Games\OneClient",
            r"\\?\D:\Games\OneClient",
        ];
        for path in outside {
            assert!(
                !in_onedrive_under(Path::new(path), &roots),
                "{path} is not in OneDrive"
            );
        }
    }

    #[test]
    fn a_onedrive_folder_is_spotted_without_the_env_vars() {
        for path in [
            r"C:\Users\Steve\OneDrive\Documents\OneClient",
            r"E:\ONEDRIVE\OneClient",
            r"C:\Users\Steve\onedrive - Contoso\OneClient",
            "/Users/Steve/OneDrive/Documents/OneClient",
        ] {
            assert!(
                in_onedrive_under(Path::new(path), &[]),
                "{path} is in OneDrive"
            );
        }

        for path in [
            r"C:\Users\Steve\OneDriveBackup\OneClient",
            r"C:\Users\Steve\Documents\MyOneDrive\OneClient",
            r"C:\Users\Steve\AppData\Roaming\Polyfrost\OneClient",
            "/Users/Steve/Games/OneClient",
        ] {
            assert!(
                !in_onedrive_under(Path::new(path), &[]),
                "{path} is not in OneDrive"
            );
        }
    }

    #[test]
    fn only_windows_looks_for_onedrive() {
        let path = Path::new(r"C:\Users\Steve\OneDrive\OneClient");
        assert_eq!(in_onedrive(path), cfg!(windows));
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
}
