use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use oneclient_content::packages::store::{manifest, remove_entry};
use oneclient_db::DbPool;
use sqlx::Acquire;

use oneclient_common::paths;

use crate::LauncherState;
use crate::settings::data_dir;
use crate::settings::store::save_current_settings;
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

    if to == from {
        return Err("Your game data is already there.".to_string());
    }

    let switch = data_dir::holds_game_data(&to);

    if switch {
        if is_same_folder(&to, &from) {
            return Err(format!("{} is the folder you are using now.", to.display()));
        }
    } else if to.starts_with(&from) || from.starts_with(&to) {
        return Err(format!(
            "Pick a folder outside {} (one cannot hold the other).",
            from.display()
        ));
    }

    if let Some(old) = leftovers(state).await
        && !(switch && is_same_folder(&old.path, &to))
    {
        return Err(format!(
            "Clear the {} still sitting in {} first. OneClient keeps track of one old folder at a time.",
            format_bytes(old.bytes),
            old.path.display()
        ));
    }

    if switch {
        return Ok(RelocationPlan {
            from,
            to,
            bytes: 0,
            available: None,
            warning: checked.warning,
            switch: true,
        });
    }

    if !data_dir::looks_empty(&to, settled).await {
        return Err(format!(
            "{} is not empty. Pick an empty folder.",
            to.display()
        ));
    }

    let found = collect(&from, &skipped_names(&from)).await?;
    refuse_nested(&from, &found)?;
    let bytes = found.total;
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

fn real(path: &Path) -> PathBuf {
    polyio::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_same_folder(a: &Path, b: &Path) -> bool {
    same_folder(&real(a), &real(b))
}

#[cfg(unix)]
fn same_folder(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => a == b,
    }
}

