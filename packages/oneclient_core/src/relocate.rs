use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use oneclient_content::packages::store::{manifest, remove_entry};
use oneclient_db::DbPool;
use sqlx::Acquire;

use oneclient_common::paths;

use crate::LauncherState;
use crate::settings::data_dir;
use crate::settings::store::{self, save_current_settings};
use crate::storage::{dir_size, format_bytes};

pub const IN_PROGRESS_MARKER: &str = ".oneclient_migrating";

static IN_PROGRESS: AtomicBool = AtomicBool::new(false);

#[must_use]
pub fn in_progress() -> bool {
    IN_PROGRESS.load(Ordering::SeqCst)
}

struct InProgress;

impl InProgress {
    fn begin() -> Self {
        IN_PROGRESS.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for InProgress {
    fn drop(&mut self) {
        IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

const HEADROOM: f64 = 1.05;

const REPORT_EVERY: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelocationPlan {
    pub from: PathBuf,
    pub to: PathBuf,
    pub bytes: u64,
    pub available: Option<u64>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationOutcome {
    pub to: PathBuf,
    pub bytes: u64,
    pub skipped_links: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftovers {
    pub path: PathBuf,
    pub bytes: u64,
}

pub async fn plan(state: &LauncherState, picked: &Path) -> Result<RelocationPlan, String> {
    let from = ready_to_move(state)?;
    let checked = data_dir::check(picked).await?;

    weigh(state, from, checked, &[]).await
}

pub async fn plan_default(state: &LauncherState) -> Result<RelocationPlan, String> {
    let from = ready_to_move(state)?;
    let home = data_dir::default_path()?;

    if home == from {
        return Err("Your game data is already in the default folder.".to_string());
    }

    let keep = config_owned_names(&home);
    let checked = data_dir::check_exact(&home).await?;

    weigh(state, from, checked, &keep).await
}

fn ready_to_move(state: &LauncherState) -> Result<PathBuf, String> {
    let from = current_dir()?;

    if let Some(reason) = busy_reason(state) {
        return Err(reason);
    }

    if let Some(reason) = restart_pending(state, &from) {
        return Err(reason);
    }

    Ok(from)
}

async fn weigh(
    state: &LauncherState,
    from: PathBuf,
    checked: data_dir::DataDirCheck,
    settled: &[OsString],
) -> Result<RelocationPlan, String> {
    let previous = state.settings.read().previous_data_dir.clone();
    let skip = skipped_names(&from);

    weigh_paths(from, checked, settled, previous, &skip).await
}

async fn weigh_paths(
    from: PathBuf,
    checked: data_dir::DataDirCheck,
    settled: &[OsString],
    previous: Option<PathBuf>,
    skip: &[OsString],
) -> Result<RelocationPlan, String> {
    let to = checked.path;

    if to == from {
        return Err("Your game data is already there.".to_string());
    }

    if to.starts_with(&from) || from.starts_with(&to) {
        return Err(format!(
            "Pick a folder outside {} (one cannot hold the other).",
            from.display()
        ));
    }

    if incomplete(&to) {
        return Err(interrupted_message(&to));
    }

    if let Some(old) = leftovers_at(previous).await {
        return Err(format!(
            "Clear the {} still sitting in {} first. OneClient keeps track of one old folder at a time.",
            format_bytes(old.bytes),
            old.path.display()
        ));
    }

    if !data_dir::looks_empty(&to, settled).await {
        return Err(format!(
            "{} is not empty. Pick an empty folder.",
            to.display()
        ));
    }

    let bytes = collect(&from, skip).await?.total;
    let available = data_dir::available_space(&to);

    if let Some(available) = available
        && (available as f64) < bytes as f64 * HEADROOM
    {
        return Err(format!(
            "{} needs {} and only {} is free there.",
            to.display(),
            format_bytes(bytes),
            format_bytes(available)
        ));
    }

    Ok(RelocationPlan {
        from,
        to,
        bytes,
        available,
        warning: checked.warning,
    })
}

/// `on_copied` is handed the bytes written and the total to write, throttled to
/// one call per [`REPORT_EVERY`] bytes plus a final one when the tree lands
#[tracing::instrument(skip(state, plan, on_copied), fields(from = %plan.from.display(), to = %plan.to.display()))]
pub async fn relocate(
    state: &LauncherState,
    plan: &RelocationPlan,
    mut on_copied: impl FnMut(u64, u64),
) -> Result<RelocationOutcome, String> {
    if let Some(reason) = busy_reason(state) {
        return Err(reason);
    }

    if plan.from != current_dir()? {
        return Err("The data folder changed since this move was planned.".to_string());
    }

    if let Some(reason) = restart_pending(state, &plan.from) {
        return Err(reason);
    }

    let _in_progress = InProgress::begin();

    drop_materialized_content(state).await;

    let copied = copy_out(
        &plan.from,
        &plan.to,
        &skipped_names(&plan.from),
        &config_owned_names(&plan.to),
        &mut on_copied,
        async |_: &Found| finish_with_snapshot(state, plan).await,
    )
    .await?;

    if let Err(err) = commit(state, &plan.from, &plan.to).await {
        undo(&plan.to, &copied.written).await;
        return Err(err);
    }

    tracing::info!(
        bytes = copied.bytes,
        path = %plan.to.display(),
        "the game data moved; a restart picks up the new folder"
    );

    Ok(RelocationOutcome {
        to: plan.to.clone(),
        bytes: copied.bytes,
        skipped_links: copied.links,
    })
}

pub async fn plan_rescue() -> Result<RelocationPlan, String> {
    let from = current_dir()?;
    let stored = store::stored_data_dirs().await?;
    rescue_allowed(&stored, &from)?;

    let home = data_dir::default_path()?;
    if home == from {
        return Err("Your game data is already in the default folder.".to_string());
    }

    let keep = config_owned_names(&home);
    let checked = data_dir::check_exact(&home).await?;

    weigh_paths(
        from.clone(),
        checked,
        &keep,
        stored.previous_data_dir,
        &rescue_skipped_names(&from),
    )
    .await
}

fn rescue_allowed(stored: &store::StoredDataDirs, from: &Path) -> Result<(), String> {
    match &stored.data_dir {
        Some(settled) if settled != from => Err(format!(
            "A move to {} is already waiting. Restart OneClient to finish it.",
            settled.display()
        )),
        _ => Ok(()),
    }
}

#[tracing::instrument(skip(plan, on_copied), fields(from = %plan.from.display(), to = %plan.to.display()))]
pub async fn rescue(
    plan: &RelocationPlan,
    mut on_copied: impl FnMut(u64, u64),
) -> Result<RelocationOutcome, String> {
    if plan.from != current_dir()? {
        return Err("The data folder changed since this move was planned.".to_string());
    }

    let stored = store::stored_data_dirs().await?;
    rescue_allowed(&stored, &plan.from)?;

    let _in_progress = InProgress::begin();

    let copied = copy_out(
        &plan.from,
        &plan.to,
        &rescue_skipped_names(&plan.from),
        &config_owned_names(&plan.to),
        &mut on_copied,
        async |found: &Found| finish_rescued(&plan.from, &plan.to, found).await,
    )
    .await?;

    let moved = store::StoredDataDirs {
        data_dir: Some(plan.to.clone()),
        previous_data_dir: Some(plan.from.clone()),
    };
    if let Err(err) = store::store_data_dirs(&moved).await {
        undo(&plan.to, &copied.written).await;
        return Err(format!(
            "Everything was copied but your settings could not be saved: {err}"
        ));
    }

    tracing::info!(
        bytes = copied.bytes,
        path = %plan.to.display(),
        "the game data was copied out; a restart picks up the new folder"
    );

    Ok(RelocationOutcome {
        to: plan.to.clone(),
        bytes: copied.bytes,
        skipped_links: copied.links,
    })
}

async fn finish_rescued(from: &Path, to: &Path, found: &Found) -> Result<(), String> {
    let database = to.join(paths::DATABASE_FILE);
    if polyio::try_exists(&database).await.unwrap_or(false)
        && let Err(err) = rewrite_java_paths(&database, from, to).await
    {
        tracing::warn!(%err, "left the Java paths in the copied database as they were");
    }

    for (dir, name) in materialized_manifests(found) {
        forget_links_left_behind(to, dir, name, &found.links).await;
    }

    Ok(())
}

async fn forget_links_left_behind(to: &Path, dir: &Path, manifest_name: &str, links: &[PathBuf]) {
    let landed = to.join(dir);
    let Some(mut loaded) = manifest::load(&landed, manifest_name).await else {
        return;
    };

    let listed = loaded.entries.len();
    loaded.entries.retain(|entry| {
        let mut path = dir.to_path_buf();
        path.extend(entry.path.split('/'));
        !links.contains(&path)
    });

    if loaded.entries.len() != listed {
        manifest::save(&landed, manifest_name, &loaded).await;
    }
}

fn materialized_manifests(found: &Found) -> Vec<(&Path, &'static str)> {
    found
        .files
        .iter()
        .filter_map(|(relative, _)| {
            let dir = relative.parent()?;
            let file = relative.file_name()?;
            let parts: Vec<&OsStr> = dir.iter().collect();

            let allowed: &[&'static str] = match parts.as_slice() {
                [top, _] if *top == "clusters" => {
                    &[manifest::MODS_MANIFEST_NAME, manifest::MANIFEST_NAME]
                }
                [top] if *top == ".minecraft" => {
                    &[manifest::MANIFEST_NAME, manifest::GLOBAL_MANIFEST_NAME]
                }
                [top, _] if *top == "shared" => {
                    &[manifest::MANIFEST_NAME, manifest::GLOBAL_MANIFEST_NAME]
                }
                _ => return None,
            };

            allowed
                .iter()
                .find(|name| file == **name)
                .map(|name| (dir, *name))
        })
        .collect()
}

fn rescue_skipped_names(from: &Path) -> Vec<OsString> {
    let mut names = config_owned_names(from);
    names.push(OsString::from(format!("{}-shm", paths::DATABASE_FILE)));
    names
}

pub async fn leftovers(state: &LauncherState) -> Option<Leftovers> {
    let previous = state.settings.read().previous_data_dir.clone();
    leftovers_at(previous).await
}

async fn leftovers_at(previous: Option<PathBuf>) -> Option<Leftovers> {
    let path = previous?;

    if current_dir().is_ok_and(|current| current == path) {
        return None;
    }

    if !polyio::try_exists(&path).await.unwrap_or(false) {
        return None;
    }

    Some(Leftovers {
        bytes: dir_size(&path).await,
        path,
    })
}

#[tracing::instrument(skip(state))]
pub async fn discard_leftovers(state: &LauncherState) -> Result<u64, String> {
    let Some(old) = state.settings.read().previous_data_dir.clone() else {
        return Ok(0);
    };

    let current = current_dir()?;
    if old == current {
        return Err("That is the folder you are using now.".to_string());
    }

    let freed = dir_size(&old).await;
    let keep = config_owned_names(&old);

    if keep.is_empty() {
        polyio::remove_dir_all(&old)
            .await
            .map_err(|err| format!("Couldn't remove {}: {err}", old.display()))?;
    } else {
        remove_children_except(&old, &keep).await?;
    }

    {
        let mut settings = state.settings.write();
        settings.previous_data_dir = None;
    }

    save_current_settings(&state.settings)
        .await
        .map_err(|err| format!("Couldn't save your settings: {err}"))?;

    Ok(freed)
}

#[must_use]
pub fn incomplete(dir: &Path) -> bool {
    dir.join(IN_PROGRESS_MARKER).exists()
}

pub async fn adopt_legacy_dir() -> Result<Option<PathBuf>, String> {
    let (Some(from), Ok(to)) = (paths::legacy_dir(), paths::standard_dir()) else {
        return Ok(None);
    };

    let Ok(raw) = polyio::read(from.join(paths::SETTINGS_FILE)).await else {
        return Ok(None);
    };

    let chosen_folder = serde_json::from_slice::<serde_json::Value>(&raw)
        .map_or(true, |settings| !settings["data_dir"].is_null());
    if chosen_folder {
        return Ok(None);
    }

    #[cfg(unix)]
    if std::os::unix::net::UnixStream::connect(from.join("ipc.sock")).is_ok() {
        return Ok(None);
    }

    let old = polyio::canonicalize(&from).unwrap_or_else(|_| from.clone());

    if let Some(parent) = to.parent() {
        polyio::create_dir_all(parent)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", parent.display()))?;
    }
    polyio::remove_dir(&to).await.ok();

    polyio::rename(&from, &to).await.map_err(|err| {
        format!(
            "Couldn't move {} to {}, staying on the old folder: {err}",
            from.display(),
            to.display()
        )
    })?;

    let database = to.join(paths::DATABASE_FILE);
    if database.is_file()
        && let Err(err) = rewrite_java_paths(&database, &from, &to).await
    {
        return match polyio::rename(&to, &from).await {
            Ok(()) => Err(format!("{err} Staying on {}.", from.display())),
            Err(back) => Err(format!(
                "{err} Moving {} back failed too: {back}",
                to.display()
            )),
        };
    }

    for dir in from.ancestors().skip(1).take(2) {
        if polyio::remove_dir(dir).await.is_err() {
            break;
        }
    }

    let new = polyio::canonicalize(&to).unwrap_or_else(|_| to.clone());
    repoint_links(&new, &old, &from).await.map_err(|err| {
        format!(
            "Moved to {} but a link could not be repointed: {err}",
            to.display()
        )
    })?;

    Ok(Some(from))
}

async fn repoint_links(root: &Path, old: &Path, raw_old: &Path) -> Result<(), polyio::IOError> {
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let mut entries = polyio::read_dir(&dir).await?;

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(kind) = entry.file_type().await else {
                continue;
            };

            if kind.is_dir() {
                stack.push(path);
                continue;
            }

            if !kind.is_symlink() {
                continue;
            }

            let Ok(target) = polyio::read_link(&path).await else {
                continue;
            };
            let Ok(rest) = target
                .strip_prefix(old)
                .or_else(|_| target.strip_prefix(raw_old))
            else {
                continue;
            };

            let target = root.join(rest);
            if target.is_dir() {
                polyio::remove_symlink_dir(&path).await?;
                polyio::symlink_dir(&target, &path).await?;
            } else {
                polyio::remove_file(&path).await?;
                polyio::symlink_file(&target, &path).await?;
            }
        }
    }

    Ok(())
}

fn current_dir() -> Result<PathBuf, String> {
    paths::data_dir()
        .map(Path::to_path_buf)
        .map_err(|err| format!("Couldn't work out where your game data lives: {err}"))
}

pub fn restart_pending(state: &LauncherState, current: &Path) -> Option<String> {
    let settled = state.settings.read().data_dir.clone()?;

    (settled != current).then(|| {
        format!(
            "A move to {} is already waiting. Restart OneClient to finish it.",
            settled.display()
        )
    })
}

fn busy_reason(state: &LauncherState) -> Option<String> {
    if state.games.any_syncing() {
        return Some("Wait for the sync from the shared folder to finish first.".to_string());
    }

    let active = state.games.active_ids().len();
    if active == 0 {
        return None;
    }

    Some(format!(
        "Close Minecraft first. {active} instance{} still open.",
        if active == 1 { " is" } else { "s are" }
    ))
}

fn skipped_names(from: &Path) -> Vec<OsString> {
    let mut names = database_names();
    names.extend(config_owned_names(from));
    names
}

fn database_names() -> Vec<OsString> {
    let Ok(db) = paths::database_file() else {
        return Vec::new();
    };
    let Some(name) = db.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };

    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| OsString::from(format!("{name}{suffix}")))
        .collect()
}

fn config_owned_names(dir: &Path) -> Vec<OsString> {
    if paths::config_dir().is_ok_and(|config| config == dir) {
        [
            paths::settings_file(),
            paths::damaged_settings_file(),
            paths::auth_file(),
            paths::logs_dir(),
            paths::themes_dir(),
        ]
        .into_iter()
        .flatten()
        .filter_map(|path| path.file_name().map(std::ffi::OsStr::to_os_string))
        .collect()
    } else {
        Vec::new()
    }
}

async fn drop_materialized_content(state: &LauncherState) {
    let mut dirs = Vec::new();
    let mut shared_dirs: Vec<_> = paths::shared_minecraft_dir().into_iter().collect();

    match state.clusters.list_shared_groups().await {
        Ok(groups) => shared_dirs.extend(
            groups
                .iter()
                .filter_map(|group| paths::shared_group_dir(Some(group)).ok()),
        ),
        Err(err) => tracing::warn!(%err, "could not list the custom shared folders"),
    }

    match state.clusters.list().await {
        Ok(clusters) => {
            for cluster in &clusters {
                if let Ok(dir) = cluster.dir() {
                    dirs.push((dir, manifest::MODS_MANIFEST_NAME));
                }

                if cluster.uses_dedicated_dir()
                    && let Ok(dir) = cluster.game_dir()
                {
                    {
                        let _manifest = manifest::lock().await;
                        crate::game::unlink_shared_packs(&dir).await;
                    }
                    dirs.push((dir, manifest::MANIFEST_NAME));
                }
            }
        }
        Err(err) => {
            tracing::warn!(%err, "could not list clusters; only clearing the shared folder")
        }
    }

    for shared in &shared_dirs {
        dirs.push((shared.clone(), manifest::MANIFEST_NAME));
        dirs.push((shared.clone(), manifest::GLOBAL_MANIFEST_NAME));
    }

    for (dir, manifest_name) in dirs {
        let Some(loaded) = manifest::load(&dir, manifest_name).await else {
            continue;
        };

        for entry in &loaded.entries {
            let mut path = dir.clone();
            path.extend(entry.path.split('/'));

            if let Err(err) = remove_entry(&path).await {
                tracing::warn!(path = %path.display(), %err, "could not clear linked package");
            }
        }

        manifest::clear(&dir, manifest_name).await;
    }

    for shared in &shared_dirs {
        crate::game::unlink_cluster_logs(shared).await;
    }
}

#[derive(Debug, Default)]
struct Found {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, u64)>,
    links: Vec<PathBuf>,
    total: u64,
}

async fn collect(root: &Path, skip_top: &[OsString]) -> Result<Found, String> {
    let mut found = Found::default();
    let mut stack = vec![(root.to_path_buf(), true)];

    while let Some((dir, is_top)) = stack.pop() {
        let mut entries = match polyio::read_dir(&dir).await {
            Ok(entries) => entries,
            Err(err) => {
                return Err(format!("Couldn't read {}: {err}", dir.display()));
            }
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let name = entry.file_name();

            if is_top && skip_top.contains(&name) {
                continue;
            }

            let Ok(file_type) = entry.file_type().await else {
                continue;
            };

            let Ok(relative) = path.strip_prefix(root).map(Path::to_path_buf) else {
                continue;
            };

            if file_type.is_symlink() {
                found.links.push(relative);
                continue;
            }

            if file_type.is_dir() {
                found.dirs.push(relative);
                stack.push((path, false));
            } else if file_type.is_file() {
                if let Ok(meta) = entry.metadata().await {
                    found.total += meta.len();
                    found.files.push((relative, meta.len()));
                }
            } else {
                tracing::debug!(
                    path = %relative.display(),
                    "leaving a socket or pipe behind"
                );
            }
        }
    }

    Ok(found)
}

#[derive(Debug, Default)]
struct Written {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

#[derive(Debug)]
struct Copied {
    bytes: u64,
    links: usize,
    written: Written,
}

async fn copy_out(
    from: &Path,
    to: &Path,
    skip: &[OsString],
    settled: &[OsString],
    on_copied: &mut impl FnMut(u64, u64),
    finish: impl AsyncFnOnce(&Found) -> Result<(), String>,
) -> Result<Copied, String> {
    if incomplete(to) {
        return Err(interrupted_message(to));
    }

    if !data_dir::looks_empty(to, settled).await {
        return Err(format!(
            "{} is not empty any more. Nothing was copied.",
            to.display()
        ));
    }

    let found = collect(from, skip).await?;
    let mut written = Written::default();

    if !polyio::try_exists(to).await.unwrap_or(false) {
        polyio::create_dir_all(to)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", to.display()))?;
        written.dirs.push(to.to_path_buf());
    }

    for name in database_names() {
        let path = to.join(name);
        if !polyio::try_exists(&path).await.unwrap_or(true) {
            written.files.push(path);
        }
    }

    let marker = to.join(IN_PROGRESS_MARKER);
    if let Err(err) = polyio::write(&marker, b"".as_slice()).await {
        undo(to, &written).await;
        return Err(format!("Couldn't write to {}: {err}", to.display()));
    }

    let result = match copy_tree(from, to, &found, &mut written, on_copied).await {
        Ok(copied) if copied != found.total => Err(format!(
            "Only {} of {} arrived at {}.",
            format_bytes(copied),
            format_bytes(found.total),
            to.display()
        )),
        Ok(copied) => finish(&found).await.map(|()| copied),
        Err(err) => Err(err),
    };

    let bytes = match result {
        Ok(bytes) => bytes,
        Err(err) => {
            undo(to, &written).await;
            return Err(err);
        }
    };

    if let Err(err) = polyio::remove_file(&marker).await {
        undo(to, &written).await;
        return Err(format!(
            "Couldn't finish the move at {}: {err}",
            to.display()
        ));
    }

    Ok(Copied {
        bytes,
        links: found.links.len(),
        written,
    })
}

async fn copy_tree(
    from: &Path,
    to: &Path,
    found: &Found,
    written: &mut Written,
    on_copied: &mut impl FnMut(u64, u64),
) -> Result<u64, String> {
    for relative in &found.dirs {
        let dir = to.join(relative);
        if polyio::try_exists(&dir).await.unwrap_or(true) {
            continue;
        }

        polyio::create_dir_all(&dir)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", dir.display()))?;
        written.dirs.push(dir);
    }

    for link in &found.links {
        tracing::warn!(path = %link.display(), "leaving a link behind; it points outside our tree");
    }

    let mut copied = 0u64;
    let mut reported = 0u64;

    for (relative, size) in &found.files {
        let src = from.join(relative);
        let dest = to.join(relative);

        if polyio::try_exists(&dest).await.unwrap_or(true) {
            return Err(format!(
                "{} is already in {}, so nothing was overwritten.",
                relative.display(),
                to.display()
            ));
        }

        written.files.push(dest.clone());

        let written = polyio::copy(&src, &dest)
            .await
            .map_err(|err| format!("Couldn't copy {}: {err}", relative.display()))?;

        if written != *size {
            return Err(format!(
                "{} arrived short. Nothing was removed from the old folder.",
                relative.display()
            ));
        }

        copied += written;

        if copied - reported >= REPORT_EVERY {
            reported = copied;
            on_copied(copied, found.total);
        }
    }

    on_copied(copied, found.total.max(copied));
    Ok(copied)
}

async fn finish_with_snapshot(state: &LauncherState, plan: &RelocationPlan) -> Result<(), String> {
    let database = snapshot_database(&state.services.db, &plan.to).await?;

    let rewritten = rewrite_java_paths(&database, &plan.from, &plan.to).await?;
    if rewritten > 0 {
        tracing::info!(
            rows = rewritten,
            "repointed Java runtimes at the new folder"
        );
    }

    Ok(())
}

async fn snapshot_database(pool: &DbPool, to: &Path) -> Result<PathBuf, String> {
    let Ok(name) = paths::database_file() else {
        return Err("Couldn't work out where the database lives.".to_string());
    };
    let Some(name) = name.file_name() else {
        return Err("Couldn't work out what the database is called.".to_string());
    };

    let target = to.join(name);

    sqlx::query("VACUUM INTO ?")
        .bind(target.to_string_lossy().as_ref())
        .execute(pool)
        .await
        .map_err(|err| format!("Couldn't copy the database to {}: {err}", target.display()))?;

    Ok(target)
}

async fn rewrite_java_paths(database: &Path, from: &Path, to: &Path) -> Result<u64, String> {
    let old = java_root(from);
    let new = java_root(to);

    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(database)
        .create_if_missing(false)
        .foreign_keys(false);

    let mut conn = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
        .await
        .map_err(|err| format!("Couldn't open the copied database: {err}"))?;

    let result = swap_java_prefix(&mut conn, &old, &new).await;

    if let Err(err) = sqlx::Connection::close(conn).await {
        tracing::warn!(%err, "failed to close the copied database cleanly");
    }

    result
}

fn java_root(dir: &Path) -> String {
    dir.join("metadata")
        .join("java")
        .to_string_lossy()
        .into_owned()
}

async fn swap_java_prefix(
    conn: &mut sqlx::SqliteConnection,
    old: &str,
    new: &str,
) -> Result<u64, String> {
    let len = i64::try_from(old.chars().count()).unwrap_or(i64::MAX);

    let mut tx = conn
        .begin()
        .await
        .map_err(|err| format!("Couldn't start a database transaction: {err}"))?;

    let profiles = sqlx::query(
        "UPDATE setting_profiles
            SET java_path = ? || substr(java_path, ?)
          WHERE java_path IS NOT NULL AND substr(java_path, 1, ?) = ?",
    )
    .bind(new)
    .bind(len + 1)
    .bind(len)
    .bind(old)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Couldn't update your Java settings: {err}"))?;

    let runtimes = sqlx::query(
        "UPDATE java_versions
            SET absolute_path = ? || substr(absolute_path, ?)
          WHERE substr(absolute_path, 1, ?) = ?",
    )
    .bind(new)
    .bind(len + 1)
    .bind(len)
    .bind(old)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Couldn't update your Java runtimes: {err}"))?;

    let orphans: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM setting_profiles p
          WHERE p.java_path IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM java_versions j WHERE j.absolute_path = p.java_path)",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| format!("Couldn't check your Java settings: {err}"))?;

