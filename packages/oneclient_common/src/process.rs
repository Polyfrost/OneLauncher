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

pub fn strip_appimage_env(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        let Some(appdir) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) else {
            return;
        };
        for (key, value) in appimage_free_env(&appdir.to_string_lossy(), std::env::vars_os()) {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
    }

    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

#[cfg(target_os = "linux")]
fn appimage_free_env(
    appdir: &str,
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, Option<String>)> {
    vars.filter_map(|(key, value)| {
        let value = value.to_string_lossy();
        if !value.contains(appdir) {
            return None;
        }
        let kept = value
            .split(':')
            .filter(|entry| !entry.is_empty() && !entry.starts_with(appdir))
            .collect::<Vec<_>>();
        Some((key, (!kept.is_empty()).then(|| kept.join(":"))))
    })
    .collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::ffi::OsString;

    use super::appimage_free_env;

    #[test]
    fn every_variable_pointing_into_the_appimage_is_cleaned() {
        let appdir = "/tmp/.mount_OneClixyz";
        let vars = [
            (
                "PATH",
                "/tmp/.mount_OneClixyz/usr/bin:/usr/local/bin:/usr/bin",
            ),
            ("LD_LIBRARY_PATH", "/tmp/.mount_OneClixyz/usr/lib"),
            ("GTK_PATH", "/tmp/.mount_OneClixyz/usr/lib/gtk-3.0"),
            (
                "GIO_MODULE_DIR",
                "/tmp/.mount_OneClixyz/usr/lib/gio/modules",
            ),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_OneClixyz/usr/lib/gdk-pixbuf-2.0/loaders.cache",
            ),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_OneClixyz/usr/share:/usr/share",
            ),
            ("HOME", "/home/deck"),
            ("DISPLAY", ":0"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value)));

        let mut cleaned = appimage_free_env(appdir, vars.into_iter());
        cleaned.sort();

        let expected = [
            ("GDK_PIXBUF_MODULE_FILE", None),
            ("GIO_MODULE_DIR", None),
            ("GTK_PATH", None),
            ("LD_LIBRARY_PATH", None),
            ("PATH", Some("/usr/local/bin:/usr/bin")),
            ("XDG_DATA_DIRS", Some("/usr/share")),
        ]
        .map(|(key, value)| (OsString::from(key), value.map(str::to_string)));
        assert_eq!(cleaned, expected);
    }
}
