use std::path::PathBuf;

use freya::prelude::spawn_global;
use oneclient_core::recovery::ReplacedDatabase;

use crate::hooks::Actions;
use crate::i18n::{t, tf};
use crate::launcher::off_ui;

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
        match off_ui(async move {
            oneclient_core::recovery::restore_database(&path, &snapshot).await
        })
        .await
        {
            Ok(replaced) => restart(&actions, &replaced),
            Err(err) => set_error(&actions, tf("oneclient.recovery.restore_failed", &[&err])),
        }
    });
}

pub fn reset(actions: &Actions) {
    let Some(path) = database_path() else { return };

    let actions = actions.clone();
    spawn_global(async move {
        match off_ui(async move { oneclient_core::recovery::reset_database(&path).await }).await {
            Ok(replaced) => restart(&actions, &replaced),
            Err(err) => set_error(&actions, tf("oneclient.recovery.reset_failed", &[&err])),
        }
    });
}

fn restart(actions: &Actions, replaced: &ReplacedDatabase) {
    if replaced.cloud_sync_stopped {
        actions
            .notify(t("oneclient.recovery.cloud_sync_off.title"))
            .body(t("oneclient.recovery.cloud_sync_off.body"))
            .send();
    }

    let station = actions.station();
    let events = actions.events();
    let actions = actions.clone();

    {
        let mut guard = station
            .clone()
            .write_channel(crate::state::AppChannel::Launcher);
        guard.launcher.error = None;
        guard.launcher.snapshots = snapshots().len();
    }

    spawn_global(async move {
        match crate::events::start_launcher(station, events).await {
            Ok(()) => actions.after_startup(),
            Err(err) => crate::events::report_startup_failure(&station, &err),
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
