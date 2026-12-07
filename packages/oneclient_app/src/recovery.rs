use std::path::{Path, PathBuf};

use freya::prelude::spawn_global;

use crate::hooks::Actions;
use crate::i18n::{t, tf};
use crate::launcher::off_ui_blocking;

pub fn database_path() -> Option<PathBuf> {
    oneclient_common::paths::database_file().ok()
}

pub fn snapshots() -> Vec<PathBuf> {
    database_path()
        .map(|path| oneclient_db::backup::list(&path))
        .unwrap_or_default()
}

pub fn open_data_folder() {
    let Ok(dir) = oneclient_common::paths::data_dir() else {
        return;
    };

    crate::platform::open_path(&dir.to_string_lossy());
}

pub fn restore_latest(actions: &Actions) {
    let Some(path) = database_path() else { return };
    let Some(snapshot) = snapshots().into_iter().next() else {
        set_error(actions, t("oneclient.recovery.no_snapshots").to_owned());
        return;
    };

    let actions = actions.clone();
    spawn_global(async move {
        match off_ui_blocking(move || oneclient_db::backup::restore(&path, &snapshot)).await {
            Ok(_) => retry(&actions),
            Err(err) => set_error(&actions, tf("oneclient.recovery.restore_failed", &[&err])),
        }
    });
}

pub fn reset(actions: &Actions) {
    let Some(path) = database_path() else { return };

    let actions = actions.clone();
    spawn_global(async move {
        match off_ui_blocking(move || oneclient_db::backup::reset(&path)).await {
            Ok(_) => retry(&actions),
            Err(err) => set_error(&actions, tf("oneclient.recovery.reset_failed", &[&err])),
        }
    });
}

fn retry(actions: &Actions) {
    let station = actions.station();
    let events = actions.events();

    {
        let mut guard = station
            .clone()
            .write_channel(crate::state::AppChannel::Launcher);
        guard.launcher.error = None;
        guard.launcher.snapshots = snapshots().len();
    }

    spawn_global(async move {
        if let Err(err) = crate::events::start_launcher(station, events).await {
            crate::events::report_startup_failure(&station, &err);
        }
    });
}

fn set_error(actions: &Actions, message: String) {
    let mut guard = actions
        .station()
        .write_channel(crate::state::AppChannel::Launcher);
    guard.launcher.error = Some(message);
    guard.launcher.snapshots = snapshots().len();
}

pub enum DataDirWait {
    Available,
    Quit,
    Unanswered,
}

pub fn wait_for_data_dir(dir: &Path, expects_game_data: bool) -> DataDirWait {
    let settings = oneclient_common::paths::settings_file()
        .map(|path| path.display().to_string())
        .unwrap_or_default();

    while oneclient_core::settings::data_dir::unavailable(dir, expects_game_data) {
        let message = tf(
            "oneclient.recovery.data_dir_missing.body",
            &[&dir.display(), &settings],
        );
        eprintln!("{message}");

        match rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(t("oneclient.recovery.data_dir_missing.title"))
            .set_description(message)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
        {
            rfd::MessageDialogResult::Yes => {}
            rfd::MessageDialogResult::No => return DataDirWait::Quit,
            _ => return DataDirWait::Unanswered,
        }
    }

    DataDirWait::Available
}