    if orphans > 0 {
        tx.rollback().await.ok();
        return Err(format!(
            "{orphans} of your profiles would lose their Java runtime. Nothing was changed."
        ));
    }

    tx.commit()
        .await
        .map_err(|err| format!("Couldn't save the database changes: {err}"))?;

    Ok(profiles.rows_affected() + runtimes.rows_affected())
}

async fn commit(state: &LauncherState, from: &Path, to: &Path) -> Result<(), String> {
    {
        let mut settings = state.settings.write();
        settings.data_dir = Some(to.to_path_buf());
        settings.previous_data_dir = Some(from.to_path_buf());
    }

    save_current_settings(&state.settings)
        .await
        .map_err(|err| format!("Everything was copied but your settings could not be saved: {err}"))
}

async fn undo(to: &Path, written: &Written) {
    let mut cleared = true;
    for file in &written.files {
        if let Err(err) = polyio::remove_file(file).await
            && polyio::try_exists(file).await.unwrap_or(true)
        {
            tracing::error!(path = %file.display(), %err, "could not clear a copied file");
            cleared = false;
        }
    }

    if !cleared {
        tracing::error!(path = %to.display(), "left the move marker on a partly cleared folder");
        return;
    }

    polyio::remove_file(to.join(IN_PROGRESS_MARKER)).await.ok();

    for dir in written.dirs.iter().rev() {
        polyio::remove_dir(dir).await.ok();
    }

    tracing::info!(path = %to.display(), "cleared what the abandoned move copied");
}

fn interrupted_message(to: &Path) -> String {
    if config_owned_names(to).is_empty() {
        format!(
            "{} holds a move that was interrupted. Delete that folder and try again.",
            to.display()
        )
    } else {
        format!(
            "{} holds a move that was interrupted. Remove what it copied there, keeping \
             settings.json, auth.json, logs and themes, then delete {IN_PROGRESS_MARKER} and \
             try again.",
            to.display()
        )
    }
}

async fn remove_children_except(dir: &Path, keep: &[OsString]) -> Result<(), String> {
    let mut entries = polyio::read_dir(dir)
        .await
        .map_err(|err| format!("Couldn't read {}: {err}", dir.display()))?;

    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        if keep.contains(&name) {
            continue;
        }

        let path = entry.path();
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };

