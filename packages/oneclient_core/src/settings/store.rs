use std::path::{Path, PathBuf};

use parking_lot::RwLock;

use crate::{LauncherError, LauncherResult};
use oneclient_common::paths;
use oneclient_events::EventBus;

use super::launcher::LauncherSettings;
use oneclient_cluster::GameSettingsProfile;

static SETTINGS_WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tracing::instrument(level = "debug", skip(notify))]
pub async fn load_settings(notify: Option<&EventBus>) -> LauncherSettings {
    let settings = load_settings_file(notify).await;
    with_overrides(settings, env_overrides())
}

fn env_overrides() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?.strip_prefix(ENV_PREFIX)?.to_ascii_lowercase();
            Some((key, value.into_string().ok()?))
        })
        .collect()
}

/// Any `settings.json` key can be overridden with `ONECLIENT_SETTING_<KEY>`
pub const ENV_PREFIX: &str = "ONECLIENT_SETTING_";

/// Values are read as JSON and fall back to a plain string, so
/// `ONECLIENT_SETTING_THEME=light` and `ONECLIENT_SETTING_MAX_CONCURRENT_REQUESTS=10` both work
fn with_overrides(
    settings: LauncherSettings,
    overrides: impl IntoIterator<Item = (String, String)>,
) -> LauncherSettings {
    let mut overrides = overrides.into_iter().peekable();
    if overrides.peek().is_none() {
        return settings;
    }
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::to_value(&settings) else {
        return settings;
    };

    for (key, raw) in overrides {
        let Some(value) = serde_json::from_str(&raw)
            .ok()
            .into_iter()
            .chain([serde_json::Value::String(raw)])
            .find(|value| fits(&key, value).is_ok())
        else {
            tracing::warn!(
                "ignored invalid {ENV_PREFIX}{}, keeping the saved `{key}`",
                key.to_ascii_uppercase()
            );
            continue;
        };
        tracing::info!(
            "setting `{key}` overridden by {ENV_PREFIX}{}",
            key.to_ascii_uppercase()
        );
        fields.insert(key, value);
    }

    salvaged_settings(serde_json::Value::Object(fields))
}

async fn load_settings_file(notify: Option<&EventBus>) -> LauncherSettings {
    match async {
        let path = paths::settings_file()?;
        let exists = polyio::try_exists(&path).await?;

        Ok::<LauncherSettings, LauncherError>(if !exists {
            LauncherSettings::default()
        } else {
            let data = polyio::read(&path).await?;
            let mut settings =
                salvaged_settings(serde_json::from_slice::<serde_json::Value>(&data)?);
            settings.migrate();
            settings
        })
    }
    .await
    {
        Ok(settings) => settings,
        Err(err) => {
            tracing::warn!("failed to read settings file: {err}");

            if let Some(notify) = notify {
                notify
                    .notify("Settings")
                    .body("Failed to load settings")
                    .error()
                    .send();
            }

            recover_after_failed_load().await
        }
    }
}

async fn recover_after_failed_load() -> LauncherSettings {
    let mut settings = LauncherSettings::default();

    let Ok(path) = paths::settings_file() else {
        return settings;
    };

    let Ok(data) = polyio::read(&path).await else {
        return settings;
    };

    match serde_json::from_slice::<serde_json::Value>(&data) {
        Ok(value) => {
            settings = salvaged_settings(value);
            settings.migrate();
        }
        Err(err) => {
            tracing::warn!("settings file is not valid JSON: {err}");

            let Ok(aside) = paths::damaged_settings_file() else {
                return settings;
            };

            match polyio::rename(&path, &aside).await {
                Ok(()) => {
                    tracing::warn!(path = %aside.display(), "kept the damaged settings file")
                }
                Err(err) => {
                    tracing::warn!("could not set the damaged settings file aside: {err}")
                }
            }
        }
    }

    settings
}

/// Keeps every field that parses on its own so one bad value only resets itself
fn salvaged_settings(value: serde_json::Value) -> LauncherSettings {
    let serde_json::Value::Object(fields) = value else {
        tracing::warn!("settings file is not a JSON object");
        return LauncherSettings::default();
    };

    let kept: serde_json::Map<_, _> = fields
        .into_iter()
        .filter(|(key, field)| {
            let fits = fits(key, field);
            if let Err(err) = &fits {
                tracing::warn!("reset setting `{key}` to its default: {err}");
            }
            fits.is_ok()
        })
        .collect();

    serde_json::from_value(serde_json::Value::Object(kept)).unwrap_or_default()
}

fn fits(key: &str, field: &serde_json::Value) -> serde_json::Result<LauncherSettings> {
    let single = serde_json::Value::Object([(key.to_owned(), field.clone())].into_iter().collect());
    serde_json::from_value(single)
}

#[tracing::instrument(level = "debug", skip(settings))]
pub async fn save_settings(settings: &LauncherSettings) -> LauncherResult<()> {
    let _guard = SETTINGS_WRITE.lock().await;
    write_settings(settings).await
}

