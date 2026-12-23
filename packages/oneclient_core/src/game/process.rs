use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use sysinfo::{Pid, ProcessesToUpdate, System};
use tokio::sync::oneshot;

use oneclient_events::LaunchStage;

fn probe(pid: u32) -> Option<(System, Pid)> {
    let pid = Pid::from_u32(pid);
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid)?;
    Some((sys, pid))
}

/// Unix seconds Pids get recycled so this is what pins process identity
pub fn process_start_time(pid: u32) -> Option<u64> {
    let (sys, pid) = probe(pid)?;
    Some(sys.process(pid)?.start_time())
}

/// A matching pid whose start time differs is a recycled pid belonging to
/// someone else never ours
pub fn is_process_alive(pid: u32, started_at: Option<u64>) -> bool {
    let Some(actual) = process_start_time(pid) else {
        return false;
    };
    match started_at {
        Some(expected) => actual == expected,
        // Pre-migration sessions have no recorded start time assuming running
        // is the safer error as the exit time is recovered on a later start
        None => true,
    }
}

/// Asks the game to close so it can save first
///
/// Returns false when the request could not be delivered, in which case the
/// caller should force kill instead of waiting
pub fn request_close(pid: u32) -> bool {
    let Some((sys, pid)) = probe(pid) else {
        return false;
    };
    let Some(process) = sys.process(pid) else {
        return false;
    };
    request_close_inner(process)
}

#[cfg(not(windows))]
fn request_close_inner(process: &sysinfo::Process) -> bool {
    use sysinfo::Signal;

    process.kill_with(Signal::Term).unwrap_or(false)
}

// Windows has no SIGTERM: sysinfo only supports Kill there, which is
// `taskkill /F`. Posting WM_CLOSE is the same as clicking the window's X
#[cfg(windows)]
fn request_close_inner(process: &sysinfo::Process) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        WM_CLOSE,
    };
    use windows_sys::core::BOOL;

    struct Search {
        pid: u32,
        posted: bool,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam as *mut Search);
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == search.pid
                && IsWindowVisible(hwnd) != 0
                && GetWindow(hwnd, GW_OWNER).is_null()
            {
                search.posted |= PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0;
            }
        }
        1
    }

    let mut search = Search {
        pid: process.pid().as_u32(),
        posted: false,
    };
    unsafe { EnumWindows(Some(visit), &raw mut search as LPARAM) };
    search.posted
}

pub fn force_kill(pid: u32) -> bool {
    let Some((sys, pid)) = probe(pid) else {
        return false;
    };
    sys.process(pid).is_some_and(sysinfo::Process::kill)
}

#[derive(Debug, Clone)]
pub struct GameProcess {
    pub pid: Option<u32>,
    pub stage: LaunchStage,
    pub started: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirBusy {
    Game(i64),
    Syncing(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SyncBlock {
    #[error("Close this instance's game before syncing.")]
    Running,
    #[error("Close the game that uses the shared folder before syncing.")]
    SharedInUse,
    #[error("This instance is already syncing.")]
    AlreadySyncing,
    #[error("Another sync is using this folder. Try again once it finishes.")]
    FolderSyncing,
}

pub struct SyncGuard<'a> {
    games: &'a GameProcessManager,
    cluster_id: i64,
}

impl Drop for SyncGuard<'_> {
    fn drop(&mut self) {
        self.games
            .syncs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.cluster_id);
    }
}

pub struct FinishGuard<'a> {
    games: &'a GameProcessManager,
    cluster_id: i64,
}

impl Drop for FinishGuard<'_> {
    fn drop(&mut self) {
        let mut finishing = self
            .games
            .finishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = finishing.iter().position(|id| *id == self.cluster_id) {
            finishing.swap_remove(at);
        }
    }
}

#[derive(Default)]
pub struct GameProcessManager {
    inner: Mutex<HashMap<i64, GameProcess>>,
    kills: Mutex<HashMap<i64, oneshot::Sender<()>>>,
    dirs: Mutex<HashMap<i64, PathBuf>>,
    syncs: Mutex<HashMap<i64, [PathBuf; 2]>>,
    natives: Mutex<HashMap<i64, PathBuf>>,
    finishing: Mutex<Vec<i64>>,
    launching: tokio::sync::Mutex<()>,
    installing: tokio::sync::Mutex<()>,
}