        let removed = if file_type.is_dir() {
            polyio::remove_dir_all(&path).await
        } else {
            polyio::remove_file(&path).await
        };

        if let Err(err) = removed {
            tracing::warn!(path = %path.display(), %err, "could not remove leftover");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_shared_folder_nobody_uses_forgets_its_links_too() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let group = state.clusters.create_shared_group("Emptied").await.unwrap();
        let dir = paths::shared_group_dir(Some(&group)).unwrap();
        let pack = dir.join("resourcepacks").join("pack.zip");
        polyio::create_dir_all(pack.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&pack, b"pack".as_slice()).await.unwrap();
        manifest::save(
            &dir,
            manifest::GLOBAL_MANIFEST_NAME,
            &manifest::MaterializedManifest::new(
                1,
                vec![manifest::ManifestEntry {
                    path: "resourcepacks/pack.zip".to_string(),
                    hash: "abc".to_string(),
                    stamp: None,
                }],
            ),
        )
        .await;

        drop_materialized_content(&state).await;

        assert!(!pack.exists());
        assert!(
            manifest::load(&dir, manifest::GLOBAL_MANIFEST_NAME)
                .await
                .is_none()
        );
    }

    #[test]
    fn the_write_ahead_sidecars_are_never_copied_by_hand() {
        let names = database_names();

        assert!(
            names.iter().any(|name| name == "user_data.db-wal"),
            "a copy that took the database but not its log would arrive stale"
        );
        assert!(names.iter().any(|name| name == "user_data.db-shm"));
    }

