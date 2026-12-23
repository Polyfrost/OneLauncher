//! [`AppChannel`] gives per-concern subscription a single `watch` channel woke every
//! consumer and deep-cloned the inbox on every event

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use freya::radio::RadioChannel;
use oneclient_common::domain::ProviderId;
use oneclient_content::packages::release_migration::ReleaseMigrationPlan;
use oneclient_core::clusters::{Cluster, DirTarget};
use oneclient_core::relocate::{RelocationOutcome, RelocationPlan};
use oneclient_core::settings::LauncherSettings;
use oneclient_events::LaunchStage;

use crate::chat::ChatState;
use crate::notifications::{InboxEntry, NotificationState, PendingPrompt};

/// Writing through a channel wakes only the components that subscribed to it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppChannel {
    Launcher,
    Settings,
    Notifications,
    Game,
    AccountSwitcher,
    ControlCenter,
    MicrosoftLogin,
    Installs,
    Chat,
    ChatRoster,
    ChatPresence,
    Social,
    StorageScan,
    Relocation,
    PendingLaunch,
    ReleaseMigration,
    CloudSync,
    Share,
}

impl RadioChannel<AppState> for AppChannel {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SocialTab {
    #[default]
    Chat,
    Party,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InviteJoinPrompt {
    Pick {
        invite_id: i32,
        clusters: Vec<i64>,
    },
    Create {
        invite_id: i32,
        version: String,
        loader: oneclient_common::GameLoader,
        oneclient: bool,
        unlinked: bool,
    },
    Custom {
        invite_id: i32,
        version: String,
        loader: oneclient_common::GameLoader,
    },
}

#[derive(Default)]
pub struct AppState {
    pub launcher: LauncherInit,
    pub settings: SettingsState,
    /// The engine itself not a snapshot both the pump and UI actions fold into it
    pub notifications: NotificationState,
    /// Held beside the engine which folds events into it by `&mut` so the engine
    /// stays a plain state machine with no channels of its own
    pub inbox: Vec<InboxEntry>,
    pub prompt: Option<PendingPrompt>,
    pub center_open: bool,
    pub game: GameState,
    pub account_switcher_open: bool,
    pub control_center_open: bool,
    pub social_open: bool,
    pub social_popped_notice: bool,
    pub social_tab: SocialTab,
    pub invite_join: Option<InviteJoinPrompt>,
    pub microsoft_login: Option<LoginProgress>,
    pub installs: InstallState,
    pub chat: ChatState,
    pub storage_scan: Option<StorageScanProgress>,
    pub relocation: RelocationState,
    pub pending_launch: Option<String>,
    pub pending_share: Option<String>,
    pub release_migration: Option<ReleaseMigrationPrompt>,
    pub release_migration_checking: HashSet<i64>,
    pub cloud_sync: CloudSyncState,
    pub shares: HashMap<i64, ShareProgress>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShareProgress {
    Working,
    Ready(ShareReady),
    Stopping(ShareReady),
    Stopped,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShareReady {
    pub code: String,
    pub link: String,
    pub updated: bool,
    pub expires: Option<String>,
    pub details: String,
    pub incomplete: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnerShare {
    pub ready: ShareReady,
    pub options: oneclient_core::clusters::ExportOptions,
    pub content_changed: bool,
    pub settings_changed: bool,
    pub behind: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OwnerCheck {
    Checking,
    NotShared,
    Shared(OwnerShare),
    Unknown(ShareReady),
    Collaborator(ShareReady),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudSyncState {
    pub signed_in: bool,
    pub service_off: bool,
    pub statuses: HashMap<i64, oneclient_core::sync::SyncStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptOrigin {
    NewRelease,
    Manual,
    Simulated,
    Fake,
}

#[derive(Clone, Debug)]
pub enum ReleasePlanState {
    Loading,
    Ready(ReleaseMigrationPlan),
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationDirection {
    Into,
    From,
}

#[must_use]
pub fn opening_direction(
    inbound: &[Cluster],
    outbound: &[Cluster],
    wanted: MigrationDirection,
    picked: Option<i64>,
) -> Option<MigrationDirection> {
    let list = |direction: MigrationDirection| match direction {
        MigrationDirection::Into => inbound,
        MigrationDirection::From => outbound,
    };
    if let Some(id) = picked {
        return list(wanted)
            .iter()
            .any(|cluster| cluster.id == id)
            .then_some(wanted);
    }
    let fallback = match wanted {
        MigrationDirection::Into => MigrationDirection::From,
        MigrationDirection::From => MigrationDirection::Into,
    };
    [wanted, fallback]
        .into_iter()
        .find(|direction| !list(*direction).is_empty())
}

#[derive(Clone, Debug)]
pub struct ReleaseMigrationPrompt {
    pub home: Cluster,
    pub direction: MigrationDirection,
    pub inbound: Vec<Cluster>,
    pub outbound: Vec<Cluster>,
    pub picked_inbound: Option<i64>,
    pub picked_outbound: Option<i64>,
    pub plans: HashMap<(i64, i64), ReleasePlanState>,
    pub java: HashMap<i64, u32>,
    pub origin: PromptOrigin,
}

impl ReleaseMigrationPrompt {
    #[must_use]
    pub fn others(&self) -> &[Cluster] {
        match self.direction {
            MigrationDirection::Into => &self.inbound,
            MigrationDirection::From => &self.outbound,
        }
    }

    #[must_use]
    pub fn other(&self) -> Option<&Cluster> {
        let picked = match self.direction {
            MigrationDirection::Into => self.picked_inbound,
            MigrationDirection::From => self.picked_outbound,
        };
        let others = self.others();
        picked
            .and_then(|id| others.iter().find(|cluster| cluster.id == id))
            .or_else(|| others.first())
    }

    #[must_use]
    pub fn source(&self) -> Option<&Cluster> {
        match self.direction {
            MigrationDirection::Into => self.other(),
            MigrationDirection::From => self.other().map(|_| &self.home),
        }
    }

    #[must_use]
    pub fn target(&self) -> Option<&Cluster> {
        match self.direction {
            MigrationDirection::Into => self.other().map(|_| &self.home),
            MigrationDirection::From => self.other(),
        }
    }

    #[must_use]
    pub fn pair(&self) -> Option<(i64, i64)> {
        Some((self.source()?.id, self.target()?.id))
    }

    #[must_use]
    pub fn java_major(&self) -> Option<u32> {
        self.java.get(&self.target()?.id).copied()
    }

    #[must_use]
    pub fn can_copy_configs(&self) -> bool {
        self.source()
            .zip(self.target())
            .is_some_and(|(source, target)| !source.shares_dir_with(target))
    }

    #[must_use]
    pub fn plan(&self) -> Option<&ReleasePlanState> {
        self.plans.get(&self.pair()?)
    }

    #[must_use]
    pub fn is_cross_loader(&self) -> bool {
        self.source()
            .zip(self.target())
            .is_some_and(|(source, target)| source.mc_loader != target.mc_loader)
    }
}

/// A move of the data folder owns the whole window while it runs: the router
/// swaps to [`crate::routes::Route::Relocating`] so nothing else can be touched
/// until the copy settles
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RelocationState {
    /// What is being moved where; cleared when the user leaves the move screen
    pub plan: Option<RelocationPlan>,
    /// Bytes written so far and the total to write, reported by the copy itself
    pub copied: u64,
    pub total: u64,
    /// Set once the copy settles, which turns the screen into its result
    pub result: Option<Result<RelocationOutcome, String>>,
}

/// In-flight installs so the button that started one stays disabled until it lands
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallState {
    pending: HashMap<(i64, ProviderId, String), usize>,
    package_requests: HashSet<PackageInstallKey>,
    missing_lookups: HashSet<(i64, String)>,
    missing_found: HashMap<(i64, String), String>,
    /// Installs waiting for an answer, oldest first, so a second one never replaces the first
    pub flagged: VecDeque<FlaggedInstallPrompt>,
    pub incompatible: VecDeque<IncompatibleInstallPrompt>,
    pub modpack_busy: bool,
    pub modpack_project: Option<(ProviderId, String)>,
    pub modpack_cluster: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PackageInstallKey {
    pub cluster_id: i64,
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub world: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IncompatibleInstallPrompt {
    pub offer_undo: bool,
    pub cluster_id: i64,
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub name: String,
    pub allow_flagged: bool,
    pub world: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlaggedInstallPrompt {
    pub offer_undo: bool,
    pub cluster_id: i64,
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub name: String,
    pub mc_version: String,
    pub explanation: Option<String>,
    pub alternatives: Vec<oneclient_content::packages::ResolvedAlternative>,
    pub incompatible: crate::install::IncompatibleMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MissingModInstall {
    Idle,
    Searching,
    Installing(String),
    Finished(String),
}

impl InstallState {
    pub fn begin_missing_lookup(&mut self, cluster_id: i64, mod_id: &str) {
        self.missing_lookups
            .insert((cluster_id, mod_id.to_string()));
    }

    pub fn end_missing_lookup(
        &mut self,
        cluster_id: i64,
        mod_id: &str,
        project_id: Option<String>,
    ) {
        let key = (cluster_id, mod_id.to_string());
        self.missing_lookups.remove(&key);
        match project_id {
            Some(project_id) => {
                self.missing_found.insert(key, project_id);
            }
            None => {
                self.missing_found.remove(&key);
            }
        }
    }

    #[must_use]
    pub fn missing_mod_install(&self, cluster_id: i64, mod_id: &str) -> MissingModInstall {
        let key = (cluster_id, mod_id.to_string());
        if self.missing_lookups.contains(&key) {
            return MissingModInstall::Searching;
        }

        match self.missing_found.get(&key) {
            Some(project_id)
                if self.is_installing(cluster_id, ProviderId::Modrinth, project_id) =>
            {
                MissingModInstall::Installing(project_id.clone())
            }
            Some(project_id) => MissingModInstall::Finished(project_id.clone()),
            None => MissingModInstall::Idle,
        }
    }

    pub(crate) fn has_package_request(&self, request: &PackageInstallKey) -> bool {
        self.package_requests.contains(request)
    }

    pub(crate) fn begin_package_request(&mut self, request: &PackageInstallKey) -> bool {
        if !self.package_requests.insert(request.clone()) {
            return false;
        }
        self.begin(
            request.cluster_id,
            request.provider,
            request.project_id.clone(),
        );
        true
    }

    pub(crate) fn finish_package_request(&mut self, request: &PackageInstallKey) {
        if self.package_requests.remove(request) {
            self.finish(request.cluster_id, request.provider, &request.project_id);
        }
    }

    pub fn begin(&mut self, cluster_id: i64, provider: ProviderId, project_id: String) {
        *self
            .pending
            .entry((cluster_id, provider, project_id))
            .or_default() += 1;
    }

    pub fn finish(&mut self, cluster_id: i64, provider: ProviderId, project_id: &str) {
        let key = (cluster_id, provider, project_id.to_string());
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.pending.entry(key) {
            if *entry.get() == 1 {
                entry.remove();
            } else {
                *entry.get_mut() -= 1;
            }
        }
    }

    #[must_use]
    pub fn is_modpack_job(&self, cluster_id: i64) -> bool {
        self.modpack_cluster == Some(cluster_id)
    }

    #[must_use]
    pub fn package_busy(
        &self,
        is_modpack: bool,
        cluster_id: i64,
        provider: ProviderId,
        project_id: &str,
    ) -> (bool, bool) {
        if !is_modpack {
            return (self.is_installing(cluster_id, provider, project_id), false);
        }
        let installing =
            self.modpack_project
                .as_ref()
                .is_some_and(|(busy_provider, busy_project)| {
                    *busy_provider == provider && busy_project == project_id
                });
        (installing, self.modpack_busy)
    }

    #[must_use]
    pub fn cluster_installing(&self, cluster_id: i64) -> bool {
        self.pending.keys().any(|(id, _, _)| *id == cluster_id)
    }

    #[must_use]
    pub fn is_installing(&self, cluster_id: i64, provider: ProviderId, project_id: &str) -> bool {
        self.pending
            .contains_key(&(cluster_id, provider, project_id.to_string()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct LauncherInit {
    pub ready: bool,
    pub fetching: bool,
    pub syncing_bundles: bool,
    pub error: Option<String>,
    pub data_dir: String,
    pub snapshots: usize,
    pub needs_location: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AsyncStatus {
    #[default]
    Idle,
    Loading,
    Ready,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct SettingsState {
    pub settings: LauncherSettings,
    pub status: AsyncStatus,
    pub saving: bool,
    pub error: Option<String>,
}

/// Rendered inside the sign-in modal rather than as a toast the core reports it
/// as ordinary progress and has no opinion about where it is shown
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginProgress {
    pub label: String,
    pub current: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageScanProgress {
    pub label: String,
    pub current: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchBlock {
    Starting(i64),
    Running(i64),
}

impl LaunchBlock {
    #[must_use]
    pub fn cluster_id(self) -> i64 {
        match self {
            Self::Starting(id) | Self::Running(id) => id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameState {
    // Imports can write to the game folder shared by several versions.
    pub importing: bool,
    pub stages: HashMap<i64, LaunchStage>,
    pub error: Option<String>,
    crashes: Vec<Arc<oneclient_events::GameCrash>>,
    pub logs: HashMap<i64, Arc<Vec<Arc<str>>>>,
    /// Launches started from the UI but not yet answered by core which takes a few
    /// hundred ms every click in that window otherwise spawns its own game
    pending: HashSet<i64>,
    shared_syncs: HashMap<i64, Vec<DirTarget>>,
    update_checks: HashSet<i64>,
}

impl GameState {
    pub fn start_shared_sync(&mut self, cluster_id: i64, folders: Vec<DirTarget>) {
        self.shared_syncs.insert(cluster_id, folders);
    }

    pub fn end_shared_sync(&mut self, cluster_id: i64) {
        self.shared_syncs.remove(&cluster_id);
    }

    #[must_use]
    pub fn is_syncing_shared(&self, cluster_id: i64) -> bool {
        self.shared_syncs.contains_key(&cluster_id)
    }

    #[must_use]
    pub fn shared_sync_holding(&self, folder: &DirTarget) -> Option<i64> {
        self.shared_syncs
            .iter()
            .filter(|(_, folders)| folders.contains(folder))
            .map(|(cluster_id, _)| *cluster_id)
            .min()
    }

    #[must_use]
    pub fn stage(&self, cluster_id: i64) -> Option<LaunchStage> {
        self.stages.get(&cluster_id).copied()
    }

    #[must_use]
    pub fn current_crash(&self) -> Option<Arc<oneclient_events::GameCrash>> {
        self.crashes.first().cloned()
    }

    pub fn push_crash(&mut self, crash: oneclient_events::GameCrash) {
        self.clear_crash(crash.cluster_id);
        self.crashes.push(Arc::new(crash));
    }

    pub fn clear_crash(&mut self, cluster_id: i64) {
        self.crashes.retain(|crash| crash.cluster_id != cluster_id);
    }

    /// Returns false if a launch is already in flight the re-entrancy guard
    pub fn begin_launch(&mut self, cluster_id: i64) -> bool {
        if self.importing
            || self.block_for(cluster_id).is_some()
            || self.is_checking_updates(cluster_id)
        {
            return false;
        }
        self.pending.insert(cluster_id);
        true
    }

    pub fn begin_update_check(&mut self, cluster_id: i64) -> bool {
        if self.block_for(cluster_id).is_some() || self.any_update_check() {
            return false;
        }
        self.update_checks.insert(cluster_id)
    }

    pub fn finish_update_check(&mut self, cluster_id: i64) {
        self.update_checks.remove(&cluster_id);
    }

    #[must_use]
    pub fn any_update_check(&self) -> bool {
        !self.update_checks.is_empty()
    }

    #[must_use]
    pub fn is_checking_updates(&self, cluster_id: i64) -> bool {
        self.update_checks.contains(&cluster_id)
    }

    fn block_for(&self, cluster_id: i64) -> Option<LaunchBlock> {
        if self.is_running(cluster_id) {
            Some(LaunchBlock::Running(cluster_id))
        } else if self.is_active(cluster_id) || self.is_launch_pending(cluster_id) {
            Some(LaunchBlock::Starting(cluster_id))
        } else {
            None
        }
    }

    /// `shared` lists the other clusters that would share the launch's game dir
    /// empty for a dedicated cluster with parallel clusters allowed only those
    /// can be in the way
    #[must_use]
    pub fn launch_block(
        &self,
        cluster_id: i64,
        parallel: bool,
        shared: &[i64],
    ) -> Option<LaunchBlock> {
        if let Some(block) = self.block_for(cluster_id) {
            return Some(block);
        }

        self.stages
            .keys()
            .chain(self.pending.iter())
            .copied()
            .filter(|id| *id != cluster_id && (!parallel || shared.contains(id)))
            .find_map(|id| self.block_for(id))
    }

    pub fn finish_launch(&mut self, cluster_id: i64) {
        self.pending.remove(&cluster_id);
    }

    #[must_use]
    pub fn is_launch_pending(&self, cluster_id: i64) -> bool {
        self.pending.contains(&cluster_id)
    }

    /// Running, or anywhere between pressing Launch and that
    #[must_use]
    pub fn is_in_use(&self, cluster_id: i64) -> bool {
        self.block_for(cluster_id).is_some()
    }

    #[must_use]
    pub fn is_busy(&self, cluster_id: i64) -> bool {
        self.stage(cluster_id).is_some_and(LaunchStage::is_busy)
    }

    pub fn running_clusters(&self) -> impl Iterator<Item = i64> + '_ {
        self.stages
            .iter()
            .filter(|(_, stage)| **stage == LaunchStage::Running)
            .map(|(id, _)| *id)
    }

    #[must_use]
    pub fn is_running(&self, cluster_id: i64) -> bool {
        self.stage(cluster_id) == Some(LaunchStage::Running)
    }

    #[must_use]
    pub fn is_active(&self, cluster_id: i64) -> bool {
        matches!(self.stage(cluster_id), Some(s) if s != LaunchStage::Exited)
    }

    #[must_use]
    pub fn logs_for(&self, cluster_id: i64) -> Arc<Vec<Arc<str>>> {
        self.logs.get(&cluster_id).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::app::{FolderHolder, folder_in_use, launch_button_state, shared_dir_holder};
    use crate::view::onboarding::test_support::cluster;

    #[test]
    fn migration_direction_decides_source_and_target() {
        let mut prompt = ReleaseMigrationPrompt {
            home: cluster(1),
            direction: MigrationDirection::Into,
            inbound: vec![cluster(2), cluster(3)],
            outbound: vec![cluster(4)],
            picked_inbound: Some(3),
            picked_outbound: Some(99),
            plans: HashMap::new(),
            java: HashMap::new(),
            origin: PromptOrigin::Manual,
        };
        assert_eq!(prompt.pair(), Some((3, 1)));

        prompt.direction = MigrationDirection::From;
        assert_eq!(prompt.pair(), Some((1, 4)));

        prompt.outbound.clear();
        assert_eq!(prompt.pair(), None);
    }

    #[test]
    fn migration_opens_only_on_the_picked_partner() {
        use MigrationDirection::{From, Into};
        let inbound = [cluster(2)];
        let outbound = [cluster(3)];
        assert_eq!(opening_direction(&inbound, &outbound, From, Some(3)), Some(From));
        assert_eq!(opening_direction(&inbound, &outbound, From, Some(9)), None);
        assert_eq!(opening_direction(&inbound, &[], From, Some(3)), None);
        assert_eq!(opening_direction(&inbound, &[], From, None), Some(Into));
        assert_eq!(opening_direction(&[], &[], Into, None), None);
    }

    #[test]
    fn a_second_click_is_refused_before_core_answers() {
        let mut game = GameState::default();

        assert!(game.begin_launch(1));
        assert!(!game.begin_launch(1));
        assert!(game.begin_launch(2));
    }

    #[test]
    fn an_instance_is_in_use_from_the_press_until_the_game_exits() {
        let mut game = GameState::default();
        assert!(!game.is_in_use(1));
        assert!(game.begin_launch(1));
        assert!(game.is_in_use(1));
        game.finish_launch(1);
        for stage in [LaunchStage::Downloading, LaunchStage::Running] {
            game.stages.insert(1, stage);
            assert!(game.is_in_use(1));
        }
        game.stages.insert(1, LaunchStage::Exited);
        assert!(!game.is_in_use(1));
    }

    #[test]
    fn a_running_cluster_cannot_be_launched_again() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Running);

        assert!(!game.begin_launch(1));
    }

    #[test]
    fn the_claim_is_released_when_the_launch_settles() {
        let mut game = GameState::default();

        assert!(game.begin_launch(1));
        game.finish_launch(1);
        assert!(game.begin_launch(1));
    }

    #[test]
    fn an_update_check_and_a_launch_hold_each_other_off() {
        let mut game = GameState::default();

        assert!(game.begin_update_check(1));
        assert!(!game.begin_update_check(1));
        assert!(!game.begin_update_check(3));
        assert!(!game.begin_launch(1));
        assert!(game.begin_launch(2));
        game.finish_update_check(1);
        assert!(game.begin_launch(1));
        assert!(!game.begin_update_check(1));
    }

    #[test]
    fn a_shortcut_is_told_which_cluster_is_in_the_way() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Running);

        assert_eq!(
            game.launch_block(1, false, &[]),
            Some(LaunchBlock::Running(1))
        );
        assert_eq!(
            game.launch_block(2, false, &[]),
            Some(LaunchBlock::Running(1))
        );
        assert_eq!(game.launch_block(2, true, &[]), None);
    }

    #[test]
    fn parallel_clusters_still_hold_one_shared_game() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Running);

        // 2 shares the game dir with 1 and 3 has its own
        assert_eq!(
            game.launch_block(2, true, &[1]),
            Some(LaunchBlock::Running(1))
        );
        assert_eq!(game.launch_block(3, true, &[]), None);
        assert_eq!(
            game.launch_block(1, true, &[]),
            Some(LaunchBlock::Running(1))
        );
    }

    #[test]
    fn a_game_that_is_still_coming_up_still_blocks() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Downloading);

        assert_eq!(
            game.launch_block(1, false, &[]),
            Some(LaunchBlock::Starting(1))
        );
        assert_eq!(
            game.launch_block(2, false, &[]),
            Some(LaunchBlock::Starting(1))
        );
    }

    #[test]
    fn a_claim_with_no_stage_yet_blocks_too() {
        let mut game = GameState::default();
        game.begin_launch(1);

        assert_eq!(
            game.launch_block(1, false, &[]),
            Some(LaunchBlock::Starting(1))
        );
        assert_eq!(
            game.launch_block(2, false, &[]),
            Some(LaunchBlock::Starting(1))
        );
    }

    #[test]
    fn an_exited_game_is_out_of_the_way() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Exited);

        assert_eq!(game.launch_block(2, false, &[]), None);
        assert_eq!(game.launch_block(1, false, &[]), None);
    }

    #[test]
    fn the_button_disables_on_the_claim_alone() {
        let mut game = GameState::default();
        assert_eq!(
            launch_button_state(&game, 1, false, false),
            ("Launch", true)
        );

        game.begin_launch(1);
        assert_eq!(
            launch_button_state(&game, 1, false, false),
            ("Launching", false)
        );

        // Held past a failure which parks the stage at `Exited`
        game.stages.insert(1, LaunchStage::Exited);
        assert_eq!(
            launch_button_state(&game, 1, false, false),
            ("Launching", false)
        );

        game.finish_launch(1);
        assert_eq!(
            launch_button_state(&game, 1, false, false),
            ("Launch", true)
        );
    }

    #[test]
    fn a_queued_launch_says_it_is_waiting() {
        let mut game = GameState::default();
        game.stages.insert(1, LaunchStage::Waiting);

        assert_eq!(
            launch_button_state(&game, 1, false, false),
            ("Waiting", false)
        );
        assert!(game.is_busy(1));
    }

    #[test]
    fn a_taken_shared_dir_blocks_only_an_idle_cluster() {
        let mut game = GameState::default();
        assert_eq!(
            launch_button_state(&game, 1, false, true),
            ("Folder in use", false)
        );

        game.stages.insert(1, LaunchStage::Running);
        assert_eq!(
            launch_button_state(&game, 1, false, true),
            ("Running", false)
        );
    }

    #[test]
    fn a_startup_sync_says_what_the_button_is_waiting_for() {
        let game = GameState::default();
        assert_eq!(
            launch_button_state(&game, 1, true, false),
            ("Syncing", false)
        );

        let mut running = GameState::default();
        running.stages.insert(1, LaunchStage::Running);
        assert_eq!(
            launch_button_state(&running, 1, true, false),
            ("Running", false)
        );
    }

    fn crash(cluster_id: i64, title: &str) -> oneclient_events::GameCrash {
        oneclient_events::GameCrash {
            cluster_id,
            cluster_name: format!("Instance {cluster_id}"),
            title: title.to_string(),
            exit: String::new(),
            played_secs: 0,
            cause: None,
            suspects: Vec::new(),
            remedy: None,
            fixes: Vec::new(),
            excerpt: Vec::new(),
            game_dir: None,
            mod_issues: Vec::new(),
        }
    }

    #[test]
    fn crashes_from_parallel_clusters_queue_up_oldest_first() {
        let mut game = GameState::default();
        game.push_crash(crash(1, "first"));
        game.push_crash(crash(2, "second"));

        assert_eq!(game.current_crash().unwrap().title, "first");

        game.clear_crash(1);
        assert_eq!(game.current_crash().unwrap().title, "second");

        game.clear_crash(2);
        assert!(game.current_crash().is_none());
    }

    #[test]
    fn a_cluster_keeps_only_its_latest_crash() {
        let mut game = GameState::default();
        game.push_crash(crash(1, "old"));
        game.push_crash(crash(2, "other"));
        game.push_crash(crash(1, "new"));

        assert_eq!(game.current_crash().unwrap().title, "other");

        game.clear_crash(2);
        assert_eq!(game.current_crash().unwrap().title, "new");

        game.clear_crash(1);
        assert!(game.current_crash().is_none());
    }

    #[test]
    fn an_identical_package_request_is_only_started_once_until_it_finishes() {
        let mut installs = InstallState::default();
        let request = PackageInstallKey {
            cluster_id: 1,
            provider: ProviderId::Modrinth,
            project_id: "pack".into(),
            version_id: "one".into(),
            world: Some("first".into()),
        };
        let other_world = PackageInstallKey {
            world: Some("second".into()),
            ..request.clone()
        };
        assert!(installs.begin_package_request(&request));
        assert!(!installs.begin_package_request(&request));
        assert!(installs.begin_package_request(&other_world));
        installs.finish_package_request(&request);
        assert!(installs.is_installing(1, ProviderId::Modrinth, "pack"));
        installs.finish_package_request(&other_world);
        assert!(!installs.is_installing(1, ProviderId::Modrinth, "pack"));
        assert!(installs.begin_package_request(&request));
    }

    #[test]
    fn a_missing_mod_install_is_tracked_from_lookup_to_finish() {
        let mut installs = InstallState::default();
        assert_eq!(
            installs.missing_mod_install(1, "sodium"),
            MissingModInstall::Idle
        );

        installs.begin_missing_lookup(1, "sodium");
        assert_eq!(
            installs.missing_mod_install(1, "sodium"),
            MissingModInstall::Searching
        );

        installs.begin(1, ProviderId::Modrinth, "AANobbMI".to_string());
        installs.end_missing_lookup(1, "sodium", Some("AANobbMI".to_string()));
        assert_eq!(
            installs.missing_mod_install(1, "sodium"),
            MissingModInstall::Installing("AANobbMI".to_string())
        );

        installs.finish(1, ProviderId::Modrinth, "AANobbMI");
        assert_eq!(
            installs.missing_mod_install(1, "sodium"),
            MissingModInstall::Finished("AANobbMI".to_string())
        );
        assert_eq!(
            installs.missing_mod_install(2, "sodium"),
            MissingModInstall::Idle
        );
    }

    #[test]
    fn a_lookup_that_finds_nothing_goes_back_to_idle() {
        let mut installs = InstallState::default();
        installs.begin_missing_lookup(1, "yet_another_config_lib_v3");
        installs.end_missing_lookup(1, "yet_another_config_lib_v3", None);

        assert_eq!(
            installs.missing_mod_install(1, "yet_another_config_lib_v3"),
            MissingModInstall::Idle
        );
    }

    #[test]
    fn a_shared_sync_takes_the_shared_dir_but_not_a_dedicated_one() {
        let mut game = GameState::default();
        let shared = cluster(1);
        let dedicated = Cluster {
            kind: oneclient_db::models::ClusterKind::Vanilla,
            dir_target: DirTarget::Dedicated,
            ..cluster(2)
        };
        let elsewhere = Cluster {
            dir_target: DirTarget::Shared(Some("Friends".to_string())),
            ..cluster(4)
        };
        let clusters = [shared, dedicated, elsewhere];

        game.start_shared_sync(3, vec![DirTarget::Shared(None), DirTarget::Dedicated]);
        assert!(folder_in_use(&game, &clusters, 1).0);
        assert!(!folder_in_use(&game, &clusters, 2).0);
        assert!(!folder_in_use(&game, &clusters, 4).0);
        assert_eq!(
            launch_button_state(&game, 3, false, false),
            ("Syncing", false)
        );

        game.end_shared_sync(3);
        assert!(!folder_in_use(&game, &clusters, 1).0);
    }

    #[test]
    fn a_running_shared_cluster_is_named_as_the_folder_holder() {
        let mut game = GameState::default();
        let dedicated = Cluster {
            kind: oneclient_db::models::ClusterKind::Vanilla,
            dir_target: DirTarget::Dedicated,
            ..cluster(3)
        };
        let clusters = [cluster(1), cluster(2), dedicated];

        assert!(shared_dir_holder(&game, &clusters, 2).is_none());

        game.stages.insert(1, LaunchStage::Running);
        assert!(matches!(
            shared_dir_holder(&game, &clusters, 2),
            Some(FolderHolder::Game(c)) if c.id == 1
        ));
        assert!(folder_in_use(&game, &clusters, 2).0);
        assert!(shared_dir_holder(&game, &clusters, 1).is_none());
        assert!(shared_dir_holder(&game, &clusters, 3).is_none());

        game.stages.insert(1, LaunchStage::Exited);
        assert!(shared_dir_holder(&game, &clusters, 2).is_none());
        assert!(!folder_in_use(&game, &clusters, 2).0);

        game.start_shared_sync(1, vec![DirTarget::Shared(None)]);
        assert!(matches!(
            shared_dir_holder(&game, &clusters, 2),
            Some(FolderHolder::Sync(Some(c))) if c.id == 1
        ));
        assert!(folder_in_use(&game, &clusters, 2).0);
        assert!(folder_in_use(&game, &clusters, 2).1.is_some());
        assert!(shared_dir_holder(&game, &clusters, 3).is_none());

        game.end_shared_sync(1);
        game.start_shared_sync(9, vec![DirTarget::Shared(None)]);
        assert!(matches!(
            shared_dir_holder(&game, &clusters, 2),
            Some(FolderHolder::Sync(None))
        ));
        assert_eq!(folder_in_use(&game, &clusters, 2), (true, None));
        game.start_shared_sync(4, vec![DirTarget::Shared(None)]);
        assert_eq!(game.shared_sync_holding(&DirTarget::Shared(None)), Some(4));
        game.end_shared_sync(4);
        game.end_shared_sync(9);
        assert!(!folder_in_use(&game, &clusters, 2).0);

        game.start_shared_sync(2, vec![DirTarget::Shared(None)]);
        assert_eq!(folder_in_use(&game, &clusters, 2), (true, None));
        game.end_shared_sync(2);

        game.stages.insert(1, LaunchStage::Downloading);
        let launching = folder_in_use(&game, &clusters, 2).1;
        game.stages.insert(1, LaunchStage::Running);
        assert_ne!(launching, folder_in_use(&game, &clusters, 2).1);

        game.pending.insert(2);
        assert_eq!(folder_in_use(&game, &clusters, 2), (true, None));
    }
}
