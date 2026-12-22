use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use freya::prelude::{spawn, use_hook};
use notify::{Event, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use crate::launcher::off_ui_blocking;

const WATCH_QUIET: Duration = Duration::from_millis(400);

pub(crate) fn use_folder_watch(
    folder: Option<PathBuf>,
    watch_children: bool,
    relevant: fn(&Path, &Event) -> bool,
    on_change: impl Fn() + 'static,
) {
    use_watch(
        folder,
        RecursiveMode::NonRecursive,
        watch_children,
        relevant,
        on_change,
    );
}

pub(crate) fn use_recursive_folder_watch(
    folder: Option<PathBuf>,
    relevant: fn(&Path, &Event) -> bool,
    on_change: impl Fn() + 'static,
) {
    use_watch(folder, RecursiveMode::Recursive, false, relevant, on_change);
}

fn use_watch(
    folder: Option<PathBuf>,
    mode: RecursiveMode,
    watch_children: bool,
    relevant: fn(&Path, &Event) -> bool,
    on_change: impl Fn() + 'static,
) {
    use_hook(move || {
        let Some(folder) = folder else {
            return;
        };

        spawn(async move {
            if let Err(err) = watch_folder(&folder, mode, watch_children, relevant, on_change).await
            {
                tracing::warn!(
                    folder = %folder.display(),
                    error = %err,
                    "not watching the folder; the list will refresh on re-entry only"
                );
            }
        });
    });
}

async fn watch_folder(
    folder: &Path,
    mode: RecursiveMode,
    watch_children: bool,
    relevant: fn(&Path, &Event) -> bool,
    on_change: impl Fn(),
) -> notify::Result<()> {
    off_ui_blocking({
        let folder = folder.to_path_buf();
        move || std::fs::create_dir_all(folder)
    })
    .await?;

    let root = folder.to_path_buf();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<Event>| match event {
            Ok(event) if relevant(&root, &event) => {
                let _ = tx.send(());
            }
            Ok(_) => {}
            Err(err) => tracing::debug!(error = %err, "folder watcher reported an error"),
        })?;
    watcher.watch(folder, mode)?;

    let mut children = HashSet::new();
    if watch_children {
        sync_children(&mut watcher, folder, &mut children).await;
    }

    let mut pending = false;
    loop {
        tokio::select! {
            biased;

            event = rx.recv() => {
                if event.is_none() {
                    return Ok(());
                }
                pending = true;
            }

            () = quiet_period(pending) => {
                pending = false;
                if watch_children {
                    sync_children(&mut watcher, folder, &mut children).await;
                }
                on_change();
            }
        }
    }
}

fn subfolders(folder: &Path) -> HashSet<PathBuf> {
    std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

async fn sync_children(
    watcher: &mut impl Watcher,
    folder: &Path,
    watched: &mut HashSet<PathBuf>,
) {
    let folder = folder.to_path_buf();
    let current = off_ui_blocking(move || subfolders(&folder)).await;

    let mut paths = watcher.paths_mut();
    for gone in watched.difference(&current) {
        let _ = paths.remove(gone);
    }
    for added in current.difference(watched) {
        if let Err(err) = paths.add(added, RecursiveMode::NonRecursive) {
            tracing::debug!(path = %added.display(), error = %err, "could not watch subfolder");
        }
    }
    if let Err(err) = paths.commit() {
        tracing::debug!(error = %err, "could not update subfolder watches");
    }

    *watched = current;
}

async fn quiet_period(pending: bool) {
    if pending {
        tokio::time::sleep(WATCH_QUIET).await;
    } else {
        std::future::pending::<()>().await;
    }
}