#[cfg(not(unix))]
fn same_folder(a: &Path, b: &Path) -> bool {
    a == b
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

    ensure_still_empty(&plan.to).await?;
    let found = source_tree(state, &plan.from).await?;
    ensure_still_empty(&plan.to).await?;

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

async fn ensure_still_empty(to: &Path) -> Result<(), String> {
    let settled = config_owned_names(to);
    if data_dir::holds_game_data(to) || !data_dir::looks_empty(to, &settled).await {
        return Err(format!(
            "{} changed since this move was planned and is not empty.",
            to.display()
        ));
    }

    Ok(())
}

async fn source_tree(state: &LauncherState, from: &Path) -> Result<Found, String> {
    let adopted = state.settings.read().data_dir_adopted || data_dir::is_shared(from);
    if !adopted {
        drop_materialized_content(state).await;
    }

    let mut found = collect(from, &skipped_names(from)).await?;
    refuse_nested(from, &found)?;
    if adopted {
        found.leave_out(&materialized_paths(state, from).await);
    }

    Ok(found)
}

async fn switch(state: &LauncherState, plan: &RelocationPlan) -> Result<RelocationOutcome, String> {
    if !data_dir::holds_game_data(&plan.to) || incomplete(&plan.to) {
        return Err(format!(
            "{} no longer holds OneClient game data.",
            plan.to.display()
        ));
    }

    data_dir::mark_shared(&plan.to).await?;

    let (settled, previous, adopted) = {
        let mut settings = state.settings.write();
        let previous = settings.previous_data_dir.take();
        let adopted = std::mem::replace(&mut settings.data_dir_adopted, true);
        (
            settings.data_dir.replace(plan.to.clone()),
            previous,
            adopted,
        )
    };

    if let Err(err) = save_current_settings(&state.settings).await {
        let mut settings = state.settings.write();
        settings.data_dir = settled;
        settings.previous_data_dir = previous;
        settings.data_dir_adopted = adopted;
        return Err(format!("Couldn't save your settings: {err}"));
    }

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

    if current_dir().is_ok_and(|current| is_same_folder(&current, &path))
        || data_dir::is_shared(&path)
    {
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
    if is_same_folder(&old, &current) {
        return Err("That is the folder you are using now.".to_string());
    }

    if data_dir::is_shared(&old) {
        return Err(format!(
            "Another OneClient install uses {}, so it was left alone.",
            old.display()
        ));
    }

    let mut keep = config_owned_names(&old);
    for name in [paths::SETTINGS_FILE, paths::AUTH_FILE].map(OsString::from) {
        if old.join(&name).exists() && !keep.contains(&name) {
            keep.push(name);
        }
    }
    let found = collect(&old, &keep).await?;
    refuse_nested(&old, &found)?;
    let freed = dir_size(&old).await;

    if data_dir::is_shared(&old) {
        return Err(format!(
            "Another OneClient install uses {}, so it was left alone.",
            old.display()
        ));
    }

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
    if chosen_folder || data_dir::is_shared(&from) {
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
    names.push(OsString::from(data_dir::SHARED_MARKER));
    names.extend(config_owned_names(from));
    for name in [paths::SETTINGS_FILE, paths::AUTH_FILE].map(OsString::from) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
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

async fn manifest_dirs(state: &LauncherState) -> (Vec<(PathBuf, &'static str)>, Vec<PathBuf>) {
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
                    dirs.push((dir.clone(), manifest::SHARED_PACKS_MANIFEST_NAME));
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

    (dirs, shared_dirs)
}

async fn drop_materialized_content(state: &LauncherState) {
    let (dirs, shared_dirs) = manifest_dirs(state).await;

    for (dir, manifest_name) in dirs {
        if manifest_name == manifest::SHARED_PACKS_MANIFEST_NAME {
            let _manifest = manifest::lock().await;
            crate::game::unlink_shared_packs(&dir).await;
            continue;
        }

        let Some(loaded) = manifest::load(&dir, manifest_name).await else {
            continue;
        };

        for entry in &loaded.entries {
            let mut path = dir.clone();
            path.extend(entry.path.split('/'));

            if edited(&path, entry).await {
                tracing::info!(path = %path.display(), "keeping an edited file the launcher placed");
                continue;
            }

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

/// A real folder, or a regular file whose bytes no longer match what the
/// launcher placed. Links and missing files are not edits: removing them loses nothing.
async fn edited(path: &Path, entry: &manifest::ManifestEntry) -> bool {
    let Ok(meta) = polyio::symlink_metadata(path).await else {
        return false;
    };
    if meta.is_dir() {
        return true;
    }
    if !meta.is_file() {
        return false;
    }
    if entry.stamp.is_some() && manifest::FileStamp::of(&meta) == entry.stamp {
        return false;
    }

    !polyio::sha1_file(path)
        .await
        .is_ok_and(|disk| polyio::normalize_hash(&disk) == polyio::normalize_hash(&entry.hash))
}

async fn materialized_paths(state: &LauncherState, root: &Path) -> Vec<PathBuf> {
    let (dirs, _) = manifest_dirs(state).await;
    let mut out = Vec::new();

    for (dir, manifest_name) in dirs {
        let Ok(base) = dir.strip_prefix(root) else {
            continue;
        };

        if let Some(loaded) = manifest::load(&dir, manifest_name).await {
            for entry in &loaded.entries {
                let mut absolute = dir.clone();
                absolute.extend(entry.path.split('/'));
                if edited(&absolute, entry).await {
                    continue;
                }

                let mut path = base.to_path_buf();
                path.extend(entry.path.split('/'));
                out.push(path);
            }
        }
        out.push(base.join(manifest_name));
    }

    out
}

#[derive(Debug, Default)]
struct Found {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, u64)>,
    links: Vec<PathBuf>,
    nested: Vec<PathBuf>,
    total: u64,
}

impl Found {
    fn leave_out(&mut self, paths: &[PathBuf]) {
        let kept = |path: &PathBuf| !paths.iter().any(|left| starts_with_folded(path, left));

        self.dirs.retain(kept);
        self.links.retain(kept);
        self.files.retain(|(path, _)| kept(path));
        self.total = self.files.iter().map(|(_, size)| size).sum();
    }
}

/// Windows and macOS drives open `Mods` and `mods` as the same file
fn starts_with_folded(path: &Path, prefix: &Path) -> bool {
    if !cfg!(any(windows, target_os = "macos")) {
        return path.starts_with(prefix);
    }

    let mut path = path.components();
    prefix.components().all(|left| {
        path.next().is_some_and(|right| {
            left.as_os_str().to_string_lossy().to_lowercase()
                == right.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

fn refuse_nested(root: &Path, found: &Found) -> Result<(), String> {
    match found.nested.first() {
        Some(nested) => Err(format!(
            "{} holds another OneClient data folder ({}). Move that folder out of it first.",
            root.display(),
            root.join(nested).display()
        )),
        None => Ok(()),
    }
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
                if data_dir::holds_game_data(&path) {
                    found.nested.push(relative);
                    continue;
                }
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
    let (data_dir, previous, adopted) = {
        let mut settings = state.settings.write();
        let before = (
            settings.data_dir.clone(),
            settings.previous_data_dir.clone(),
            settings.data_dir_adopted,
        );
        settings.data_dir = Some(to.to_path_buf());
        let adopted = std::mem::take(&mut settings.data_dir_adopted) || data_dir::is_shared(from);
        settings.previous_data_dir = (!adopted).then(|| from.to_path_buf());
        before
    };

    save_current_settings(&state.settings).await.map_err(|err| {
        let mut settings = state.settings.write();
        settings.data_dir = data_dir;
        settings.previous_data_dir = previous;
        settings.data_dir_adopted = adopted;
        format!("Everything was copied but your settings could not be saved: {err}")
    })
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
    let keep = config_owned_names(to);
    let cleared = if keep.is_empty() {
        polyio::remove_dir_all(to)
            .await
            .map_err(|err| err.to_string())
    } else {
        remove_children_except(to, &keep).await
    };

    match cleared {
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
        // a re-cased `AUTH.JSON` is the same file on a case-insensitive drive; keeping it is the safe side elsewhere
        if keep.iter().any(|kept| {
            kept.to_str()
                .zip(name.to_str())
                .map_or(kept == &name, |(a, b)| a.eq_ignore_ascii_case(b))
        }) {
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

    static PLACED_FILES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn a_shared_folder_nobody_uses_forgets_its_links_too() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let group = state.clusters.create_shared_group("Emptied").await.unwrap();
        let dir = paths::shared_group_dir(Some(&group)).unwrap();
        let pack = dir.join("resourcepacks").join("pack.zip");
        polyio::create_dir_all(pack.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&pack, b"pack".as_slice()).await.unwrap();
        let hash = polyio::sha1_file(&pack).await.unwrap();
        manifest::save(
            &dir,
            manifest::GLOBAL_MANIFEST_NAME,
            &manifest::MaterializedManifest::new(
                1,
                vec![manifest::ManifestEntry {
                    path: "resourcepacks/pack.zip".to_string(),
                    hash,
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
        data_dir::write_test_database(&shared).await;

        let planned = plan(&state, &shared).await.unwrap();
        assert!(
            planned.switch,
            "another install's data folder is used as it stands"
        );
        assert_eq!(planned.to, shared);
        assert_eq!(planned.bytes, 0, "nothing is copied over its database");

        let stale = root.join("Old Games");
        state.settings.write().previous_data_dir = Some(stale.clone());
        let outcome = relocate(&state, &planned, |_, _| {}).await.unwrap();
        assert!(outcome.switched);
        assert_eq!(outcome.bytes, 0);
        {
            let settings = state.settings.read();
            assert_eq!(settings.data_dir.as_deref(), Some(shared.as_path()));
            assert_eq!(
                settings.previous_data_dir, None,
                "nothing is offered for deletion after a switch"
            );
        }
        let mut entries: Vec<_> = std::fs::read_dir(&shared)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            [data_dir::SHARED_MARKER, "clusters", paths::DATABASE_FILE]
        );
        assert!(!stale.exists());

        let unrelated = root.join(data_dir::FOLDER_NAME);
        polyio::create_dir_all(&unrelated).await.unwrap();
        polyio::write(unrelated.join("holiday.jpg"), b"mine".as_slice())
            .await
            .unwrap();

        assert!(
            plan(&state, &unrelated).await.is_err(),
            "a folder with someone else's files in it is still refused"
        );
    }

    fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                let bytes = if meta.is_file() {
                    std::fs::read(&path).unwrap()
                } else {
                    stack.push(path.clone());
                    Vec::new()
                };
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                out.push((relative, bytes, meta.modified().unwrap()));
            }
        }
        out.sort();
        out
    }

    #[tokio::test]
    async fn switching_folders_writes_nothing_but_this_installs_settings() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch_untouched");

        let shared = root.join("Shared Games");
        for (file, bytes) in [
            ("clusters/1.21.11 Fabric/mods/sodium.jar", b"jar".as_slice()),
            ("clusters/1.21.11 Fabric/saves/w/level.dat", b"world"),
            ("clusters/1.21.11 Fabric/.oneclient-mods.json", b"{}"),
            ("metadata/packages/mod/modrinth/sodium/1/sodium.jar", b"jar"),
            ("metadata/java/jdk/bin/java", b"java"),
            (paths::SETTINGS_FILE, b"{\"theirs\":true}"),
            (paths::AUTH_FILE, b"{\"accounts\":[]}"),
        ] {
            let path = shared.join(file);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, bytes).await.unwrap();
        }
        oneclient_db::connect(shared.join(paths::DATABASE_FILE))
            .await
            .unwrap()
            .close()
            .await;
        let before = snapshot(&shared);

        let planned = plan(&state, &shared).await.unwrap();
        assert_eq!(snapshot(&shared), before, "planning changed the folder");
        assert!(planned.switch);

        let settings_file = paths::settings_file().unwrap();
        polyio::remove_file(&settings_file).await.ok();
        relocate(&state, &planned, |_, _| {}).await.unwrap();

        assert!(
            data_dir::is_shared(&shared),
            "the folder is marked as shared"
        );
        let mut after = snapshot(&shared);
        after.retain(|(path, ..)| path != Path::new(data_dir::SHARED_MARKER));
        assert_eq!(after, before, "switching changed the folder");
        assert!(
            !settings_file.starts_with(&shared),
            "this install's settings live outside the shared folder"
        );
        assert!(settings_file.is_file(), "the switch is saved");
    }

    #[tokio::test]
    async fn the_folder_left_behind_can_be_switched_back_to() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch_back");

        let old = root.join("Old Games");
        polyio::create_dir_all(&old).await.unwrap();
        data_dir::write_test_database(&old).await;
        state.settings.write().previous_data_dir = Some(old.clone());

        let other = root.join("Other Games");
        polyio::create_dir_all(&other).await.unwrap();
        data_dir::write_test_database(&other).await;
        let refused = plan(&state, &other).await.unwrap_err();
        assert!(refused.starts_with("Clear the"), "{refused}");

        let planned = plan(&state, &old).await.unwrap();
        assert!(planned.switch);
        relocate(&state, &planned, |_, _| {}).await.unwrap();
        assert_eq!(
            state.settings.read().previous_data_dir.as_deref(),
            None,
            "the folder just left may hold newer progress, so it is never offered for deletion"
        );
        assert!(old.join(paths::DATABASE_FILE).is_file());
        assert!(
            data_dir::is_shared(&old),
            "a folder switched to is marked so no install ever offers to clear it"
        );
    }

    #[tokio::test]
    async fn going_back_from_an_adopted_folder_offers_nothing_for_deletion() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_switch_back_adopted");

        let old = root.join("Old Games");
        polyio::create_dir_all(&old).await.unwrap();
        data_dir::write_test_database(&old).await;
        {
            let mut settings = state.settings.write();
            settings.previous_data_dir = Some(old.clone());
            settings.data_dir_adopted = true;
        }

        let planned = plan(&state, &old).await.unwrap();
        relocate(&state, &planned, |_, _| {}).await.unwrap();
        assert_eq!(state.settings.read().previous_data_dir, None);
    }

    #[tokio::test]
    async fn the_same_folder_under_another_spelling_is_caught() {
        let root = polyio::testing::ScratchDir::new("relocate_same_folder");
        let data = root.join("Games");
        let inner = data.join("clusters");
        polyio::create_dir_all(&inner).await.unwrap();

        assert!(is_same_folder(&data, &data));
        assert!(is_same_folder(&data, &inner.join("..")));
        assert!(!is_same_folder(&data, &inner));
        assert!(!is_same_folder(&root.join("Other"), &data));

        let recased = root.join("GAMES");
        if recased.exists() {
            assert!(
                is_same_folder(&recased, &data),
                "a case-insensitive drive opens the same folder under either case"
            );
        }

        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&data, &link).unwrap();
            assert!(is_same_folder(&link, &data));
            assert!(!is_same_folder(&link, &inner));
        }
    }

    #[tokio::test]
    async fn a_game_data_folder_nested_with_the_current_one_is_switched_to() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_nested_switch");

        let outer = root.join("OneClient");
        let inner = outer.join("Client").join("OneClient");
        polyio::create_dir_all(&inner).await.unwrap();
        data_dir::write_test_database(&outer).await;
        data_dir::write_test_database(&inner).await;

        for (from, to) in [(&inner, &outer), (&outer, &inner)] {
            let checked = data_dir::check(to).await.unwrap();
            let planned = weigh(&state, from.clone(), checked, &[]).await.unwrap();
            assert!(planned.switch, "{} from {}", to.display(), from.display());
            assert_eq!(&planned.to, to);
            assert_eq!(planned.bytes, 0);
        }

        let checked = data_dir::check(&outer).await.unwrap();
        assert!(
            weigh(&state, outer.join("."), checked, &[]).await.is_err(),
            "the folder in use is still refused"
        );

        let empty = inner.join("New");
        polyio::create_dir_all(&empty).await.unwrap();
        let checked = data_dir::check(&empty).await.unwrap();
        assert!(
            weigh(&state, inner.clone(), checked, &[]).await.is_err(),
            "a copy into a folder inside the current one is still refused"
        );
    }

    #[tokio::test]
    async fn a_data_folder_nested_inside_is_never_copied_or_cleared() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_nested_keep");

        let outer = root.join("OneClient");
        let inner = outer.join("Client").join("OneClient");
        for (dir, file) in [
            (&outer, "clusters/a/mods/a.jar"),
            (&inner, "clusters/b/saves/w/level.dat"),
        ] {
            let path = dir.join(file);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, b"data".as_slice()).await.unwrap();
            data_dir::write_test_database(dir).await;
        }

        let found = collect(&outer, &[]).await.unwrap();
        let mut files: Vec<_> = found.files.iter().map(|(path, _)| path.clone()).collect();
        files.sort();
        assert_eq!(
            files,
            [
                PathBuf::from("clusters/a/mods/a.jar"),
                PathBuf::from(paths::DATABASE_FILE)
            ]
        );
        assert_eq!(found.nested, [PathBuf::from("Client/OneClient")]);
        assert!(
            found
                .dirs
                .iter()
                .all(|dir| !dir.starts_with("Client/OneClient")),
            "nothing inside the other install is recreated at the destination"
        );

        let to = root.join("Moved");
        let checked = data_dir::check(&to).await.unwrap();
        let refused = weigh(&state, outer.clone(), checked, &[])
            .await
            .unwrap_err();
        assert!(
            refused.contains("another OneClient data folder"),
            "{refused}"
        );

        state.settings.write().previous_data_dir = Some(outer.clone());
        let refused = discard_leftovers(&state).await.unwrap_err();
        assert!(
            refused.contains("another OneClient data folder"),
            "{refused}"
        );
        assert_eq!(
            state.settings.read().previous_data_dir.as_deref(),
            Some(outer.as_path())
        );
        for kept in [
            outer.join("clusters/a/mods/a.jar"),
            outer.join(paths::DATABASE_FILE),
            inner.join("clusters/b/saves/w/level.dat"),
            inner.join(paths::DATABASE_FILE),
        ] {
            assert!(kept.is_file(), "{} was removed", kept.display());
        }

        polyio::remove_file(inner.join(paths::DATABASE_FILE))
            .await
            .unwrap();
        assert!(collect(&outer, &[]).await.unwrap().nested.is_empty());
    }

    #[tokio::test]
    async fn clearing_an_old_folder_keeps_another_installs_settings_and_sign_in() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_discard_keeps_config");

        let old = root.join("Shared Games");
        polyio::create_dir_all(old.join("clusters/a"))
            .await
            .unwrap();
        for name in [paths::DATABASE_FILE, paths::SETTINGS_FILE, paths::AUTH_FILE] {
            polyio::write(old.join(name), b"x".as_slice())
                .await
                .unwrap();
        }
        state.settings.write().previous_data_dir = Some(old.clone());

        discard_leftovers(&state).await.unwrap();

        let mut entries: Vec<_> = std::fs::read_dir(&old)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        assert_eq!(entries, [paths::AUTH_FILE, paths::SETTINGS_FILE]);
        assert_eq!(state.settings.read().previous_data_dir, None);
    }

    #[tokio::test]
    async fn a_destination_that_filled_up_after_planning_is_left_untouched() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_destination_filled");

        let to = root.join("New Games");
        polyio::create_dir_all(&to).await.unwrap();
        let planned = plan(&state, &to).await.unwrap();

        polyio::write(to.join("notes.txt"), b"mine".as_slice())
            .await
            .unwrap();
        let refused = relocate(&state, &planned, |_, _| {}).await.unwrap_err();

        assert!(refused.contains("not empty"), "{refused}");
        assert_eq!(std::fs::read(to.join("notes.txt")).unwrap(), b"mine");
        assert!(!incomplete(&to));
    }

    #[tokio::test]
    async fn clearing_an_old_folder_keeps_a_recased_sign_in_file() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_discard_recased");

        let old = root.join("Shared Games");
        polyio::create_dir_all(old.join("clusters/a"))
            .await
            .unwrap();
        polyio::write(old.join(paths::DATABASE_FILE), b"x".as_slice())
            .await
            .unwrap();
        polyio::write(old.join(paths::AUTH_FILE.to_uppercase()), b"x".as_slice())
            .await
            .unwrap();
        polyio::write(old.join(paths::AUTH_FILE), b"x".as_slice())
            .await
            .unwrap();
        state.settings.write().previous_data_dir = Some(old.clone());

        discard_leftovers(&state).await.unwrap();

        assert!(std::fs::read_dir(&old).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .eq_ignore_ascii_case(paths::AUTH_FILE)
        }));
        assert!(!old.join("clusters").exists());
    }

    #[tokio::test]
    async fn an_abandoned_move_clears_only_what_the_launcher_put_there() {
        let root = polyio::testing::ScratchDir::new("relocate_abandon_paths");
        let to = root.join("New Games");
        polyio::create_dir_all(to.join("clusters/a")).await.unwrap();
        polyio::write(to.join("clusters/a/mod.jar"), b"x".as_slice())
            .await
            .unwrap();
        polyio::write(to.join(IN_PROGRESS_MARKER), b"".as_slice())
            .await
            .unwrap();
        let outside = root.join("Other");
        polyio::create_dir_all(&outside).await.unwrap();
        polyio::write(outside.join("keep.txt"), b"mine".as_slice())
            .await
            .unwrap();

        abandon(&to).await;

        assert!(!to.exists());
        assert!(outside.join("keep.txt").exists());

        polyio::create_dir_all(to.join("clusters")).await.unwrap();
        abandon(&to).await;
        assert!(
            to.join("clusters").exists(),
            "a folder without our marker is left alone"
        );
    }

    #[tokio::test]
    async fn clearing_keeps_the_config_files_when_the_folder_is_the_config_folder() {
        let config = paths::config_dir().unwrap();
        let keep = config_owned_names(config);
        assert!(keep.contains(&OsString::from(paths::SETTINGS_FILE)));
        assert!(keep.contains(&OsString::from(paths::AUTH_FILE)));

        let root = polyio::testing::ScratchDir::new("relocate_remove_except");
        let dir = root.join("Games");
        polyio::create_dir_all(dir.join("clusters/a"))
            .await
            .unwrap();
        for name in [paths::SETTINGS_FILE, paths::AUTH_FILE, "extra.txt"] {
            polyio::write(dir.join(name), b"x".as_slice())
                .await
                .unwrap();
        }

        remove_children_except(&dir, &[OsString::from("SETTINGS.JSON")])
            .await
            .unwrap();

        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, [paths::SETTINGS_FILE]);
    }

    #[test]
    fn another_installs_settings_and_sign_in_are_never_copied() {
        let skipped = skipped_names(Path::new("Adopted"));

        for name in [paths::SETTINGS_FILE, paths::AUTH_FILE] {
            assert!(skipped.contains(&OsString::from(name)), "{name} was copied");
        }
    }

    #[tokio::test]
    async fn moving_off_an_adopted_folder_never_offers_to_delete_it() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_adopted_leftovers");

        let shared = root.join("Shared Games");
        for file in [
            "clusters/1.21.11 Fabric/mods/sodium.jar",
            "clusters/1.21.11 Fabric/saves/w/level.dat",
            paths::SETTINGS_FILE,
            paths::AUTH_FILE,
        ] {
            let path = shared.join(file);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, b"theirs".as_slice()).await.unwrap();
        }
        data_dir::write_test_database(&shared).await;

        let planned = plan(&state, &shared).await.unwrap();
        relocate(&state, &planned, |_, _| {}).await.unwrap();
        assert!(state.settings.read().data_dir_adopted);
        let before = snapshot(&shared);

        let home = root.join("Home");
        commit(&state, &shared, &home).await.unwrap();
        {
            let settings = state.settings.read();
            assert_eq!(settings.data_dir.as_deref(), Some(home.as_path()));
            assert_eq!(
                settings.previous_data_dir, None,
                "the other install still uses the folder it was moved from"
            );
            assert!(
                !settings.data_dir_adopted,
                "the new folder is this install's own"
            );
        }
        assert_eq!(discard_leftovers(&state).await.unwrap(), 0);
        assert_eq!(snapshot(&shared), before, "the adopted folder was touched");

        let next = root.join("Next");
        commit(&state, &home, &next).await.unwrap();
        assert_eq!(
            state.settings.read().previous_data_dir.as_deref(),
            Some(home.as_path()),
            "a folder this install filled itself is still offered for clearing"
        );
    }

    #[tokio::test]
    async fn a_folder_another_install_switched_to_is_never_cleared_by_the_one_that_made_it() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let root = polyio::testing::ScratchDir::new("relocate_made_here");

        let made = root.join("Made Here");
        let world = made.join("clusters/live/saves/w/level.dat");
        polyio::create_dir_all(world.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&world, b"theirs".as_slice()).await.unwrap();
        data_dir::write_test_database(&made).await;

        state.settings.write().previous_data_dir = Some(made.clone());
        assert!(leftovers(&state).await.is_some());

        data_dir::mark_shared(&made).await.unwrap();

        assert!(leftovers(&state).await.is_none());
        assert!(discard_leftovers(&state).await.is_err());
        assert!(world.is_file(), "the other install's data was deleted");
        assert!(skipped_names(&made).contains(&OsString::from(data_dir::SHARED_MARKER)));

        commit(&state, &made, &root.join("Next")).await.unwrap();
        assert_eq!(
            state.settings.read().previous_data_dir,
            None,
            "moving off a shared folder offers nothing for deletion"
        );
    }

    async fn place_packs(shared: &Path) -> Vec<manifest::ManifestEntry> {
        let mut entries = Vec::new();
        for (file, bytes) in [
            ("resourcepacks/placed.zip", b"placed".as_slice()),
            ("resourcepacks/edited.zip", b"original"),
            ("resourcepacks/own.zip", b"own"),
        ] {
            let path = shared.join(file);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, bytes).await.unwrap();
            if file != "resourcepacks/own.zip" {
                entries.push(manifest::ManifestEntry {
                    path: file.to_string(),
                    hash: polyio::sha1_file(&path).await.unwrap(),
                    stamp: None,
                });
            }
        }
        polyio::write(
            shared.join("resourcepacks/edited.zip"),
            b"edited by hand".as_slice(),
        )
        .await
        .unwrap();
        manifest::save(
            shared,
            manifest::GLOBAL_MANIFEST_NAME,
            &manifest::MaterializedManifest::new(1, entries.clone()),
        )
        .await;
        entries
    }

    fn found_files(found: &Found, base: &Path) -> Vec<String> {
        let mut files: Vec<_> = found
            .files
            .iter()
            .filter_map(|(file, _)| file.strip_prefix(base).ok())
            .filter(|file| file.starts_with("resourcepacks"))
            .map(|file| file.to_string_lossy().replace('\\', "/"))
            .collect();
        files.sort();
        files
    }

    #[tokio::test]
    async fn moving_off_an_adopted_folder_copies_only_files_it_never_placed_or_that_were_edited() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let from = paths::data_dir().unwrap().to_path_buf();
        let shared = paths::shared_minecraft_dir().unwrap();
        place_packs(&shared).await;
        state.settings.write().data_dir_adopted = true;
        let before = snapshot(&shared);

        let found = source_tree(&state, &from).await.unwrap();

        assert_eq!(snapshot(&shared), before, "the adopted folder was touched");
        let base = shared.strip_prefix(&from).unwrap();
        assert_eq!(
            found_files(&found, base),
            ["resourcepacks/edited.zip", "resourcepacks/own.zip"]
        );
    }

    #[tokio::test]
    async fn a_full_move_off_an_adopted_folder_changes_nothing_in_it() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let from = paths::data_dir().unwrap().to_path_buf();
        let shared = paths::shared_minecraft_dir().unwrap();
        place_packs(&shared).await;

        let theirs = from.join("clusters").join("adopt-e2e");
        for file in ["saves/w/level.dat", "mods/other-os.jar"] {
            let path = theirs.join(file);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, b"theirs".as_slice()).await.unwrap();
        }
        state.settings.write().data_dir_adopted = true;
        let owned = [shared.clone(), theirs.clone()];
        let before: Vec<_> = owned.iter().map(|dir| snapshot(dir)).collect();

        let home = polyio::testing::ScratchDir::new("relocate_adopted_full_move").join("Home");
        let planned = plan(&state, &home).await.unwrap();
        assert!(!planned.switch);
        relocate(&state, &planned, |_, _| {}).await.unwrap();

        let after: Vec<_> = owned.iter().map(|dir| snapshot(dir)).collect();
        assert_eq!(after, before, "the adopted folder was touched");
        assert_eq!(discard_leftovers(&state).await.unwrap(), 0);
        let after: Vec<_> = owned.iter().map(|dir| snapshot(dir)).collect();
        assert_eq!(
            after, before,
            "clearing offered to delete the adopted folder"
        );

        let copied = |root: &Path| -> Vec<String> {
            snapshot(root)
                .into_iter()
                .filter(|(_, bytes, _)| !bytes.is_empty())
                .map(|(path, _, _)| path.to_string_lossy().replace('\\', "/"))
                .collect()
        };
        let packs = home.join(shared.strip_prefix(&from).unwrap());
        assert_eq!(
            copied(&packs.join("resourcepacks")),
            ["edited.zip", "own.zip"]
        );
        assert_eq!(
            copied(&home.join("clusters").join("adopt-e2e")),
            ["mods/other-os.jar", "saves/w/level.dat"]
        );
    }

    #[tokio::test]
    async fn moving_drops_placed_files_but_keeps_edited_ones() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let from = paths::data_dir().unwrap().to_path_buf();
        let shared = paths::shared_minecraft_dir().unwrap();
        place_packs(&shared).await;

        let found = source_tree(&state, &from).await.unwrap();

        let base = shared.strip_prefix(&from).unwrap();
        let mut left: Vec<_> = ["placed", "edited", "own"]
            .into_iter()
            .map(|name| format!("resourcepacks/{name}.zip"))
            .filter(|file| shared.join(file).exists())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["resourcepacks/edited.zip", "resourcepacks/own.zip"],
            "only the untouched placed file is removed"
        );
        assert_eq!(found_files(&found, base), left);
        assert_eq!(
            std::fs::read(shared.join("resourcepacks/edited.zip")).unwrap(),
            b"edited by hand"
        );
        assert!(!shared.join(manifest::GLOBAL_MANIFEST_NAME).exists());
    }

    #[tokio::test]
    async fn a_folder_unpacked_over_a_placed_pack_is_moved() {
        let _placed = PLACED_FILES.lock().await;
        let state = crate::dev::ephemeral_state().await.unwrap();
        let from = paths::data_dir().unwrap().to_path_buf();
        let shared = paths::shared_minecraft_dir().unwrap();
        place_packs(&shared).await;

        let unpacked = shared.join("resourcepacks/placed.zip");
        polyio::remove_file(&unpacked).await.unwrap();
        polyio::create_dir_all(&unpacked).await.unwrap();
        polyio::write(unpacked.join("pack.mcmeta"), b"unpacked".as_slice())
            .await
            .unwrap();

        let found = source_tree(&state, &from).await;
        let kept = std::fs::read(unpacked.join("pack.mcmeta")).ok();
        std::fs::remove_dir_all(&unpacked).ok();

        let base = shared.strip_prefix(&from).unwrap();
        assert_eq!(
            found_files(&found.unwrap(), base),
            [
                "resourcepacks/edited.zip",
                "resourcepacks/own.zip",
                "resourcepacks/placed.zip/pack.mcmeta"
            ]
        );
        assert_eq!(kept.as_deref(), Some(b"unpacked".as_slice()));
    }

    #[test]
    fn left_out_paths_match_regardless_of_case_where_the_drive_does() {
        let left = [PathBuf::from("Minecraft/Resourcepacks/a.zip")];
        let mut found = Found {
            files: vec![
                (PathBuf::from("Minecraft/resourcepacks/a.zip"), 1),
                (PathBuf::from("Minecraft/resourcepacks/b.zip"), 1),
            ],
            ..Found::default()
        };
        found.leave_out(&left);

        let kept: Vec<_> = found.files.iter().map(|(path, _)| path.clone()).collect();
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(kept, [PathBuf::from("Minecraft/resourcepacks/b.zip")]);
        } else {
            assert_eq!(kept.len(), 2, "a case-sensitive drive keeps both");
        }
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