    #[test]
    fn a_folder_that_is_not_the_config_folder_gives_nothing_up() {
        let names = config_owned_names(Path::new("D:").join("OneClient").as_path());

        assert!(
            names.is_empty(),
            "settings only stay behind when the source folder is the one holding them"
        );
    }

    #[tokio::test]
    async fn the_walk_skips_what_it_is_told_to_and_counts_the_rest() {
        let root = polyio::testing::ScratchDir::new("relocate_collect");
        let dir = root.path();
        polyio::create_dir_all(dir.join("metadata")).await.unwrap();

        polyio::write(dir.join("user_data.db"), b"skipped".as_slice())
            .await
            .unwrap();
        polyio::write(dir.join("metadata").join("kept.bin"), b"1234".as_slice())
            .await
            .unwrap();

        let found = collect(dir, &[OsString::from("user_data.db")])
            .await
            .unwrap();

        assert_eq!(found.total, 4, "only the file we did not skip counts");
        assert_eq!(found.files.len(), 1);
        assert_eq!(
            found.dirs.len(),
            1,
            "the folder itself still has to be made"
        );

        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_socket_is_walked_past_rather_than_queued_for_copying() {
        let root = polyio::testing::ScratchDir::new("relocate_socket");
        let dir = root.path();

        let socket = std::os::unix::net::UnixListener::bind(dir.join("ipc.sock")).unwrap();
        polyio::write(dir.join("kept.bin"), vec![0u8; 100])
            .await
            .unwrap();

        let found = collect(dir, &[]).await.unwrap();

        assert_eq!(
            found.files.len(),
            1,
            "a socket cannot be copied, so it must never reach the copy list"
        );
        assert_eq!(found.total, 100, "nor count towards what has to fit");

        drop(socket);
        std::fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_that_cannot_be_cleared_keeps_its_marker() {
        use std::os::unix::fs::PermissionsExt;

        let root = polyio::testing::ScratchDir::new("relocate_stuck_undo");
        let to = root.join("OneClient");
        plant(
            &to,
            &[("mods/stuck.jar", "stuck"), (IN_PROGRESS_MARKER, "")],
        );
        let mods = to.join("mods");
        std::fs::set_permissions(&mods, std::fs::Permissions::from_mode(0o555)).unwrap();

        let written = Written {
            files: vec![mods.join("stuck.jar")],
            dirs: vec![to.clone(), mods.clone()],
        };
        undo(&to, &written).await;

        std::fs::set_permissions(&mods, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(mods.join("stuck.jar").exists());
        assert!(incomplete(&to));
    }

    #[tokio::test]
    async fn a_folder_kept_out_of_the_copy_is_kept_out_of_the_total_too() {
        let root = polyio::testing::ScratchDir::new("relocate_skip_dir");
        let dir = root.path();
        polyio::create_dir_all(dir.join("logs")).await.unwrap();

        polyio::write(dir.join("logs").join("latest.log"), vec![0u8; 900])
            .await
            .unwrap();
        polyio::write(dir.join("kept.bin"), vec![0u8; 100])
            .await
            .unwrap();

        let found = collect(dir, &[OsString::from("logs")]).await.unwrap();

        assert_eq!(found.total, 100, "the skipped folder is not counted");
        assert!(
            found.dirs.is_empty(),
            "nor is it recreated at the destination"
        );

        std::fs::remove_dir_all(dir).ok();
    }

    fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    files.insert(format!("{relative}/"), Vec::new());
                    stack.push(path);
                } else {
                    files.insert(relative, std::fs::read(&path).unwrap());
                }
            }
        }