async fn write_settings(settings: &LauncherSettings) -> LauncherResult<()> {
    let path = paths::settings_file()?;

    let overridden: Vec<String> = env_overrides().into_iter().map(|(key, _)| key).collect();
    let stored = if overridden.is_empty() {
        None
    } else {
        polyio::read(&path)
            .await
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
    };
    let data = serde_json::to_string_pretty(&without_overrides(settings, stored, overridden)?)?;
    polyio::write_atomic(path, data).await?;
    Ok(())
}

/// Environment overrides only live in memory, so overridden keys keep whatever the file had
fn without_overrides(
    settings: &LauncherSettings,
    stored: Option<serde_json::Value>,
    overridden: impl IntoIterator<Item = String>,
) -> serde_json::Result<serde_json::Value> {
    let mut value = serde_json::to_value(settings)?;
    let stored = match stored {
        Some(serde_json::Value::Object(stored)) => stored,
        _ => serde_json::Map::new(),
    };
    if let serde_json::Value::Object(fields) = &mut value {
        for key in overridden {
            match stored.get(&key) {
                Some(saved) => fields.insert(key, saved.clone()),
                None => fields.remove(&key),
            };
        }
    }
    Ok(value)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StoredDataDirs {
    pub data_dir: Option<PathBuf>,
    pub previous_data_dir: Option<PathBuf>,
}

pub async fn stored_data_dirs() -> Result<StoredDataDirs, String> {
    let path = paths::settings_file().map_err(|err| err.to_string())?;
    let fields = read_settings_object(&path).await?;
    Ok(data_dirs_in(&fields))
}

pub async fn store_data_dirs(dirs: &StoredDataDirs) -> Result<(), String> {
    let path = paths::settings_file().map_err(|err| err.to_string())?;
    let _guard = SETTINGS_WRITE.lock().await;
    write_data_dirs(&path, dirs).await
}

async fn write_data_dirs(path: &Path, dirs: &StoredDataDirs) -> Result<(), String> {
    let mut fields = read_settings_object(path).await?;

    for (key, value) in [
        ("data_dir", &dirs.data_dir),
        ("previous_data_dir", &dirs.previous_data_dir),
    ] {
        let value = serde_json::to_value(value).map_err(|err| err.to_string())?;
        fields.insert(key.to_owned(), value);
    }

    let data = serde_json::to_string_pretty(&serde_json::Value::Object(fields))
        .map_err(|err| err.to_string())?;
    polyio::write_atomic(path, data)
        .await
        .map_err(|err| format!("Couldn't write {}: {err}", path.display()))
}

async fn read_settings_object(
    path: &Path,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let data = polyio::read(path)
        .await
        .map_err(|err| format!("Couldn't read {}: {err}", path.display()))?;

    match serde_json::from_slice(&data) {
        Ok(serde_json::Value::Object(fields)) => Ok(fields),
        Ok(_) => Err(format!("{} is not a settings file.", path.display())),
        Err(err) => Err(format!("Couldn't read {}: {err}", path.display())),
    }
}

fn data_dirs_in(fields: &serde_json::Map<String, serde_json::Value>) -> StoredDataDirs {
    let dir = |key: &str| {
        fields
            .get(key)
            .and_then(|value| serde_json::from_value::<Option<PathBuf>>(value.clone()).ok())
            .flatten()
    };

    StoredDataDirs {
        data_dir: dir("data_dir"),
        previous_data_dir: dir("previous_data_dir"),
    }
}

#[tracing::instrument(level = "debug", skip(services, settings))]
pub async fn save_settings_and_apply(
    services: &crate::LauncherServices,
    settings: &LauncherSettings,
) -> LauncherResult<()> {
    let _guard = SETTINGS_WRITE.lock().await;
    write_settings_and_apply(services, settings).await
}

async fn write_settings_and_apply(
    services: &crate::LauncherServices,
    settings: &LauncherSettings,
) -> LauncherResult<()> {
    write_settings(settings).await?;
    let config = super::net_config(settings);
    oneclient_polyplus::set_base_url(&config.plus_api_url);
    services.requester.set_config(config);
    Ok(())
}

/// Take the snapshot only after the previous save is finished. An older pending
/// task cannot overwrite a newer launcher edit with an outdated snapshot.
async fn with_current_settings<T>(
    settings: &RwLock<LauncherSettings>,
    write: impl AsyncFnOnce(&LauncherSettings) -> T,
) -> T {
    let _guard = SETTINGS_WRITE.lock().await;
    let snapshot = settings.read().clone();
    write(&snapshot).await
}

pub async fn save_current_settings(settings: &RwLock<LauncherSettings>) -> LauncherResult<()> {
    with_current_settings(settings, write_settings).await
}

pub async fn save_current_settings_and_apply(
    services: &crate::LauncherServices,
    settings: &RwLock<LauncherSettings>,
) -> LauncherResult<()> {
    with_current_settings(settings, async |snapshot| {
        write_settings_and_apply(services, snapshot).await
    })
    .await
}

#[tracing::instrument(level = "debug", skip_all)]
pub async fn save_global_profile(
    settings: &RwLock<LauncherSettings>,
    global: GameSettingsProfile,
) -> LauncherResult<()> {
    {
        let mut lock = settings.write();
        lock.global_game_settings = global;
    }

    save_current_settings(settings).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn moving_the_data_folder_touches_only_its_two_fields() {
        let root = polyio::testing::ScratchDir::new("settings_data_dirs");
        polyio::create_dir_all(root.path()).await.unwrap();
        let path = root.join("settings.json");
        polyio::write(
            &path,
            br#"{"theme":"midnight","data_dir":"C:\\Users\\Steve\\OneDrive\\OneClient","from_a_newer_build":[1,2]}"#.as_slice(),
        )
        .await
        .unwrap();

        let fields = read_settings_object(&path).await.unwrap();
        assert_eq!(
            data_dirs_in(&fields).data_dir,
            Some(PathBuf::from(r"C:\Users\Steve\OneDrive\OneClient"))
        );

        let moved = StoredDataDirs {
            data_dir: Some(PathBuf::from("/home/steve/OneClient")),
            previous_data_dir: Some(PathBuf::from(r"C:\Users\Steve\OneDrive\OneClient")),
        };
        write_data_dirs(&path, &moved).await.unwrap();

        let fields = read_settings_object(&path).await.unwrap();
        assert_eq!(data_dirs_in(&fields), moved);
        assert_eq!(fields["theme"], "midnight");
        assert_eq!(
            fields["from_a_newer_build"],
            serde_json::json!([1, 2]),
            "a field this build does not know survives"
        );
        assert_eq!(fields.len(), 4);

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn a_settings_file_that_does_not_parse_is_left_alone() {
        let root = polyio::testing::ScratchDir::new("settings_data_dirs_broken");
        polyio::create_dir_all(root.path()).await.unwrap();
        let path = root.join("settings.json");
        polyio::write(&path, b"{ half a file".as_slice())
            .await
            .unwrap();

        let moved = StoredDataDirs {
            data_dir: Some(PathBuf::from("/home/steve/OneClient")),
            previous_data_dir: None,
        };
        assert!(write_data_dirs(&path, &moved).await.is_err());
        assert_eq!(polyio::read(&path).await.unwrap(), b"{ half a file");

        let missing = root.join("missing.json");
        assert!(write_data_dirs(&missing, &moved).await.is_err());
        assert!(!missing.exists(), "no settings file is made from nothing");

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn delayed_save_cannot_overwrite_a_later_theme_selection() {
        let settings = RwLock::new(LauncherSettings::default());
        let saved = std::sync::Mutex::new(Vec::new());
        let (started, waiting_for_first) = tokio::sync::oneshot::channel();
        let (finish_first, wait_for_edit) = tokio::sync::oneshot::channel();
        let first = with_current_settings(&settings, async |snapshot| {
            started.send(()).unwrap();
            wait_for_edit.await.unwrap();
            saved.lock().unwrap().push(snapshot.theme.clone());
        });
        let second = async {
            waiting_for_first.await.unwrap();
            settings.write().theme = "system:minecraft-dark".into();
            let mut latest = std::pin::pin!(with_current_settings(&settings, async |snapshot| {
                saved.lock().unwrap().push(snapshot.theme.clone());
            }));
            assert!(
                std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(latest.as_mut().poll(cx).is_pending())
                })
                .await
            );
            finish_first.send(()).unwrap();
            latest.await;
        };
        tokio::join!(first, second);
        assert_eq!(*saved.lock().unwrap(), ["dark", "system:minecraft-dark"]);
    }

    fn salvage(raw: &str) -> LauncherSettings {
        salvaged_settings(serde_json::from_str(raw).expect("valid json"))
    }

    #[test]
    fn one_bad_field_does_not_cost_the_user_their_library() {
        let raw = r#"{"max_concurrent_requests":"25","theme":42,"log_debug":true,"data_dir":"D:\\OneClient"}"#;
        let settings = salvage(raw);

        assert_eq!(
            settings.data_dir,
            Some(std::path::PathBuf::from("D:\\OneClient")),
            "the location has to survive whatever else is wrong with the file"
        );
        assert!(settings.log_debug);
        assert_eq!(settings.theme, "dark");
        assert_eq!(settings.max_concurrent_requests, 25);
    }

    #[test]
    fn the_default_location_stays_the_default() {
        assert_eq!(salvage(r#"{"log_debug":true}"#).data_dir, None);
        assert_eq!(salvage(r#"{"data_dir":null}"#).data_dir, None);
        assert_eq!(salvage(r#"{"data_dir":42}"#).data_dir, None);
    }

    #[test]
    fn env_overrides_are_never_saved() {
        let key = || "max_concurrent_requests".to_owned();
        for (saved, env, effective) in [(25, "7", 7), (41, "typo", 41)] {
            let stored = serde_json::json!({ "max_concurrent_requests": saved });
            let settings = with_overrides(salvage(&stored.to_string()), [(key(), env.to_owned())]);
            assert_eq!(settings.max_concurrent_requests, effective);

            let written = without_overrides(&settings, Some(stored), [key()]).unwrap();
            assert_eq!(written["max_concurrent_requests"], saved);
        }
    }
}
