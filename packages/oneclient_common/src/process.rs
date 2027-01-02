pub fn no_window(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(target_os = "linux")]
const APPIMAGE_ENV: [&str; 10] = [
    "LD_LIBRARY_PATH",
    "PATH",
    "XDG_DATA_DIRS",
    "GSETTINGS_SCHEMA_DIR",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
    "QT_PLUGIN_PATH",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
];

pub fn strip_appimage_env(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        let Some(appdir) = std::env::var_os("APPDIR") else {
            return;
        };
        let appdir = appdir.to_string_lossy();

        for key in APPIMAGE_ENV {
            let Ok(value) = std::env::var(key) else {
                continue;
            };
            let kept = value
                .split(':')
                .filter(|entry| !entry.is_empty() && !entry.starts_with(&*appdir))
                .collect::<Vec<_>>();
            if kept.is_empty() {
                command.env_remove(key);
            } else {
                command.env(key, kept.join(":"));
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// Steam sets `LD_LIBRARY_PATH` to its own runtime libraries and keeps the
/// original in `SYSTEM_LD_LIBRARY_PATH`. Children that inherit the runtime
/// libraries (`xdg-open`, browsers) can fail to start against the host's.
pub fn strip_steam_runtime_env(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        let Some(system) = std::env::var_os("SYSTEM_LD_LIBRARY_PATH") else {
            return;
        };
        if system.is_empty() {
            command.env_remove("LD_LIBRARY_PATH");
        } else {
            command.env("LD_LIBRARY_PATH", system);
        }
    }

    #[cfg(not(target_os = "linux"))]
    let _ = command;
}
