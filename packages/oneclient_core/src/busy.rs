use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::LauncherState;
use crate::clusters::{PreparedImport, PreparedModpack, is_resetting};
use crate::game::GameProcessManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Busy {
    #[error("a modpack is still being installed or changed, wait for it to finish")]
    ModpackJob,
    #[error(
        "a modpack is being set up in a cluster sharing its game folder, wait for it to finish"
    )]
    SharedModpackJob,
    #[error("it is being reset, wait for the reset to finish")]
    Resetting,
    #[error("its files are being checked, wait for the check to finish")]
    Verifying,
    #[error("it is syncing from the shared folder, wait for the sync to finish")]
    Syncing,
    #[error("a cluster is syncing from the shared folder, wait for the sync to finish")]
    SharedSync,
    #[error("it is being exported, wait for the export to finish")]
    Exporting,
    #[error("an export is already running, wait for it to finish")]
    OtherExport,
    #[error("an import is already running, wait for it to finish")]
    Importing,
    #[error("it is already launching")]
    Launching,
    #[error("the game is running, close it first")]
    Running,
    #[error("its updates are being checked, wait for the check to finish")]
    CheckingUpdates,
    #[error("its content is being changed, wait for it to finish")]
    Writing,
}

pub enum JobSlot {
    Idle,
    Preparing(Option<i64>),
    AwaitingConfirm(Box<PreparedModpack>),
    AwaitingImport(Box<PreparedImport>),
    Running(i64),
}

static JOB: Mutex<JobSlot> = Mutex::new(JobSlot::Idle);

pub fn with_modpack_job<R>(change: impl FnOnce(&mut JobSlot) -> R) -> R {
    let mut slot = JOB.lock().unwrap_or_else(PoisonError::into_inner);
    change(&mut slot)
}

#[must_use]
pub fn modpack_job_idle() -> bool {
    with_modpack_job(|slot| matches!(slot, JobSlot::Idle))
}

#[must_use]
pub fn modpack_job_cluster() -> Option<i64> {
    with_modpack_job(|slot| match slot {
        JobSlot::Running(id) | JobSlot::Preparing(Some(id)) => Some(*id),
        JobSlot::AwaitingImport(import) => Some(import.cluster_id),
        _ => None,
    })
}

#[must_use]
pub fn modpack_job_running(cluster_id: i64) -> bool {
    modpack_job_cluster() == Some(cluster_id)
}

pub fn claim_modpack_job(target: Option<i64>) -> Result<(), Busy> {
    with_modpack_job(|slot| match slot {
        _ if import_running() => Err(Busy::Importing),
        JobSlot::Idle => {
            *slot = JobSlot::Preparing(target);
            Ok(())
        }
        _ => Err(Busy::ModpackJob),
    })
}

pub fn lock_modpack_job(cluster_id: i64) {
    with_modpack_job(|slot| *slot = JobSlot::Running(cluster_id));
}

pub fn release_modpack_job() {
    with_modpack_job(|slot| *slot = JobSlot::Idle);
}

pub async fn modpack_job_in_shared_dir(state: &LauncherState, cluster_id: i64) -> bool {
    let Some(busy) = modpack_job_cluster().filter(|id| *id != cluster_id) else {
        return false;
    };
    match (
        state.clusters.get(cluster_id).await,
        state.clusters.get(busy).await,
    ) {
        (Ok(cluster), Ok(busy)) => cluster.shares_dir_with(&busy),
        _ => false,
    }
}

#[must_use]
pub fn modpack_change_block(state: &LauncherState, cluster_id: i64) -> Option<Busy> {
    running_block(&state.games, cluster_id, false)
}

fn running_block(games: &GameProcessManager, cluster_id: i64, ignore_reset: bool) -> Option<Busy> {
    if exporting(cluster_id) {
        Some(Busy::Exporting)
    } else if !ignore_reset && is_resetting(cluster_id) {
        Some(Busy::Resetting)
    } else if is_launching(cluster_id) || games.is_active(cluster_id) {
        Some(Busy::Running)
    } else {
        None
    }
}

fn pending_block(games: &GameProcessManager, cluster_id: i64) -> Option<Busy> {
    if modpack_job_running(cluster_id) {
        Some(Busy::ModpackJob)
    } else if games.is_syncing(cluster_id) {
        Some(Busy::Syncing)
    } else if update_check_running(cluster_id) {
        Some(Busy::CheckingUpdates)
    } else if crate::verify::is_verifying(cluster_id) {
        Some(Busy::Verifying)
    } else {
        None
    }
}

#[must_use]
pub fn cluster_change_block(
    games: &GameProcessManager,
    cluster_id: i64,
    ignore_reset: bool,
) -> Option<Busy> {
    pending_block(games, cluster_id)
        .or_else(|| cluster_writing(cluster_id).then_some(Busy::Writing))
        .or_else(|| running_block(games, cluster_id, ignore_reset))
}