        files
    }

    fn plant(root: &Path, files: &[(&str, &str)]) {
        for (relative, body) in files {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
    }

    const GAME_DATA: &[(&str, &str)] = &[
        ("clusters/Survival/options.txt", "fov:90"),
        ("clusters/Survival/saves/World/level.dat", "world"),
        ("clusters/Survival/config/forge-common.toml", "config"),
        ("clusters/Survival/screenshots/2026-12-01.png", "png"),
        ("user_data.db-wal", "wal"),
        ("user_data.db-shm", "shm"),
    ];

    const LAUNCHER_FILES: &[(&str, &str)] = &[
        ("settings.json", "{}"),
        ("auth.json", "accounts"),
        ("logs/launcher.log", "launcher log"),
    ];

    fn kept_in_config() -> Vec<OsString> {
        ["settings.json", "auth.json", "logs", "themes"]
            .into_iter()
            .map(OsString::from)
            .collect()
    }

    #[tokio::test]
    async fn moving_out_copies_the_game_data_next_to_the_launcher_files_and_changes_nothing_else() {
        let root = polyio::testing::ScratchDir::new("relocate_copy_out");
        let from = root.join("OneDrive").join("Documents").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(&to, LAUNCHER_FILES);
        let source = tree(&from);

        let copied = copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &kept_in_config(),
            &mut |_, _| {},
            async |_: &Found| Ok(()),
        )
        .await
        .unwrap();

        assert_eq!(tree(&from), source, "the OneDrive folder is left as it was");

        let landed: Vec<_> = tree(&to).into_iter().map(|(path, _)| path).collect();
        assert_eq!(
            landed,
            [
                "auth.json",
                "clusters/",
                "clusters/Survival/",
                "clusters/Survival/config/",
                "clusters/Survival/config/forge-common.toml",
                "clusters/Survival/options.txt",
                "clusters/Survival/saves/",
                "clusters/Survival/saves/World/",
                "clusters/Survival/saves/World/level.dat",
                "clusters/Survival/screenshots/",
                "clusters/Survival/screenshots/2026-12-01.png",
                "logs/",
                "logs/launcher.log",
                "settings.json",
                "user_data.db-wal",
            ]
        );
        assert_eq!(
            std::fs::read(to.join("clusters/Survival/options.txt")).unwrap(),
            b"fov:90"
        );
        assert_eq!(std::fs::read(to.join("auth.json")).unwrap(), b"accounts");
        assert_eq!(copied.bytes, 6 + 5 + 6 + 3 + 3);
    }

    #[tokio::test]
    async fn a_target_holding_game_data_already_is_refused_and_left_alone() {
        let root = polyio::testing::ScratchDir::new("relocate_copy_out_busy");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(&to, LAUNCHER_FILES);
        plant(&to, &[("clusters/Survival/options.txt", "fov:70")]);
        let source = tree(&from);
        let target = tree(&to);

        let result = copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &kept_in_config(),
            &mut |_, _| {},
            async |_: &Found| Ok(()),
        )
        .await;

        assert!(result.is_err());
        assert_eq!(tree(&from), source);
        assert_eq!(tree(&to), target, "nothing at the target was touched");
    }

    #[tokio::test]
    async fn a_file_already_at_the_target_is_never_overwritten_and_only_our_copies_are_cleared() {
        let root = polyio::testing::ScratchDir::new("relocate_copy_out_clash");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(&from, &[("logs/launcher.log", "from OneDrive")]);
        plant(&to, LAUNCHER_FILES);
        let source = tree(&from);
        let target = tree(&to);

        let result = copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &kept_in_config(),
            &mut |_, _| {},
            async |_: &Found| Ok(()),
        )
        .await;

        assert!(result.unwrap_err().contains("nothing was overwritten"));
        assert_eq!(tree(&from), source);
        assert_eq!(
            tree(&to),
            target,
            "the launcher log keeps its own contents and every copied file is gone again"
        );
    }

    #[tokio::test]
    async fn a_move_that_fails_after_copying_leaves_no_trace_in_a_folder_it_made() {
        let root = polyio::testing::ScratchDir::new("relocate_copy_out_fail");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("Elsewhere").join("OneClient");
        plant(&from, GAME_DATA);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        let source = tree(&from);

        let result = copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &[],
            &mut |_, _| {},
            async |_: &Found| Err("the database would not open".to_string()),
        )
        .await;

        assert!(result.is_err());
        assert_eq!(tree(&from), source);
        assert!(!to.exists(), "the folder the move made is gone");
    }

    #[tokio::test]
    async fn an_interrupted_move_into_the_launcher_folder_is_not_retried_over() {
        let root = polyio::testing::ScratchDir::new("relocate_copy_out_marker");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(&to, LAUNCHER_FILES);
        plant(&to, &[(IN_PROGRESS_MARKER, "")]);
        let target = tree(&to);

        let result = copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &kept_in_config(),
            &mut |_, _| {},
            async |_: &Found| Ok(()),
        )
        .await;

        assert!(result.is_err());
        assert_eq!(tree(&to), target);
    }

    async fn materialize(dir: &Path, manifest_name: &str, entries: &[&str]) {
        manifest::save(
            dir,
            manifest_name,
            &manifest::MaterializedManifest::new(
                1,
                entries
                    .iter()
                    .map(|entry| manifest::ManifestEntry {
                        path: (*entry).to_string(),
                        hash: "abc".to_string(),
                        stamp: None,
                    })
                    .collect(),
            ),
        )
        .await;
    }

    async fn listed(dir: &Path, manifest_name: &str) -> Vec<String> {
        manifest::load(dir, manifest_name)
            .await
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.path)
            .collect()
    }

    #[tokio::test]
    async fn a_rescue_keeps_copied_content_and_forgets_links_left_behind() {
        let root = polyio::testing::ScratchDir::new("relocate_rescue_manifests");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(
            &from,
            &[
                ("clusters/Survival/mods/copied.jar", "copied"),
                ("metadata/cache/linked.jar", "linked"),
                (".minecraft/shaderpacks/copied.zip", "copied"),
            ],
        );
        polyio::symlink_file(
            from.join("metadata/cache/linked.jar"),
            from.join("clusters/Survival/mods/linked.jar"),
        )
        .await
        .unwrap();
        let survival = from.join("clusters/Survival");
        materialize(
            &survival,
            manifest::MODS_MANIFEST_NAME,
            &["mods/copied.jar", "mods/linked.jar"],
        )
        .await;
        materialize(
            &from.join(".minecraft"),
            manifest::GLOBAL_MANIFEST_NAME,
            &["shaderpacks/copied.zip"],
        )
        .await;
        let source = tree(&from);

        copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &[],
            &mut |_, _| {},
            async |found: &Found| finish_rescued(&from, &to, found).await,
        )
        .await
        .unwrap();

        assert_eq!(tree(&from), source, "the OneDrive folder is left as it was");
        assert!(to.join("clusters/Survival/mods/copied.jar").is_file());
        assert!(to.join(".minecraft/shaderpacks/copied.zip").is_file());
        let kept: &[&str] = if cfg!(windows) {
            &["mods/copied.jar", "mods/linked.jar"]
        } else {
            &["mods/copied.jar"]
        };
        assert_eq!(
            listed(&to.join("clusters/Survival"), manifest::MODS_MANIFEST_NAME).await,
            kept
        );
        assert_eq!(
            listed(&to.join(".minecraft"), manifest::GLOBAL_MANIFEST_NAME).await,
            ["shaderpacks/copied.zip"]
        );
    }

    #[tokio::test]
    async fn a_rescue_still_moves_a_database_it_cannot_open() {
        let root = polyio::testing::ScratchDir::new("relocate_rescue_broken_db");
        let from = root.join("OneDrive").join("OneClient");
        let to = root.join("AppData").join("OneClient");
        plant(&from, GAME_DATA);
        plant(&from, &[(paths::DATABASE_FILE, "not a database")]);

        copy_out(
            &from,
            &to,
            &rescue_skipped_names(&from),
            &[],
            &mut |_, _| {},
            async |found: &Found| finish_rescued(&from, &to, found).await,
        )
        .await
        .unwrap();

        assert_eq!(
            std::fs::read(to.join(paths::DATABASE_FILE)).unwrap(),
            b"not a database"
        );
    }

    #[test]
    fn a_rescue_is_refused_while_another_move_waits_for_a_restart() {
        let from = Path::new("/OneDrive/OneClient");
        let waiting = store::StoredDataDirs {
            data_dir: Some(PathBuf::from("/Games/OneClient")),
            previous_data_dir: None,
        };
        assert!(rescue_allowed(&waiting, from).is_err());

        let here = store::StoredDataDirs {
            data_dir: Some(from.to_path_buf()),
            previous_data_dir: None,
        };
        assert!(rescue_allowed(&here, from).is_ok());
        assert!(rescue_allowed(&store::StoredDataDirs::default(), from).is_ok());
    }
}
