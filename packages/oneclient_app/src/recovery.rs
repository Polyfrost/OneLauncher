use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use freya::prelude::spawn_global;
use oneclient_core::settings::data_dir;

use crate::hooks::Actions;
use crate::i18n::{t, tf};
use crate::launcher::{off_ui, off_ui_blocking};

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

pub fn boot(actions: &Actions) {
    let startup = actions.clone();
    let station = actions.station();
    let events = actions.events();
    let rescue_bus = events.clone();

    spawn_global(async move {
        match crate::events::start_launcher(station, events).await {
            // Must follow startup `sync_bundles` needs the launcher handle and firing
            // it early leaves `syncing_bundles` stuck disabling every launch button
            Ok(()) => {
                startup.sync_bundles();
                startup.start_cloud_sync();
                Actions::check_sessions();
                crate::microsoft_java::spawn_auto_install();
            }
            Err(err) => {
                crate::events::report_startup_failure(&station, &err);
                crate::updater::spawn_update_check(false, rescue_bus);
            }
        }
    });
}

static SWITCHING_DATA_DIR: AtomicBool = AtomicBool::new(false);

pub fn unreachable_message(dir: &Path, reason: &str) -> String {
    tf(
        "oneclient.startup.data_dir.unreachable",
        &[&dir.display(), &reason],
    )
}

pub fn retry_data_dir(actions: &Actions, dir: PathBuf) {
    if SWITCHING_DATA_DIR.swap(true, Ordering::SeqCst) {
        return;
    }

    match data_dir::unreachable(&dir) {
        Some(err) => {
            SWITCHING_DATA_DIR.store(false, Ordering::SeqCst);
            set_error(actions, unreachable_message(&dir, &err.to_string()));
        }
        None => {
            oneclient_common::paths::set_data_dir(dir);
            resume(actions);
        }
    }
}

pub fn choose_data_dir(actions: &Actions) {
    if SWITCHING_DATA_DIR.swap(true, Ordering::SeqCst) {
        return;
    }

    let actions = actions.clone();
    spawn_global(async move {
        let Some(handle) = rfd::AsyncFileDialog::new()
            .set_title(t("oneclient.startup.data_dir.picker_title"))
            .pick_folder()
            .await
        else {
            SWITCHING_DATA_DIR.store(false, Ordering::SeqCst);
            return;
        };

        switch_data_dir(&actions, Some(handle.path().to_path_buf())).await;
    });
}

pub fn default_data_dir(actions: &Actions) {
    if SWITCHING_DATA_DIR.swap(true, Ordering::SeqCst) {
        return;
    }

    let actions = actions.clone();
    spawn_global(async move { switch_data_dir(&actions, None).await });
}

async fn switch_data_dir(actions: &Actions, picked: Option<PathBuf>) {
    match off_ui(async move { data_dir::switch(picked.as_deref()).await }).await {
        Ok(_) => resume(actions),
        Err(message) => {
            SWITCHING_DATA_DIR.store(false, Ordering::SeqCst);
            set_error(actions, message);
        }
    }
}

fn resume(actions: &Actions) {
    {
        let mut station = actions.station();
        let mut guard = station.write_channel(crate::state::AppChannel::Launcher);
        if guard.launcher.unreachable_data_dir.take().is_none() {
            return;
        }
        guard.launcher.error = None;
    }

    boot(actions);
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