#[must_use]
pub fn cluster_write_block(games: &GameProcessManager, cluster_id: i64) -> Option<Busy> {
    pending_block(games, cluster_id)
        .or_else(|| running_block(games, cluster_id, false).filter(|busy| *busy != Busy::Running))
}

const NOT_EXPORTING: i64 = -1;

static EXPORTING: AtomicI64 = AtomicI64::new(NOT_EXPORTING);

pub struct ExportSlot;

impl ExportSlot {
    #[must_use]
    pub fn claim(cluster_id: i64) -> Option<Self> {
        EXPORTING
            .compare_exchange(
                NOT_EXPORTING,
                cluster_id,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
            .then(|| Self)
    }
}

impl Drop for ExportSlot {
    fn drop(&mut self) {
        EXPORTING.store(NOT_EXPORTING, Ordering::Release);
    }
}

#[must_use]
pub fn exporting(cluster_id: i64) -> bool {
    EXPORTING.load(Ordering::Acquire) == cluster_id
}

pub fn claim_export(cluster_id: i64) -> Result<ExportSlot, Busy> {
    if modpack_job_running(cluster_id) {
        Err(Busy::ModpackJob)
    } else if is_resetting(cluster_id) {
        Err(Busy::Resetting)
    } else if import_running() {
        Err(Busy::Importing)
    } else if update_check_running(cluster_id) {
        Err(Busy::CheckingUpdates)
    } else {
        ExportSlot::claim(cluster_id).ok_or(Busy::OtherExport)
    }
}

static IMPORTING: AtomicBool = AtomicBool::new(false);

#[must_use]
pub fn import_running() -> bool {
    IMPORTING.load(Ordering::Acquire)
}

pub fn set_import_running(running: bool) {
    IMPORTING.store(running, Ordering::Release);
}

pub fn claim_import() -> Result<(), Busy> {
    with_modpack_job(|slot| {
        if !matches!(slot, JobSlot::Idle) {
            return Err(Busy::ModpackJob);
        }
        IMPORTING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| Busy::Importing)
    })
}

pub struct ImportSlot;

impl ImportSlot {
    pub fn claim() -> Result<Self, Busy> {
        claim_import().map(|()| Self)
    }
}

impl Drop for ImportSlot {
    fn drop(&mut self) {
        set_import_running(false);
    }
}

static LAUNCHING: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn launching() -> MutexGuard<'static, Option<HashSet<i64>>> {
    LAUNCHING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct LaunchClaim(i64);

impl LaunchClaim {
    #[must_use]
    pub fn take(cluster_id: i64) -> Option<Self> {
        launching()
            .get_or_insert_default()
            .insert(cluster_id)
            .then(|| Self(cluster_id))
    }
}

impl Drop for LaunchClaim {
    fn drop(&mut self) {
        if let Some(set) = launching().as_mut() {
            set.remove(&self.0);
        }
    }
}

#[must_use]
pub fn is_launching(cluster_id: i64) -> bool {
    launching()
        .as_ref()
        .is_some_and(|set| set.contains(&cluster_id))
}

static UPDATE_CHECKS: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn update_checks() -> MutexGuard<'static, Option<HashSet<i64>>> {
    UPDATE_CHECKS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct UpdateCheckClaim(i64);

impl UpdateCheckClaim {
    #[must_use]
    pub fn take(cluster_id: i64) -> Option<Self> {
        update_checks()
            .get_or_insert_default()
            .insert(cluster_id)
            .then(|| Self(cluster_id))
    }
}

impl Drop for UpdateCheckClaim {
    fn drop(&mut self) {
        if let Some(set) = update_checks().as_mut() {
            set.remove(&self.0);
        }
    }
}

#[must_use]
pub fn update_check_running(cluster_id: i64) -> bool {
    update_checks()
        .as_ref()
        .is_some_and(|set| set.contains(&cluster_id))
}

static CLUSTER_WRITES: Mutex<BTreeMap<i64, usize>> = Mutex::new(BTreeMap::new());

fn cluster_writes() -> MutexGuard<'static, BTreeMap<i64, usize>> {
    CLUSTER_WRITES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub struct ClusterWrite(i64);

impl ClusterWrite {
    #[must_use]
    pub fn take(cluster_id: i64) -> Self {
        *cluster_writes().entry(cluster_id).or_default() += 1;
        Self(cluster_id)
    }
}

impl Drop for ClusterWrite {
    fn drop(&mut self) {
        let mut writes = cluster_writes();
        if let Some(count) = writes.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                writes.remove(&self.0);
            }
        }
    }
}

#[must_use]
pub fn cluster_writing(cluster_id: i64) -> bool {
    cluster_writes().contains_key(&cluster_id)
}