impl GameProcessManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// One launch prepares at a time two launches at once would install the
    /// same Java or download the same game files into the same paths
    /// Held from the checks until the process spawns not for the whole session
    pub async fn launch_slot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.launching.lock().await
    }

    /// `None` while another launch holds the slot
    pub fn try_launch_slot(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.launching.try_lock().ok()
    }

    pub async fn install_slot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.installing.lock().await
    }

    pub fn register_kill(&self, cluster_id: i64, tx: oneshot::Sender<()>) {
        self.kills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster_id, tx);
    }

    #[tracing::instrument(skip(self), level = "debug")]
    pub fn kill(&self, cluster_id: i64) -> bool {
        match self
            .kills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&cluster_id)
        {
            Some(tx) => {
                tracing::debug!(cluster_id, "signalling kill to running game");
                tx.send(()).is_ok()
            }
            None => false,
        }
    }

    pub fn set_stage(&self, cluster_id: i64, stage: LaunchStage) {
        let mut map = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if stage == LaunchStage::Exited {
            map.remove(&cluster_id);
            return;
        }
        map.entry(cluster_id)
            .and_modify(|p| p.stage = stage)
            .or_insert_with(|| GameProcess {
                pid: None,
                stage,
                started: Instant::now(),
            });
    }

    pub fn set_pid(&self, cluster_id: i64, pid: Option<u32>) {
        if let Some(p) = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&cluster_id)
        {
            p.pid = pid;
        }
    }

    pub fn remove(&self, cluster_id: i64) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&cluster_id);
        self.kills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&cluster_id);
        self.dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&cluster_id);
        self.natives
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&cluster_id);
    }

    pub fn begin_finishing(&self, cluster_id: i64) -> FinishGuard<'_> {
        self.finishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(cluster_id);
        FinishGuard {
            games: self,
            cluster_id,
        }
    }

    pub fn is_finishing(&self, cluster_id: i64) -> bool {
        self.finishing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&cluster_id)
    }

    pub fn set_natives(&self, cluster_id: i64, dir: PathBuf) {
        self.natives
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster_id, dir);
    }

    pub fn natives_in_use_by(&self, dir: &Path, exclude: Option<i64>) -> Option<i64> {
        self.natives
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(id, d)| Some(**id) != exclude && d.as_path() == dir)
            .map(|(id, _)| *id)
    }

    pub fn set_dir(&self, cluster_id: i64, dir: PathBuf) {
        self.dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster_id, dir);
    }

    /// Check and record under one lock so two launches racing on separate
    /// threads cannot both find the directory free
    /// `exclusive` is for the shared game directory which holds one game at a
    /// time whoever it belongs to counting the cluster's own session too
    /// Returns the cluster already holding `dir`
    pub fn claim_dir(&self, cluster_id: i64, dir: &Path, exclusive: bool) -> Result<(), DirBusy> {
        let mut dirs = self.dirs.lock().unwrap_or_else(PoisonError::into_inner);

        let syncing = self
            .syncs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(id, synced)| **id == cluster_id || synced.iter().any(|d| d == dir))
            .map(|(id, _)| *id);
        if let Some(syncing) = syncing {
            return Err(DirBusy::Syncing(syncing));
        }

        let holder = dirs
            .iter()
            .find(|(id, d)| (exclusive || **id != cluster_id) && d.as_path() == dir)
            .map(|(id, _)| *id);
        if let Some(holder) = holder {
            return Err(DirBusy::Game(holder));
        }

        dirs.insert(cluster_id, dir.to_path_buf());
        Ok(())
    }

    pub fn begin_sync(
        &self,
        cluster_id: i64,
        source: &Path,
        dest: &Path,
    ) -> Result<SyncGuard<'_>, SyncBlock> {
        let dirs = self.dirs.lock().unwrap_or_else(PoisonError::into_inner);
        let mut syncs = self.syncs.lock().unwrap_or_else(PoisonError::into_inner);

        if self.is_active(cluster_id) {
            return Err(SyncBlock::Running);
        }
        if syncs.contains_key(&cluster_id) {
            return Err(SyncBlock::AlreadySyncing);
        }
        if dirs.values().any(|dir| dir == source || dir == dest) {
            return Err(SyncBlock::SharedInUse);
        }
        if syncs
            .values()
            .any(|[from, to]| to == source || to == dest || from == dest)
        {
            return Err(SyncBlock::FolderSyncing);
        }

        syncs.insert(cluster_id, [source.to_path_buf(), dest.to_path_buf()]);
        Ok(SyncGuard {
            games: self,
            cluster_id,
        })
    }

    pub fn is_syncing(&self, cluster_id: i64) -> bool {
        self.syncs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&cluster_id)
    }

    pub fn is_dir_syncing(&self, dir: &Path) -> bool {
        self.syncs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|synced| synced.iter().any(|d| d == dir))
    }

    pub fn any_syncing(&self) -> bool {
        !self
            .syncs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    pub fn dir_in_use_by(&self, dir: &Path, exclude: Option<i64>) -> Option<i64> {
        self.dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(id, d)| Some(**id) != exclude && d.as_path() == dir)
            .map(|(id, _)| *id)
    }

    pub fn pid(&self, cluster_id: i64) -> Option<u32> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&cluster_id)
            .and_then(|p| p.pid)
    }

    pub fn is_running(&self, cluster_id: i64) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&cluster_id)
            .is_some_and(|p| p.stage == LaunchStage::Running)
    }

    pub fn is_active(&self, cluster_id: i64) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&cluster_id)
    }

    pub fn stage(&self, cluster_id: i64) -> Option<LaunchStage> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&cluster_id)
            .map(|p| p.stage)
    }

    /// Every cluster the manager knows about not just the ones already running
    /// a launch still resolving its files is as much a reason to leave its
    /// natives alone as a live game
    pub fn active_ids(&self) -> Vec<i64> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .copied()
            .collect()
    }

    pub fn running_ids(&self) -> Vec<i64> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, p)| p.stage == LaunchStage::Running)
            .map(|(id, _)| *id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_dir_takes_one_game() {
        let games = GameProcessManager::new();
        let shared = Path::new("shared");

        assert_eq!(games.claim_dir(1, shared, true), Ok(()));
        assert_eq!(games.claim_dir(2, shared, true), Err(DirBusy::Game(1)));

        games.remove(1);
        assert_eq!(games.claim_dir(2, shared, true), Ok(()));
    }

    #[test]
    fn a_closed_game_is_finishing_until_its_last_guard_drops() {
        let games = GameProcessManager::new();
        games.set_stage(1, LaunchStage::Running);

        let first = games.begin_finishing(1);
        games.remove(1);
        assert!(!games.is_active(1));
        assert!(games.is_finishing(1));
        assert!(!games.is_finishing(2));

        let second = games.begin_finishing(1);
        drop(first);
        assert!(games.is_finishing(1));
        drop(second);
        assert!(!games.is_finishing(1));
    }

    #[test]
    fn dedicated_dirs_do_not_get_in_each_others_way() {
        let games = GameProcessManager::new();

        assert_eq!(games.claim_dir(1, Path::new("one"), false), Ok(()));
        assert_eq!(games.claim_dir(2, Path::new("two"), false), Ok(()));
        assert_eq!(
            games.claim_dir(3, Path::new("one"), false),
            Err(DirBusy::Game(1))
        );
    }

    #[test]
    fn a_sync_holds_off_its_cluster_and_the_shared_dir_until_dropped() {
        let games = GameProcessManager::new();
        let shared = Path::new("shared");

        let sync = games
            .begin_sync(1, shared, Path::new("one"))
            .expect("nothing is running");
        assert_eq!(
            games.begin_sync(1, shared, Path::new("one")).err(),
            Some(SyncBlock::AlreadySyncing)
        );
        assert_eq!(
            games.claim_dir(1, Path::new("one"), false),
            Err(DirBusy::Syncing(1))
        );
        assert_eq!(games.claim_dir(2, shared, true), Err(DirBusy::Syncing(1)));
        assert_eq!(games.claim_dir(3, Path::new("three"), false), Ok(()));
        assert_eq!(games.claim_dir(6, Path::new("group"), true), Ok(()));
        assert!(games.is_syncing(1));
        assert!(games.is_dir_syncing(shared));
        assert!(!games.is_dir_syncing(Path::new("group")));

        drop(sync);
        assert!(!games.any_syncing());
        assert_eq!(games.claim_dir(2, shared, true), Ok(()));
        assert_eq!(
            games.begin_sync(4, shared, Path::new("four")).err(),
            Some(SyncBlock::SharedInUse)
        );

        games.set_stage(5, LaunchStage::Running);
        assert_eq!(
            games.begin_sync(5, shared, Path::new("five")).err(),
            Some(SyncBlock::Running)
        );
    }

    #[test]
    fn syncs_may_share_a_source_but_never_a_folder_being_written() {
        let games = GameProcessManager::new();
        let (source, dest) = (Path::new("source"), Path::new("dest"));

        let _sync = games
            .begin_sync(1, source, dest)
            .expect("nothing else runs");
        assert_eq!(
            games.begin_sync(2, Path::new("other"), dest).err(),
            Some(SyncBlock::FolderSyncing)
        );
        assert_eq!(
            games.begin_sync(3, dest, Path::new("other")).err(),
            Some(SyncBlock::FolderSyncing)
        );
        assert_eq!(
            games.begin_sync(4, Path::new("other"), source).err(),
            Some(SyncBlock::FolderSyncing)
        );
        assert!(games.begin_sync(5, source, Path::new("other")).is_ok());
    }

    #[test]
    fn natives_are_held_until_the_game_is_removed() {
        let games = GameProcessManager::new();
        let natives = Path::new("natives/1.8.9");

        games.set_natives(1, natives.to_path_buf());
        assert_eq!(games.natives_in_use_by(natives, None), Some(1));
        assert_eq!(games.natives_in_use_by(natives, Some(1)), None);
        assert_eq!(
            games.natives_in_use_by(Path::new("natives/1.21"), None),
            None
        );

        games.remove(1);
        assert_eq!(games.natives_in_use_by(natives, None), None);
    }
}
