use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use oneclient_content::packages::store::{manifest, remove_entry};
use oneclient_db::DbPool;
use sqlx::Acquire;

use oneclient_common::paths;

use crate::LauncherState;
use crate::settings::LauncherSettings;
use crate::settings::data_dir;
use crate::settings::store::save_current_settings;
use crate::storage::{dir_size, format_bytes};

pub const IN_PROGRESS_MARKER: &str = ".oneclient_migrating";

pub const MOVED_MARKER: &str = ".oneclient_moved";

pub const CLAIMS_DIR: &str = ".oneclient_claims";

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
    pub switch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationOutcome {
    pub to: PathBuf,
    pub bytes: u64,
    pub skipped_links: usize,
    pub switched: bool,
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
    let to = checked.path;

    if same_folder(&to, &from) {
        return Err("Your game data is already there.".to_string());
    }

    if inside(&to, &from) || inside(&from, &to) {
        return Err(format!(
            "Pick a folder outside {} (one cannot hold the other).",
            from.display()
        ));
    }

    if incomplete(&to) {
        return Err(format!(
            "{} holds a move that was interrupted. Delete that folder and try again.",
            to.display()
        ));
    }

    if data_dir::holds_game_data(&to) {
        if let Some(reason) = left_behind(state, &to).await {
            return Err(reason);
        }

        return Ok(RelocationPlan {
            from,
            to,
            bytes: 0,
            available: None,
            warning: checked.warning,
            switch: true,
        });
    }

    if let Some(old) = leftovers(state).await {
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

    let bytes = collect(&from, &skipped_names(&from)).await?.total;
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
        switch: false,
    })
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (
        same_file::Handle::from_path(a),
        same_file::Handle::from_path(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn inside(child: &Path, parent: &Path) -> bool {
    child
        .ancestors()
        .any(|ancestor| same_folder(ancestor, parent))
}

async fn left_behind(state: &LauncherState, dir: &Path) -> Option<String> {
    if let Some(reason) = moved_away(dir).await {
        return Some(reason);
    }

    let previous = state.settings.read().previous_data_dir.clone()?;
    if same_folder(&previous, dir) {
        return Some(format!(
            "{} is the old copy from your last move. Your game data lives in the current folder.",
            dir.display()
        ));
    }

    (inside(dir, &previous) || inside(&previous, dir)).then(|| {
        format!(
            "Clear the old copy in {} first, or pick a folder outside it (one cannot hold the other).",
            previous.display()
        )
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

    if plan.switch {
        return switch(state, plan).await;
    }

    let _in_progress = InProgress::begin();

    drop_materialized_content(state).await;

    let skip = skipped_names(&plan.from);
    let found = collect(&plan.from, &skip).await?;

    polyio::create_dir_all(&plan.to)
        .await
        .map_err(|err| format!("Couldn't create {}: {err}", plan.to.display()))?;

    let marker = plan.to.join(IN_PROGRESS_MARKER);
    polyio::write(&marker, b"".as_slice())
        .await
        .map_err(|err| format!("Couldn't write to {}: {err}", plan.to.display()))?;

    let copied = match write_everything(state, plan, &found, &mut on_copied).await {
        Ok(copied) => copied,
        Err(err) => {
            abandon(&plan.to).await;
            return Err(err);
        }
    };

    polyio::remove_file(&marker)
        .await
        .map_err(|err| format!("Couldn't finish the move at {}: {err}", plan.to.display()))?;

    if let Err(err) = commit(state, &plan.from, &plan.to).await {
        discard_unclaimed(&plan.to).await;
        return Err(err);
    }

    tracing::info!(
        bytes = copied,
        path = %plan.to.display(),
        "the game data moved; a restart picks up the new folder"
    );

    Ok(RelocationOutcome {
        to: plan.to.clone(),
        bytes: copied,
        skipped_links: found.links.len(),
        switched: false,
    })
}

async fn switch(state: &LauncherState, plan: &RelocationPlan) -> Result<RelocationOutcome, String> {
    if !data_dir::holds_game_data(&plan.to) || incomplete(&plan.to) {
        return Err(format!(
            "{} no longer holds OneClient game data.",
            plan.to.display()
        ));
    }

    if let Some(reason) = left_behind(state, &plan.to).await {
        return Err(reason);
    }

    let id = install_id().await?;
    let already_claimed = holds_claim(&plan.to, &id).await;
    claim(&plan.to, &id).await?;

    let was_seen = state.settings.read().data_dir_seen;
    let (settled, was_adopted) = settle_switch(&mut state.settings.write(), &plan.to);

    if let Err(err) = save_current_settings(&state.settings).await {
        {
            let mut settings = state.settings.write();
            settings.data_dir = settled;
            settings.data_dir_adopted = was_adopted;
            settings.data_dir_seen = was_seen;
        }
        if !already_claimed {
            release(&plan.to, &id).await;
        }
        return Err(format!("Your settings could not be saved: {err}"));
    }

    leave(&plan.from, &plan.to, &id, false).await;

    tracing::info!(
        path = %plan.to.display(),
        "switched to an existing data folder; a restart picks it up"
    );

    Ok(RelocationOutcome {
        to: plan.to.clone(),
        bytes: 0,
        skipped_links: 0,
        switched: true,
    })
}

pub async fn leftovers(state: &LauncherState) -> Option<Leftovers> {
    let path = state.settings.read().previous_data_dir.clone()?;

    if current_dir().is_ok_and(|current| same_folder(&current, &path)) {
        return None;
    }

    if !polyio::try_exists(&path).await.unwrap_or(false) {
        return None;
    }

    let id = existing_install_id().await.ok()?.unwrap_or_default();
    if claimed_by_others(&path, &id).await {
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
    if same_folder(&old, &current) {
        return Err("That is the folder you are using now.".to_string());
    }

    let id = existing_install_id().await?.unwrap_or_default();
    if claimed_by_others(&old, &id).await {
        return Err(format!(
            "Another OneClient install still uses {}, so it was left alone.",
            old.display()
        ));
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

            let interix = !kind.is_symlink();
            if interix && !polyio::is_interix_link(&path).await {
                continue;
            }

            let Ok(target) = polyio::read_link(&path).await else {
                continue;
            };
            let relative = target.is_relative();
            let target = match dir.strip_prefix(root) {
                Ok(inner) if relative => polyio::resolve_lexically(&old.join(inner), &target),
                _ => target,
            };
            let target = match target
                .strip_prefix(old)
                .or_else(|_| target.strip_prefix(raw_old))
            {
                Ok(_) if relative && !interix => continue,
                Ok(rest) => root.join(rest),
                Err(_) if relative => target,
                Err(_) => continue,
            };

            if target.is_dir() {
                polyio::remove_symlink_dir(&path).await?;
                polyio::symlink_dir_relative(&target, &path).await?;
            } else {
                polyio::remove_file(&path).await?;
                polyio::symlink_file_relative(&target, &path).await?;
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

    if crate::busy::any_cluster_writing()
        || !crate::busy::modpack_job_idle()
        || crate::busy::import_running()
    {
        return Some("Wait for the running install or import to finish first.".to_string());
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
    names.push(OsString::from(CLAIMS_DIR));
    names.push(OsString::from(MOVED_MARKER));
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
            paths::install_id_file(),
            paths::logs_dir(),
            paths::ipc_socket(),
            paths::ipc_lock(),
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

async fn copy_tree(
    from: &Path,
    to: &Path,
    found: &Found,
    on_copied: &mut impl FnMut(u64, u64),
) -> Result<u64, String> {
    for relative in &found.dirs {
        let dir = to.join(relative);
        polyio::create_dir_all(&dir)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", dir.display()))?;
    }

    for link in &found.links {
        tracing::warn!(path = %link.display(), "leaving a link behind; it points outside our tree");
    }

    let mut copied = 0u64;
    let mut reported = 0u64;

    for (relative, size) in &found.files {
        let src = from.join(relative);
        let dest = to.join(relative);

        if let Some(parent) = dest.parent() {
            polyio::create_dir_all(parent).await.ok();
        }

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

async fn write_everything(
    state: &LauncherState,
    plan: &RelocationPlan,
    found: &Found,
    on_copied: &mut impl FnMut(u64, u64),
) -> Result<u64, String> {
    let copied = copy_tree(&plan.from, &plan.to, found, on_copied).await?;

    if copied != found.total {
        return Err(format!(
            "Only {} of {} arrived at {}.",
            format_bytes(copied),
            format_bytes(found.total),
            plan.to.display()
        ));
    }

    let database = snapshot_database(&state.services.db, &plan.to).await?;

    let rewritten = rewrite_java_paths(&database, &plan.from, &plan.to).await?;
    if rewritten > 0 {
        tracing::info!(
            rows = rewritten,
            "repointed Java runtimes at the new folder"
        );
    }

    Ok(copied)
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
    let fresh_leftover = settle_move(&mut state.settings.write(), from, to);

    save_current_settings(&state.settings)
        .await
        .map_err(|err| {
            format!("Everything was copied but your settings could not be saved: {err}")
        })?;

    match install_id().await {
        Ok(id) => leave(from, to, &id, fresh_leftover).await,
        Err(err) => tracing::warn!(%err, "could not mark the old folder as moved"),
    }

    Ok(())
}

fn settle_switch(settings: &mut LauncherSettings, to: &Path) -> (Option<PathBuf>, bool) {
    settings.data_dir_seen = true;
    (
        settings.data_dir.replace(to.to_path_buf()),
        std::mem::replace(&mut settings.data_dir_adopted, true),
    )
}

fn settle_move(settings: &mut LauncherSettings, from: &Path, to: &Path) -> bool {
    settings.data_dir = Some(to.to_path_buf());
    settings.data_dir_seen = true;
    let adopted = std::mem::take(&mut settings.data_dir_adopted);
    if !adopted {
        settings.previous_data_dir = Some(from.to_path_buf());
    }
    !adopted
}

async fn existing_install_id() -> Result<Option<String>, String> {
    let file = paths::install_id_file()
        .map_err(|err| format!("Couldn't work out where OneClient keeps its settings: {err}"))?;

    match polyio::try_exists(&file).await {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(err) => return Err(format!("Couldn't read {}: {err}", file.display())),
    }

    let id = polyio::read_to_string(&file)
        .await
        .map_err(|err| format!("Couldn't read {}: {err}", file.display()))?;

    Ok(Some(id.trim().to_string()).filter(|id| !id.is_empty()))
}

pub(crate) async fn install_id() -> Result<String, String> {
    static ID: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();

    ID.get_or_try_init(read_or_create_install_id).await.cloned()
}

async fn read_or_create_install_id() -> Result<String, String> {
    if let Some(id) = existing_install_id().await? {
        return Ok(id);
    }

    let file = paths::install_id_file()
        .map_err(|err| format!("Couldn't work out where OneClient keeps its settings: {err}"))?;

    if polyio::try_exists(&file).await.unwrap_or(true) {
        return Err(format!(
            "{} is empty. Delete it and restart OneClient.",
            file.display()
        ));
    }

    if let Some(parent) = file.parent() {
        polyio::create_dir_all(parent)
            .await
            .map_err(|err| format!("Couldn't create {}: {err}", parent.display()))?;
    }

    let id = uuid::Uuid::new_v4().to_string();
    polyio::write(&file, id.as_bytes())
        .await
        .map_err(|err| format!("Couldn't write {}: {err}", file.display()))?;

    Ok(id)
}

pub(crate) async fn claim(dir: &Path, id: &str) -> Result<(), String> {
    let claims = dir.join(CLAIMS_DIR);
    polyio::create_dir_all(&claims)
        .await
        .map_err(|err| format!("Couldn't write to {}: {err}", dir.display()))?;
    polyio::write(claims.join(id), b"".as_slice())
        .await
        .map_err(|err| format!("Couldn't write to {}: {err}", dir.display()))
}

async fn holds_claim(dir: &Path, id: &str) -> bool {
    polyio::try_exists(dir.join(CLAIMS_DIR).join(id))
        .await
        .unwrap_or(false)
}

async fn release(dir: &Path, id: &str) {
    let claims = dir.join(CLAIMS_DIR);
    polyio::remove_file(claims.join(id)).await.ok();
    polyio::remove_dir(&claims).await.ok();
}

async fn claimed_by_others(dir: &Path, id: &str) -> bool {
    let claims = dir.join(CLAIMS_DIR);

    match polyio::try_exists(&claims).await {
        Ok(false) => return false,
        Ok(true) => {}
        Err(_) => return true,
    }

    let Ok(mut entries) = polyio::read_dir(&claims).await else {
        return true;
    };

    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => {
                let name = entry.file_name();
                if name != id && !data_dir::is_os_clutter(&name) {
                    return true;
                }
            }
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

pub(crate) async fn moved_away(dir: &Path) -> Option<String> {
    let target = polyio::read_to_string(dir.join(MOVED_MARKER)).await.ok()?;

    Some(format!(
        "{} is the old copy left behind when OneClient moved its data to {} (as that install sees it). Pick that folder instead.",
        dir.display(),
        target.trim()
    ))
}

async fn leave(from: &Path, to: &Path, id: &str, moved: bool) {
    release(from, id).await;

    if moved
        && !claimed_by_others(from, id).await
        && let Err(err) =
            polyio::write(from.join(MOVED_MARKER), to.to_string_lossy().as_bytes()).await
    {
        tracing::warn!(path = %from.display(), %err, "could not mark the old folder as moved");
    }

    if let Err(err) = claim(to, id).await {
        tracing::warn!(path = %to.display(), %err, "could not claim the new folder");
    }
}

/// Whether another install also uses the current data folder, so content
/// links there have to open on another OS too
pub(crate) async fn current_dir_shared(adopted: bool, id: &str) -> bool {
    if adopted {
        return true;
    }
    match current_dir() {
        Ok(dir) => claimed_by_others(&dir, id).await,
        Err(_) => false,
    }
}

pub async fn claim_current_dir() -> Option<String> {
    claim_on_launch(&current_dir().ok()?).await
}

async fn claim_on_launch(dir: &Path) -> Option<String> {
    if !data_dir::holds_game_data(dir) {
        return None;
    }

    match install_id().await {
        Ok(id) if !holds_claim(dir, &id).await => {
            if let Err(err) = claim(dir, &id).await {
                tracing::warn!(%err, "could not claim the data folder");
            }
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(%err, "could not claim the data folder"),
    }

    let target = polyio::read_to_string(dir.join(MOVED_MARKER)).await.ok()?;
    Some(format!(
        "Another OneClient install sharing {} moved its game data to {} (as that install sees it). \
         Pick the new folder in Launcher Settings to keep playing with the same data.",
        dir.display(),
        target.trim()
    ))
}

async fn abandon(to: &Path) {
    if !incomplete(to) {
        tracing::error!(
            path = %to.display(),
            "leaving the destination alone; it is not carrying our marker"
        );
        return;
    }

    discard_unclaimed(to).await;
}

async fn discard_unclaimed(to: &Path) {
    match polyio::remove_dir_all(to).await {
        Ok(()) => tracing::info!(path = %to.display(), "cleared the abandoned folder"),
        Err(err) => tracing::error!(
            path = %to.display(),
            %err,
            "could not clear the abandoned folder; delete it before trying again"
        ),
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

    #[tokio::test]
    async fn a_folder_already_holding_game_data_is_switched_to_rather_than_filled() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch");

        let shared = root.join("Shared Games");
        polyio::create_dir_all(shared.join("clusters"))
            .await
            .unwrap();
        polyio::write(shared.join(paths::DATABASE_FILE), b"db".as_slice())
            .await
            .unwrap();

        let planned = plan(&state, &shared).await.unwrap();
        assert!(
            planned.switch,
            "another install's data folder is used as it stands"
        );
        assert_eq!(planned.to, shared);
        assert_eq!(planned.bytes, 0, "nothing is copied into it");

        let unrelated = root.join(crate::settings::data_dir::FOLDER_NAME);
        polyio::create_dir_all(&unrelated).await.unwrap();
        polyio::write(unrelated.join("holiday.jpg"), b"mine".as_slice())
            .await
            .unwrap();

        assert!(
            plan(&state, &unrelated).await.is_err(),
            "a folder with someone else's files in it is still refused"
        );
    }

    async fn names_in(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        let mut entries = polyio::read_dir(dir).await.unwrap();
        while let Ok(Some(entry)) = entries.next_entry().await {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        names
    }

    async fn game_data(dir: &Path) {
        polyio::create_dir_all(dir.join("clusters")).await.unwrap();
        polyio::write(dir.join(paths::DATABASE_FILE), b"db".as_slice())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_old_copy_of_a_move_is_not_switched_to() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_moved_away");
        let old = root.join("Old");
        game_data(&old).await;
        polyio::write(old.join(MOVED_MARKER), b"E:\\OneClient".as_slice())
            .await
            .unwrap();

        let refused = plan(&state, &old).await.unwrap_err();
        assert!(refused.contains("E:\\OneClient"), "{refused}");

        let ours = root.join("Ours");
        game_data(&ours).await;
        state.settings.write().previous_data_dir = Some(ours.clone());
        assert!(
            plan(&state, &ours).await.is_err(),
            "the leftover from this install's own move is stale too"
        );
    }

    #[tokio::test]
    async fn an_uncleared_leftover_does_not_block_a_switch() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch_leftover");
        let leftover = root.join("Leftover");
        polyio::create_dir_all(&leftover).await.unwrap();
        state.settings.write().previous_data_dir = Some(leftover);

        let shared = root.join("Shared");
        game_data(&shared).await;

        assert!(plan(&state, &shared).await.unwrap().switch);
    }

    #[tokio::test]
    async fn a_switch_never_nests_with_the_uncleared_leftover() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch_nested_leftover");
        let leftover = root.join("Leftover");
        let inner = leftover.join("Inner");
        game_data(&leftover).await;
        game_data(&inner).await;

        state.settings.write().previous_data_dir = Some(leftover.clone());
        let refused = plan(&state, &inner).await.unwrap_err();
        assert!(refused.contains("Clear the old copy"), "{refused}");

        state.settings.write().previous_data_dir = Some(inner);
        let refused = plan(&state, &leftover).await.unwrap_err();
        assert!(refused.contains("Clear the old copy"), "{refused}");
    }

    #[tokio::test]
    async fn a_switch_moves_only_this_install_s_claim() {
        let root = polyio::testing::ScratchDir::new("relocate_claim_switch");
        let from = root.join("From");
        let to = root.join("To");
        game_data(&from).await;
        game_data(&to).await;
        claim(&from, "linux-install").await.unwrap();
        claim(&to, "windows-install").await.unwrap();

        leave(&from, &to, "linux-install", false).await;

        assert_eq!(
            names_in(&from).await,
            ["clusters", paths::DATABASE_FILE],
            "a folder switched away from is not an old copy"
        );
        assert_eq!(
            names_in(&to).await,
            [CLAIMS_DIR, "clusters", paths::DATABASE_FILE]
        );
        assert_eq!(
            names_in(&to.join(CLAIMS_DIR)).await,
            ["linux-install", "windows-install"]
        );
        assert_eq!(
            polyio::read(to.join(paths::DATABASE_FILE)).await.unwrap(),
            b"db"
        );
    }

    #[tokio::test]
    async fn a_move_marks_the_old_folder_only_once_nobody_else_uses_it() {
        let root = polyio::testing::ScratchDir::new("relocate_claim_move");
        let shared = root.join("Shared");
        let alone = root.join("Alone");
        let to = root.join("To");
        game_data(&shared).await;
        game_data(&alone).await;
        game_data(&to).await;
        claim(&shared, "this-install").await.unwrap();
        claim(&shared, "other-install").await.unwrap();
        claim(&alone, "this-install").await.unwrap();

        leave(&shared, &to, "this-install", true).await;

        assert_eq!(
            names_in(&shared).await,
            [CLAIMS_DIR, "clusters", paths::DATABASE_FILE],
            "the other install still plays from here"
        );
        assert_eq!(names_in(&shared.join(CLAIMS_DIR)).await, ["other-install"]);

        leave(&alone, &to, "this-install", true).await;

        assert_eq!(
            names_in(&alone).await,
            [MOVED_MARKER, "clusters", paths::DATABASE_FILE]
        );
        assert_eq!(
            polyio::read_to_string(alone.join(MOVED_MARKER))
                .await
                .unwrap(),
            to.to_string_lossy()
        );
        assert_eq!(names_in(&to.join(CLAIMS_DIR)).await, ["this-install"]);
        assert_eq!(
            polyio::read(alone.join(paths::DATABASE_FILE))
                .await
                .unwrap(),
            b"db",
            "the old copy is only marked, never emptied"
        );

        let skipped = skipped_names(&alone);
        assert!(skipped.contains(&OsString::from(CLAIMS_DIR)));
        assert!(skipped.contains(&OsString::from(MOVED_MARKER)));
    }

    #[tokio::test]
    async fn os_clutter_in_the_claims_is_nobody_s_claim() {
        let root = polyio::testing::ScratchDir::new("relocate_claim_clutter");
        let dir = root.join("Data");
        game_data(&dir).await;
        claim(&dir, "this-install").await.unwrap();
        for junk in [".DS_Store", "desktop.ini", "Thumbs.db"] {
            polyio::write(dir.join(CLAIMS_DIR).join(junk), b"junk".as_slice())
                .await
                .unwrap();
        }

        assert!(!claimed_by_others(&dir, "this-install").await);
        assert!(claimed_by_others(&dir, "").await);
    }

    #[tokio::test]
    async fn a_launch_claims_its_data_folder_even_when_it_was_moved_away() {
        let _state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_claim_launch");
        let id = install_id().await.unwrap();

        let data = root.join("Data");
        game_data(&data).await;
        assert!(claim_on_launch(&data).await.is_none());
        assert_eq!(
            names_in(&data.join(CLAIMS_DIR)).await,
            std::slice::from_ref(&id)
        );
        assert!(
            claim_on_launch(&data).await.is_none(),
            "claiming twice is a no-op"
        );
        assert_eq!(
            names_in(&data.join(CLAIMS_DIR)).await,
            std::slice::from_ref(&id)
        );

        let moved = root.join("Moved");
        game_data(&moved).await;
        polyio::write(moved.join(MOVED_MARKER), b"/mnt/games/OneClient".as_slice())
            .await
            .unwrap();
        let warning = claim_on_launch(&moved).await.unwrap();
        assert!(warning.contains("/mnt/games/OneClient"), "{warning}");
        assert_eq!(
            names_in(&moved).await,
            [CLAIMS_DIR, MOVED_MARKER, "clusters", paths::DATABASE_FILE]
        );
        assert_eq!(names_in(&moved.join(CLAIMS_DIR)).await, [id]);
        assert!(
            claim_on_launch(&moved).await.is_some(),
            "the warning repeats every launch"
        );

        let fresh = root.join("Fresh");
        polyio::create_dir_all(&fresh).await.unwrap();
        assert!(claim_on_launch(&fresh).await.is_none());
        assert_eq!(names_in(&fresh).await, Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_folder_switched_into_is_never_left_behind_as_a_leftover() {
        let root = polyio::testing::ScratchDir::new("relocate_adopted");
        let ours = root.join("Ours");
        let shared = root.join("Shared");
        let next = root.join("Next");
        let later = root.join("Later");
        for dir in [&ours, &shared, &next, &later] {
            game_data(dir).await;
        }
        claim(&ours, "linux-install").await.unwrap();

        let mut settings = LauncherSettings {
            data_dir: Some(ours.clone()),
            ..LauncherSettings::default()
        };
        let (settled, was_adopted) = settle_switch(&mut settings, &shared);
        assert_eq!(settled.as_deref(), Some(ours.as_path()));
        assert!(!was_adopted);
        assert!(settings.data_dir_adopted);
        assert!(settings.expects_game_data());
        assert_eq!(settings.previous_data_dir, None);
        leave(&ours, &shared, "linux-install", false).await;

        let mark = settle_move(&mut settings, &shared, &next);
        assert!(!mark);
        assert_eq!(settings.data_dir.as_deref(), Some(next.as_path()));
        assert_eq!(settings.previous_data_dir, None);
        assert!(!settings.data_dir_adopted);
        assert!(
            settings.expects_game_data(),
            "an unmounted folder moved into must not start empty"
        );
        leave(&shared, &next, "linux-install", mark).await;
        assert_eq!(
            names_in(&shared).await,
            ["clusters", paths::DATABASE_FILE],
            "the other install may still play from here unclaimed, so it is not marked moved"
        );
        assert_eq!(names_in(&next.join(CLAIMS_DIR)).await, ["linux-install"]);

        let mark = settle_move(&mut settings, &next, &later);
        assert!(
            mark,
            "a folder this install filled itself is still a leftover"
        );
        assert_eq!(settings.previous_data_dir.as_deref(), Some(next.as_path()));
        leave(&next, &later, "linux-install", mark).await;
        assert_eq!(
            names_in(&next).await,
            [MOVED_MARKER, "clusters", paths::DATABASE_FILE]
        );
    }

    #[tokio::test]
    async fn a_leftover_another_install_uses_is_never_cleared() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_claimed_leftover");
        let shared = root.join("Shared");
        game_data(&shared).await;
        claim(&shared, "windows-install").await.unwrap();
        state.settings.write().previous_data_dir = Some(shared.clone());

        assert!(leftovers(&state).await.is_none());
        assert!(discard_leftovers(&state).await.is_err());
        assert_eq!(
            names_in(&shared).await,
            [CLAIMS_DIR, "clusters", paths::DATABASE_FILE]
        );
        assert_eq!(
            state.settings.read().previous_data_dir.as_deref(),
            Some(shared.as_path())
        );
    }

    #[test]
    fn a_destination_not_made_yet_is_still_seen_inside_the_current_folder() {
        let root = polyio::testing::ScratchDir::new("relocate_nested");
        let current = root.join("Data");
        std::fs::create_dir_all(&current).unwrap();

        assert!(same_folder(
            &current,
            &current.join(".").join("..").join("Data")
        ));
        assert!(inside(
            &current.join("clusters").join("OneClient"),
            &current
        ));
        assert!(!inside(&root.join("Elsewhere"), &current));
        assert!(!inside(&current, &current.join("clusters")));

        #[cfg(unix)]
        {
            let link = root.join("Link");
            std::os::unix::fs::symlink(&current, &link).unwrap();
            assert!(
                inside(&link.join("clusters").join("OneClient"), &current),
                "a link to the current folder leads inside it"
            );
            assert!(same_folder(&link, &current));
        }

        let other_case = root.join("DATA");
        assert_eq!(
            same_folder(&other_case, &current),
            other_case.exists(),
            "another spelling is the same folder exactly when the file system ignores case"
        );
        assert_eq!(
            inside(&other_case.join("OneClient"), &current),
            other_case.exists()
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

    #[cfg(unix)]
    #[tokio::test]
    async fn moved_links_are_repointed_with_relative_targets() {
        let scratch = polyio::testing::ScratchDir::new("relocate_repoint");
        let base = polyio::canonicalize(scratch.path()).unwrap();
        let old = base.join("old");
        let new = base.join("new");
        let outside = base.join("outside.jar");
        std::fs::write(&outside, b"outside").unwrap();

        for dir in [&old, &new] {
            std::fs::create_dir_all(dir.join("metadata")).unwrap();
            std::fs::create_dir_all(dir.join("clusters").join("c").join("mods")).unwrap();
            std::fs::write(dir.join("metadata").join("a.jar"), b"a").unwrap();
            std::fs::write(dir.join("metadata").join("b.jar"), b"b").unwrap();
        }
        let mods = new.join("clusters").join("c").join("mods");
        std::os::unix::fs::symlink(old.join("metadata").join("a.jar"), mods.join("a.jar")).unwrap();
        std::os::unix::fs::symlink("../../../metadata/b.jar", mods.join("b.jar")).unwrap();
        std::os::unix::fs::symlink("../../../../outside.jar", mods.join("o.jar")).unwrap();
        let mut ntfs3g = b"IntxLNK\x01".to_vec();
        for unit in "../../../metadata/a.jar".encode_utf16() {
            ntfs3g.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(mods.join("i.jar"), ntfs3g).unwrap();
        std::fs::remove_dir_all(&old).unwrap();
        let inode = |name: &str| {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(mods.join(name)).unwrap().ino()
        };
        let untouched = inode("b.jar");

        repoint_links(&new, &old, &old).await.unwrap();
        assert_eq!(
            inode("b.jar"),
            untouched,
            "a relative link inside the folder already lands right"
        );

        for (name, body) in [
            ("a.jar", b"a".as_slice()),
            ("b.jar", b"b"),
            ("o.jar", b"outside"),
            ("i.jar", b"a"),
        ] {
            let link = mods.join(name);
            assert!(std::fs::read_link(&link).unwrap().is_relative(), "{name}");
            assert_eq!(std::fs::read(&link).unwrap(), body, "{name}");
        }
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
}