#[must_use]
pub fn any_cluster_writing() -> bool {
    !cluster_writes().is_empty()
}

pub async fn sync_launch_block(state: &LauncherState, cluster_id: i64) -> Option<Busy> {
    if state.games.is_syncing(cluster_id) {
        return Some(Busy::Syncing);
    }
    if !state.games.any_syncing() {
        return None;
    }
    let folder_syncing = state
        .clusters
        .get(cluster_id)
        .await
        .and_then(|cluster| cluster.game_dir())
        .is_ok_and(|dir| state.games.is_dir_syncing(&dir));
    folder_syncing.then_some(Busy::SharedSync)
}

pub async fn launch_block(state: &LauncherState, cluster_id: i64) -> Option<Busy> {
    if modpack_job_running(cluster_id) {
        Some(Busy::ModpackJob)
    } else if is_resetting(cluster_id) {
        Some(Busy::Resetting)
    } else if crate::verify::is_verifying(cluster_id) {
        Some(Busy::Verifying)
    } else if let Some(busy) = sync_launch_block(state, cluster_id).await {
        Some(busy)
    } else if modpack_job_in_shared_dir(state, cluster_id).await {
        Some(Busy::SharedModpackJob)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_export_runs_at_a_time() {
        let first = ExportSlot::claim(7).expect("nothing is exporting yet");
        assert!(exporting(7));
        assert!(!exporting(8));
        assert!(ExportSlot::claim(8).is_none());
        assert!(exporting(7));
        drop(first);
        assert!(!exporting(7));
        assert!(ExportSlot::claim(8).is_some());
    }

    #[test]
    fn a_refused_claim_leaves_the_first_one_held() {
        let launch = LaunchClaim::take(61).expect("nothing launches yet");
        assert!(LaunchClaim::take(61).is_none());
        assert!(is_launching(61));
        drop(launch);
        assert!(!is_launching(61));

        let check = UpdateCheckClaim::take(61).expect("no check runs yet");
        assert!(UpdateCheckClaim::take(61).is_none());
        assert!(update_check_running(61));
        drop(check);
        assert!(!update_check_running(61));

        let reset = crate::clusters::ResetClaim::take(61).expect("no reset runs yet");
        assert!(crate::clusters::ResetClaim::take(61).is_none());
        assert!(is_resetting(61));
        drop(reset);
        assert!(!is_resetting(61));
    }

    #[test]
    fn a_modpack_job_and_an_import_refuse_each_other() {
        claim_modpack_job(Some(3)).expect("no job runs yet");
        assert!(matches!(claim_import(), Err(Busy::ModpackJob)));
        assert!(!import_running());
        release_modpack_job();

        let import = ImportSlot::claim().expect("the job slot is idle again");
        assert!(matches!(claim_modpack_job(None), Err(Busy::Importing)));
        assert!(modpack_job_idle());
        drop(import);
        assert!(!import_running());
        claim_modpack_job(None).expect("the import finished");
        release_modpack_job();
    }

    #[test]
    fn nested_cluster_writes_count_until_the_last_one_ends() {
        let outer = ClusterWrite::take(41);
        let inner = ClusterWrite::take(41);
        drop(inner);
        assert!(cluster_writing(41));
        drop(outer);
        assert!(!cluster_writing(41));
    }

    #[test]
    fn cluster_change_block_sees_every_claim_and_reset_can_ignore_itself() {
        let games = GameProcessManager::new();
        assert_eq!(cluster_change_block(&games, 52, false), None);

        let write = ClusterWrite::take(52);
        assert_eq!(cluster_change_block(&games, 52, true), Some(Busy::Writing));
        drop(write);

        let check = UpdateCheckClaim::take(52).expect("no check runs yet");
        assert_eq!(
            cluster_change_block(&games, 52, false),
            Some(Busy::CheckingUpdates)
        );
        drop(check);

        let reset = crate::clusters::ResetClaim::take(52).expect("no reset runs yet");
        assert_eq!(
            cluster_change_block(&games, 52, false),
            Some(Busy::Resetting)
        );
        assert_eq!(cluster_change_block(&games, 52, true), None);
        drop(reset);
        assert_eq!(cluster_change_block(&games, 52, false), None);
    }

    #[test]
    fn cluster_write_block_allows_other_writes_but_not_a_reset() {
        let games = GameProcessManager::new();
        let write = ClusterWrite::take(53);
        assert_eq!(cluster_write_block(&games, 53), None);
        drop(write);

        let reset = crate::clusters::ResetClaim::take(53).expect("no reset runs yet");
        assert_eq!(cluster_write_block(&games, 53), Some(Busy::Resetting));
        drop(reset);
        assert_eq!(cluster_write_block(&games, 53), None);
    }
}
