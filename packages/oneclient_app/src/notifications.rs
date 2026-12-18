use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use oneclient_content::modpacks::{BlockedFile, ModpackSummary, UnlistedMod};
use oneclient_content::packages::ProviderId;
use oneclient_core::BrowserPackageUpdate;
use oneclient_core::UnpublishedFile;
use oneclient_core::clusters::{FlaggedModpack, FlaggedPackMod, ModpackSource};
use oneclient_db::models::{ClusterId, OptionalModStatus};
use oneclient_events::{
    Answer, Choice, Event, GroupedProgressEvent, Level, Notification, ProgressEvent, PromptRequest,
    TaskCategory, TaskPhase,
};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::components::IconType;
use crate::i18n::{t, tf};
use crate::transfer::{TransferMeter, TransferStats};

pub const MESSAGE_TOAST_TTL: Duration = Duration::from_secs(5);
const MAX_UNDOS_PER_CLUSTER: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct NotificationAction {
    pub label: String,
    pub kind: NotificationActionKind,
}

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Debug, PartialEq)]
pub enum NotificationActionKind {
    /// A list so a batch sync stays a single "View changes" action not one button per cluster
    OpenClusterUpdate(Vec<ClusterUpdateSummary>),
    /// Routed through the link confirm popup rather than opened straight away
    OpenUrl(String),
    OpenChat(Option<i32>),
    /// Takes back exactly what one install added, once
    UndoInstall(crate::install::InstallUndo),
}

/// Carries core updates whole not a display projection the modal's Update button
/// hands one straight back to the apply path
#[derive(Clone, Debug, PartialEq)]
pub struct PackageUpdateGroup {
    pub cluster_id: ClusterId,
    pub cluster_name: String,
    pub packages: Vec<BrowserPackageUpdate>,
}

pub type OptionalModRef = (String, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionalModsOutcome {
    Launch,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClusterUpdateItem {
    pub provider: ProviderId,
    pub github_hosted: bool,
    pub project_id: Option<String>,
    /// Used when the meta cache has no entry (file name / package id)
    pub fallback: String,
    pub offer: Option<OptionalModRef>,
    pub status: Option<OptionalModStatus>,
}

impl ClusterUpdateItem {
    pub fn from_name(name: impl Into<String>) -> Self {
        Self {
            provider: ProviderId::Local,
            github_hosted: false,
            project_id: None,
            fallback: name.into(),
            offer: None,
            status: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModpackConfirm {
    pub notices: Vec<String>,
    pub pack_name: String,
    pub version: String,
    pub instance_name: String,
    pub mc_version: String,
    pub loader: String,
    pub source: String,
    pub summary: ModpackSummary,
    pub import: Option<ModpackImportView>,
    pub flagged: Option<FlaggedModpack>,
    pub unlisted: Vec<UnlistedMod>,
    pub mods_unchecked: bool,
    pub mods_unconfirmed: usize,
    pub shared: Option<SharedPreview>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UnpublishedImport {
    pub instances: Vec<UnpublishedInstance>,
    pub others: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UnpublishedInstance {
    pub name: String,
    pub game: String,
    pub mods: Vec<UnpublishedFile>,
    pub unconfirmed: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SharedPreview {
    pub code: String,
    pub files: Vec<SharedPreviewFile>,
    pub settings: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SharedPreviewFile {
    pub name: String,
    pub source: &'static str,
    pub verified: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlaggedChoice {
    #[default]
    Skip,
    Keep,
    Replace(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModpackImportView {
    pub cluster_name: String,
    pub previous_version: Option<String>,
    pub existing: Option<ExistingPackView>,
    pub notes: Vec<(String, bool)>,
    pub flagged: Vec<FlaggedPackMod>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExistingPackView {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockedTarget {
    Cluster {
        cluster_id: ClusterId,
        bundle_name: String,
    },
    Pack(PackRetry),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PackRetry {
    Install(ModpackSource),
    Import(ClusterId, ModpackSource),
    Update(ClusterId, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockedDownloads {
    pub target: BlockedTarget,
    pub cluster_name: String,
    pub files: Vec<BlockedFile>,
    pub added: HashSet<String>,
    pub open_when_done: bool,
}

impl BlockedDownloads {
    pub fn is_added(&self, file: &BlockedFile) -> bool {
        self.added.contains(&file.sha1)
    }

    pub fn remaining(&self) -> Vec<BlockedFile> {
        self.files
            .iter()
            .filter(|file| !self.is_added(file))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BundleChoices {
    pub cluster_name: String,
    pub bundles: Vec<(String, String)>,
    pub held: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionalModsGroup {
    pub cluster_id: ClusterId,
    pub cluster_name: String,
    pub mods: Vec<ClusterUpdateItem>,
}

impl OptionalModsGroup {
    pub fn from_summary(summary: &ClusterUpdateSummary) -> Option<Self> {
        if summary.optional.is_empty() {
            return None;
        }
        Some(Self {
            cluster_id: summary.cluster_id,
            cluster_name: summary.cluster_name.clone(),
            mods: summary.optional.clone(),
        })
    }

    pub fn offers(&self) -> impl Iterator<Item = (ClusterId, OptionalModRef)> + '_ {
        self.mods.iter().filter_map(move |item| {
            item.offer
                .clone()
                .map(|reference| (self.cluster_id, reference))
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClusterUpdateSummary {
    pub cluster_id: ClusterId,
    pub cluster_name: String,
    pub updated: Vec<ClusterUpdateItem>,
    pub added: Vec<ClusterUpdateItem>,
    pub optional: Vec<ClusterUpdateItem>,
    pub removed: Vec<ClusterUpdateItem>,
}

impl ClusterUpdateSummary {
    pub fn total(&self) -> usize {
        self.updated.len() + self.added.len() + self.removed.len()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxEntry {
    pub level: Level,
    pub id: u64,
    pub title: String,
    pub body: String,
    pub icon: Option<IconType>,
    pub progress: Option<(u64, u64)>,
    pub is_loading: bool,
    pub read: bool,
    pub created_at: Instant,
    pub actions: Vec<NotificationAction>,
    pub tasks: Vec<TaskView>,
    /// Bytes/sec and seconds remaining for grouped downloads
    pub transfer: Option<TransferStats>,
    /// Toast-only notices still render as a toast but are never kept in the
    /// notification center: they are dropped from the inbox when dismissed or
    /// when their toast expires
    pub toast_only: bool,
}

/// One aggregate row per [`TaskCategory`] (all libraries collapse into one "Libraries" row)
#[derive(Clone, Debug, PartialEq)]
pub struct TaskView {
    pub label: String,
    pub phase: &'static str,
    pub current: u64,
    pub total: u64,
    pub done_count: u64,
    pub total_count: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotificationSpec {
    pub title: String,
    pub body: String,
    pub level: Level,
    pub icon: Option<IconType>,
    pub progress: Option<(u64, u64)>,
    pub actions: Vec<NotificationAction>,
    pub toast_only: bool,
}

impl InboxEntry {
    pub fn dismissable(&self) -> bool {
        !self.is_loading
    }

    pub fn click_dismissable(&self) -> bool {
        self.dismissable() && self.actions.is_empty()
    }

    fn offers_any_undo(&self) -> bool {
        self.actions
            .iter()
            .any(|action| matches!(action.kind, NotificationActionKind::UndoInstall(_)))
    }

    pub(crate) fn offers_undo(&self, undo: &crate::install::InstallUndo) -> bool {
        self.actions.iter().any(
            |action| matches!(&action.kind, NotificationActionKind::UndoInstall(u) if u == undo),
        )
    }
}

#[derive(Clone, Debug)]
pub struct ActiveToast {
    #[allow(dead_code)]
    pub toast_id: u64,
    pub entry_id: u64,
}

#[derive(Debug)]
pub struct PendingPrompt {
    pub title: String,
    pub question: String,
    pub choices: Vec<Choice>,
    pub dismiss: Option<String>,
    /// Taken when answered so a second answer cannot fire the oneshot twice
    pub reply_tx: Option<oneshot::Sender<Option<Answer>>>,
}

/// The Java crate has no i18n, so its legacy macOS warning is recognised by
/// choice id and rewritten here
fn localize_legacy_macos_prompt(request: &mut PromptRequest) {
    use oneclient_java::{
        LEGACY_MACOS_CHOICE_DOWNGRADE, LEGACY_MACOS_CHOICE_KEEP, LEGACY_MACOS_MAX_MAJOR,
    };

    if !request
        .choices
        .iter()
        .any(|c| c.id == LEGACY_MACOS_CHOICE_KEEP)
    {
        return;
    }
    let newest = LEGACY_MACOS_MAX_MAJOR;
    let can_downgrade = request
        .choices
        .iter()
        .any(|c| c.id == LEGACY_MACOS_CHOICE_DOWNGRADE);

    request.title = t("oneclient.java.legacy_macos.title").to_string();
    request.body = if can_downgrade {
        tf(
            "oneclient.java.legacy_macos.body_downgrade",
            &[&(newest + 1), &newest],
        )
    } else {
        tf("oneclient.java.legacy_macos.body", &[&(newest + 1)])
    };
    for choice in &mut request.choices {
        if choice.id == LEGACY_MACOS_CHOICE_DOWNGRADE {
            choice.label = tf("oneclient.java.legacy_macos.downgrade", &[&newest]);
        } else if choice.id == LEGACY_MACOS_CHOICE_KEEP {
            choice.label = t("oneclient.java.legacy_macos.keep").to_string();
        }
    }
    request.dismiss = Some(t("oneclient.common.cancel").to_string());
}

#[derive(Clone, Debug)]
pub struct PendingPromptView {
    pub title: String,
    pub question: String,
    pub choices: Vec<Choice>,
    pub dismiss: Option<String>,
}

impl PendingPromptView {
    /// Lets a specialised overlay recognise a prompt without the event layer naming it
    pub fn has_choice(&self, id: &str) -> bool {
        self.choices.iter().any(|choice| choice.id == id)
    }

    pub fn choice(&self, id: &str) -> Option<&Choice> {
        self.choices.iter().find(|choice| choice.id == id)
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ToastDismissTimer {
    pub toast_id: u64,
    pub entry_id: u64,
    pub after: Duration,
}

#[derive(Clone, Debug)]
pub struct ClusterUpdateReview {
    pub(crate) summaries: Vec<ClusterUpdateSummary>,
    pub(crate) from_toast: bool,
    pub(crate) generation: u64,
}

#[derive(Clone, Debug, Default)]
pub struct NotificationSnapshot {
    pub inbox: Vec<InboxEntry>,
    pub center_open: bool,
    pub pending_prompt: Option<PendingPromptView>,
    pub cluster_update: Option<ClusterUpdateReview>,
    pub optional_mods: Option<Vec<OptionalModsGroup>>,
    pub bundle_choices: Option<BundleChoices>,
    pub package_updates: Option<Vec<PackageUpdateGroup>>,
    pub blocked_downloads: Option<BlockedDownloads>,
    pub open_cluster: Option<ClusterId>,
    pub modpack_confirm: Option<ModpackConfirm>,
    pub unpublished_import: Option<UnpublishedImport>,
    pub active_toast_entry_ids: Vec<u64>,
}

impl NotificationSnapshot {
    pub fn unread_count(&self) -> usize {
        NotificationState::unread_count(&self.inbox)
    }
}

#[derive(Default)]
pub struct NotificationState {
    next_id: u64,
    active_toasts: Vec<ActiveToast>,
    progress_entries: HashMap<Uuid, u64>,
    grouped_entries: HashMap<Uuid, u64>,
    grouped_tasks: HashMap<Uuid, GroupedTasks>,
    pending_timers: Vec<ToastDismissTimer>,
    cluster_update: Option<ClusterUpdateReview>,
    optional_mods: Option<Vec<OptionalModsGroup>>,
    bundle_choices: Option<BundleChoices>,
    package_updates: Option<Vec<PackageUpdateGroup>>,
    blocked_downloads: Option<BlockedDownloads>,
    blocked_queue: VecDeque<BlockedDownloads>,
    open_cluster: Option<ClusterId>,
    modpack_confirm: Option<ModpackConfirm>,
    unpublished_import: Option<UnpublishedImport>,
    /// Resumes the launch that opened the update modal
    /// Held here not by the launch task
    /// because every way the modal can end goes through this state
    package_updates_done: Option<oneshot::Sender<Vec<BrowserPackageUpdate>>>,
    optional_mods_done: Option<oneshot::Sender<OptionalModsOutcome>>,
    bundle_choices_done: Option<oneshot::Sender<Option<HashSet<String>>>>,
}

const CATEGORY_ORDER: [TaskCategory; 7] = [
    TaskCategory::Java,
    TaskCategory::Client,
    TaskCategory::Libraries,
    TaskCategory::Natives,
    TaskCategory::Assets,
    TaskCategory::Metadata,
    TaskCategory::Packages,
];

struct ChildRec {
    category: TaskCategory,
    label: String,
    phase: &'static str,
    current: u64,
    total: u64,
}

#[derive(Default)]
struct GroupedTasks {
    title: String,
    children: HashMap<Uuid, ChildRec>,
    done_units: HashMap<TaskCategory, u64>,
    done_count: HashMap<TaskCategory, u64>,
    seen_count: HashMap<TaskCategory, u64>,
    /// Expected counts/bytes announced up-front so totals don't climb mid-download
    reserved_count: HashMap<TaskCategory, u64>,
    reserved_units: HashMap<TaskCategory, u64>,
    meter: TransferMeter,
    last_done: Option<String>,
}

impl GroupedTasks {
    fn task_list(&self) -> Vec<TaskView> {
        CATEGORY_ORDER
            .iter()
            .filter_map(|&cat| {
                let seen_count = self.seen_count.get(&cat).copied().unwrap_or(0);
                let reserved_count = self.reserved_count.get(&cat).copied().unwrap_or(0);
                let total_count = seen_count.max(reserved_count);
                if total_count == 0 {
                    return None;
                }
                let done_units = self.done_units.get(&cat).copied().unwrap_or(0);
                let done_count = self.done_count.get(&cat).copied().unwrap_or(0);
                let reserved_units = self.reserved_units.get(&cat).copied().unwrap_or(0);

                let live: Vec<&ChildRec> = self
                    .children
                    .values()
                    .filter(|c| c.category == cat)
                    .collect();
                let live_current: u64 = live.iter().map(|c| c.current.min(c.total)).sum();
                let live_total: u64 = live.iter().map(|c| c.total).sum();

                let phase = live
                    .iter()
                    .map(|c| c.phase)
                    .find(|p| *p != "Downloading")
                    .unwrap_or("Downloading");

                Some(TaskView {
                    label: cat.label().to_string(),
                    phase,
                    current: done_units + live_current,
                    // Reserved total keeps the denominator stable while children are still added
                    total: reserved_units.max(done_units + live_total),
                    done_count,
                    total_count,
                })
            })
            .collect()
    }

    fn active_body(&self) -> Option<String> {
        let exporting = TaskPhase::Exporting.label();
        let importing = TaskPhase::Importing.label();
        let downloads: Vec<&ChildRec> = self
            .children
            .values()
            .filter(|c| c.phase != exporting && c.phase != importing)
            .collect();

        if !downloads.is_empty() {
            let minecraft = downloads.iter().any(|child| child.category.is_minecraft());
            let active: Vec<&ChildRec> = downloads
                .iter()
                .copied()
                .filter(|child| child.category.is_minecraft() == minecraft)
                .collect();
            let downloading = TaskPhase::Downloading.label();
            let phase = active
                .iter()
                .map(|child| child.phase)
                .find(|phase| *phase != downloading);
            if phase.is_none()
                && let Some(lead) = active.iter().max_by_key(|child| child.total)
            {
                let count = |counts: &HashMap<TaskCategory, u64>, cat| {
                    counts.get(cat).copied().unwrap_or(0)
                };
                let remaining: u64 = CATEGORY_ORDER
                    .iter()
                    .filter(|cat| cat.is_minecraft() == minecraft)
                    .map(|cat| {
                        count(&self.seen_count, cat)
                            .max(count(&self.reserved_count, cat))
                            .saturating_sub(count(&self.done_count, cat))
                    })
                    .sum();
                let more = remaining.saturating_sub(1);
                return Some(if more == 0 {
                    tf("oneclient.notifications.downloading", &[&lead.label])
                } else {
                    tf(
                        "oneclient.notifications.downloading_more",
                        &[&lead.label, &more],
                    )
                });
            }
            let phase = phase.unwrap_or(downloading);
            return Some(if minecraft {
                tf("oneclient.notifications.phase.minecraft", &[&phase])
            } else {
                tf("oneclient.notifications.phase.packages", &[&phase])
            });
        }
        if let Some(stage) = self.children.values().find(|c| c.phase == importing) {
            return Some(stage.label.clone());
        }
        if self.children.values().any(|c| c.phase == exporting) {
            return Some(t("oneclient.notifications.exporting_instance").to_string());
        }
        self.last_done
            .as_ref()
            .map(|label| tf("oneclient.notifications.downloaded", &[label]))
    }
}

impl NotificationState {
    pub fn snapshot(
        &self,
        inbox: &[InboxEntry],
        center_open: bool,
        pending_prompt: Option<PendingPromptView>,
    ) -> NotificationSnapshot {
        NotificationSnapshot {
            inbox: inbox.to_vec(),
            center_open,
            pending_prompt,
            cluster_update: self.cluster_update.clone(),
            optional_mods: self.optional_mods.clone(),
            bundle_choices: self.bundle_choices.clone(),
            package_updates: self.package_updates.clone(),
            blocked_downloads: self.blocked_downloads.clone(),
            open_cluster: self.open_cluster,
            modpack_confirm: self.modpack_confirm.clone(),
            unpublished_import: self.unpublished_import.clone(),
            active_toast_entry_ids: self.active_toasts.iter().map(|t| t.entry_id).collect(),
        }
    }

    #[must_use]
    pub fn active_toast_entry_ids(&self) -> Vec<u64> {
        self.active_toasts.iter().map(|t| t.entry_id).collect()
    }

    pub fn open_cluster_update(&mut self, summaries: Vec<ClusterUpdateSummary>, from_toast: bool) {
        if summaries.is_empty() {
            return;
        }
        let generation = self
            .cluster_update
            .as_ref()
            .map_or(0, |review| review.generation.wrapping_add(1));
        self.cluster_update = Some(ClusterUpdateReview {
            summaries,
            from_toast,
            generation,
        });
    }

    pub fn close_cluster_update(&mut self) {
        self.cluster_update = None;
    }

    pub fn open_optional_mods(
        &mut self,
        groups: Vec<OptionalModsGroup>,
        done: Option<oneshot::Sender<OptionalModsOutcome>>,
    ) {
        let groups: Vec<OptionalModsGroup> = groups
            .into_iter()
            .filter(|group| !group.mods.is_empty())
            .collect();

        if groups.is_empty() {
            if let Some(done) = done {
                let _ = done.send(OptionalModsOutcome::Launch);
            }
            return;
        }

        self.finish_optional_mods(OptionalModsOutcome::Launch);
        self.optional_mods = Some(groups);
        self.optional_mods_done = done;
    }

    pub fn open_blocked_downloads(&mut self, blocked: BlockedDownloads) {
        if blocked.files.is_empty() {
            return;
        }
        match &self.blocked_downloads {
            Some(open) if open.target != blocked.target => {
                self.blocked_queue.push_back(blocked);
            }
            _ => self.blocked_downloads = Some(blocked),
        }
    }

    pub fn open_modpack_confirm(&mut self, confirm: ModpackConfirm) {
        self.modpack_confirm = Some(confirm);
    }

    pub fn close_modpack_confirm(&mut self) {
        self.modpack_confirm = None;
    }

    pub fn open_unpublished_import(
        &mut self,
        mut instances: Vec<UnpublishedInstance>,
        others: usize,
    ) {
        match &mut self.unpublished_import {
            Some(open) => {
                open.instances.append(&mut instances);
                open.others += others;
            }
            None => self.unpublished_import = Some(UnpublishedImport { instances, others }),
        }
    }

    pub fn close_unpublished_import(&mut self) {
        self.unpublished_import = None;
    }

    pub fn request_open_cluster(&mut self, cluster_id: ClusterId) {
        self.open_cluster = Some(cluster_id);
    }

    pub fn take_open_cluster(&mut self) -> Option<ClusterId> {
        self.open_cluster.take()
    }

    pub fn take_blocked_downloads(&mut self) -> Option<BlockedDownloads> {
        let closed = self.blocked_downloads.take();
        self.blocked_downloads = self.blocked_queue.pop_front();
        closed
    }

    pub fn take_blocked_downloads_for(&mut self, target: &BlockedTarget) -> bool {
        if self
            .blocked_downloads
            .as_ref()
            .is_none_or(|open| open.target != *target)
        {
            return false;
        }
        self.take_blocked_downloads();
        true
    }

    pub fn resolve_blocked_downloads(&mut self, target: &BlockedTarget, sha1s: &[String]) {
        if let Some(blocked) = self
            .blocked_downloads
            .as_mut()
            .filter(|blocked| blocked.target == *target)
        {
            blocked.added.extend(sha1s.iter().cloned());
        }
    }

    pub fn open_bundle_choices(
        &mut self,
        choices: BundleChoices,
        done: oneshot::Sender<Option<HashSet<String>>>,
    ) {
        self.finish_bundle_choices(None);
        self.bundle_choices = Some(choices);
        self.bundle_choices_done = Some(done);
    }

    pub fn finish_bundle_choices(&mut self, chosen: Option<HashSet<String>>) {
        self.bundle_choices = None;
        if let Some(done) = self.bundle_choices_done.take() {
            let _ = done.send(chosen);
        }
    }

    pub fn hide_optional_mods(&mut self) {
        self.optional_mods = None;
    }

    pub fn finish_optional_mods(&mut self, outcome: OptionalModsOutcome) {
        self.optional_mods = None;
        if let Some(done) = self.optional_mods_done.take() {
            let _ = done.send(outcome);
        }
    }

    pub fn open_package_updates(
        &mut self,
        groups: Vec<PackageUpdateGroup>,
        done: Option<oneshot::Sender<Vec<BrowserPackageUpdate>>>,
    ) {
        let groups: Vec<PackageUpdateGroup> = groups
            .into_iter()
            .filter(|group| !group.packages.is_empty())
            .collect();

        if groups.is_empty() {
            if let Some(done) = done {
                let _ = done.send(Vec::new());
            }
            return;
        }

        // A second modal would strand the first launch so release the old continuation first
        self.finish_package_updates(Vec::new());
        self.package_updates = Some(groups);
        self.package_updates_done = done;
    }

    pub fn close_package_updates(&mut self) {
        self.finish_package_updates(Vec::new());
    }

    /// The launch applies these itself so the game starts on the versions the
    /// player just picked rather than racing them
    pub fn proceed_package_updates(&mut self, chosen: Vec<BrowserPackageUpdate>) {
        self.finish_package_updates(chosen);
    }

    /// Applying and skipping are both answers either drops the row and can close the modal
    pub fn resolve_package_update(&mut self, cluster_id: ClusterId, hash: &str) {
        let Some(groups) = self.package_updates.as_mut() else {
            return;
        };

        for group in groups.iter_mut() {
            if group.cluster_id == cluster_id {
                group.packages.retain(|p| p.hash != hash);
            }
        }
        groups.retain(|group| !group.packages.is_empty());

        if groups.is_empty() {
            self.finish_package_updates(Vec::new());
        }
    }

    /// Safe to call when nothing is open so every exit path can call it unconditionally
    fn finish_package_updates(&mut self, chosen: Vec<BrowserPackageUpdate>) {
        self.package_updates = None;
        if let Some(done) = self.package_updates_done.take() {
            // A send failure means the launch task is gone nothing left to resume
            let _ = done.send(chosen);
        }
    }

    pub fn unread_count(inbox: &[InboxEntry]) -> usize {
        inbox
            .iter()
            .filter(|entry| !entry.read && !entry.toast_only)
            .count()
    }

    /// Deliberately does not snapshot this runs tens of thousands of times per download
    /// and each snapshot deep-clones the inbox
    /// Callers snapshot once after draining
    pub fn dispatch(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        event: Event,
    ) -> (Vec<ToastDismissTimer>, Option<PendingPrompt>) {
        self.pending_timers.clear();

        match event {
            Event::Notification(Notification::Message(message)) => {
                let actions = message
                    .link
                    .map(|url| NotificationAction {
                        label: t("oneclient.notifications.open_link").to_string(),
                        kind: NotificationActionKind::OpenUrl(url),
                    })
                    .into_iter()
                    .collect();
                self.push_custom(
                    inbox,
                    NotificationSpec {
                        title: message.title,
                        body: message.body,
                        level: message.level,
                        icon: None,
                        progress: None,
                        actions,
                        toast_only: false,
                    },
                );
            }
            Event::Chat(_) => {}

            Event::Progress(ProgressEvent::Update { id, .. })
                if id == oneclient_auth::MICROSOFT_LOGIN_PROGRESS => {}
            Event::Progress(ProgressEvent::Update { id, .. })
                if id == oneclient_core::storage::STORAGE_SCAN_PROGRESS => {}
            Event::Progress(ProgressEvent::Update {
                id,
                label,
                current,
                total,
            }) => {
                self.handle_progress(inbox, id, label, current, total);
            }
            Event::Progress(ProgressEvent::Complete {
                id,
                title,
                body,
                level,
            }) => {
                self.handle_progress_complete(inbox, id, title, body, level);
            }
            Event::Progress(ProgressEvent::Grouped(event)) => {
                self.handle_grouped_progress(inbox, event);
            }
            // Handled directly by the runtime loop they never become inbox entries
            Event::Signal(_) | Event::Game(_) => {}
            Event::Notification(Notification::Prompt(mut request)) => {
                localize_legacy_macos_prompt(&mut request);
                let pending_prompt = Some(PendingPrompt {
                    title: request.title,
                    question: request.body,
                    choices: request.choices,
                    dismiss: request.dismiss,
                    reply_tx: Some(request.reply),
                });
                let timers = std::mem::take(&mut self.pending_timers);
                return (timers, pending_prompt);
            }
        }

        let timers = std::mem::take(&mut self.pending_timers);
        (timers, None)
    }

    pub fn toggle_center(&mut self, inbox: &mut Vec<InboxEntry>, center_open: bool) -> bool {
        let next = !center_open;
        if next {
            let ids: Vec<u64> = inbox
                .iter()
                .filter(|e| e.toast_only && e.dismissable())
                .map(|e| e.id)
                .collect();
            for id in ids {
                self.forget_entry(inbox, id);
            }
            self.active_toasts.clear();
            self.pending_timers.clear();
        }
        next
    }

    pub fn clear_inbox(&mut self, inbox: &mut Vec<InboxEntry>) {
        let ids: Vec<u64> = inbox
            .iter()
            .filter(|e| e.dismissable())
            .map(|e| e.id)
            .collect();
        for id in ids {
            self.forget_entry(inbox, id);
        }
    }

    pub fn clear_chat_notices(&mut self, inbox: &mut Vec<InboxEntry>) {
        let ids: Vec<u64> = inbox
            .iter()
            .filter(|entry| {
                entry
                    .actions
                    .iter()
                    .any(|action| matches!(action.kind, NotificationActionKind::OpenChat(_)))
            })
            .map(|entry| entry.id)
            .collect();
        for id in ids {
            self.forget_entry(inbox, id);
        }
    }

    pub fn dismiss_toast(&mut self, inbox: &mut Vec<InboxEntry>, entry_id: u64) {
        let Some(pos) = self
            .active_toasts
            .iter()
            .position(|t| t.entry_id == entry_id)
        else {
            return;
        };
        let entry = inbox.iter().find(|e| e.id == entry_id);
        if entry.is_some_and(|e| !e.dismissable()) {
            return;
        }
        let has_progress = entry.is_some_and(|e| e.progress.is_some());
        // Closing the toast leaves an install's Undo in the notification center
        let keeps_undo = entry.is_some_and(|e| !e.toast_only && e.offers_any_undo());
        self.active_toasts.remove(pos);
        if (!has_progress && !keeps_undo) || entry.is_some_and(|e| e.toast_only) {
            self.forget_entry(inbox, entry_id);
        }
    }

    /// An undo underway takes its toasts off screen. Notification-center entries stay
    /// so Undo remains available if this attempt fails, while transient `toast_only`
    /// retry errors are dropped from the inbox instead of stranding hidden entries.
    pub fn hide_undo_toasts(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        undo: &crate::install::InstallUndo,
    ) {
        let mut toast_only_ids = Vec::new();
        let mut center_ids = HashSet::new();
        for entry in inbox.iter().filter(|entry| entry.offers_undo(undo)) {
            if entry.toast_only {
                toast_only_ids.push(entry.id);
            } else {
                center_ids.insert(entry.id);
            }
        }
        self.active_toasts
            .retain(|toast| !center_ids.contains(&toast.entry_id));
        for id in toast_only_ids {
            self.forget_entry(inbox, id);
        }
    }

    /// An undo that ran is spent: every entry offering it goes, toast and center alike
    pub fn consume_undo(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        undo: &crate::install::InstallUndo,
    ) {
        self.consume_undos_where(inbox, |candidate| candidate == undo);
    }

    pub fn consume_cluster_undos(&mut self, inbox: &mut Vec<InboxEntry>, cluster_id: i64) {
        self.consume_undos_where(inbox, |undo| undo.cluster_id == cluster_id);
    }

    pub fn trim_cluster_undos(&mut self, inbox: &mut Vec<InboxEntry>, cluster_id: i64) {
        let mut ids: Vec<u64> = inbox
            .iter()
            .filter(|entry| {
                entry.actions.iter().any(
                    |action| matches!(&action.kind, NotificationActionKind::UndoInstall(undo) if undo.cluster_id == cluster_id),
                )
            })
            .map(|entry| entry.id)
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        for id in ids.into_iter().skip(MAX_UNDOS_PER_CLUSTER) {
            self.forget_entry(inbox, id);
        }
    }

    fn consume_undos_where(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        matches_undo: impl Fn(&crate::install::InstallUndo) -> bool,
    ) {
        let ids: Vec<u64> = inbox
            .iter()
            .filter(|entry| {
                entry.actions.iter().any(
                    |action| matches!(&action.kind, NotificationActionKind::UndoInstall(undo) if matches_undo(undo)),
                )
            })
            .map(|entry| entry.id)
            .collect();
        for id in ids {
            self.forget_entry(inbox, id);
        }
    }

    #[allow(dead_code)]
    pub fn dismiss_toast_timer(&mut self, _inbox: &[InboxEntry], toast_id: u64, _entry_id: u64) {
        self.active_toasts
            .retain(|toast| toast.toast_id != toast_id);
    }

    pub fn expire_toast(&mut self, inbox: &mut Vec<InboxEntry>, entry_id: u64) {
        self.active_toasts
            .retain(|toast| toast.entry_id != entry_id);
        if inbox
            .iter()
            .find(|e| e.id == entry_id)
            .is_some_and(|e| e.toast_only)
        {
            self.forget_entry(inbox, entry_id);
        }
    }

    pub fn mark_read(&mut self, inbox: &mut [InboxEntry], entry_id: u64) {
        if let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) {
            entry.read = true;
        }
    }

    fn mark_unread(&self, inbox: &mut [InboxEntry], entry_id: u64) {
        if let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) {
            entry.read = false;
        }
    }

    pub fn dismiss_notification(&mut self, inbox: &mut Vec<InboxEntry>, entry_id: u64) {
        if inbox
            .iter()
            .find(|e| e.id == entry_id)
            .is_some_and(|e| e.dismissable())
        {
            self.forget_entry(inbox, entry_id);
        }
    }

    fn forget_entry(&mut self, inbox: &mut Vec<InboxEntry>, entry_id: u64) {
        inbox.retain(|e| e.id != entry_id);
        self.active_toasts.retain(|t| t.entry_id != entry_id);
        self.progress_entries.retain(|_, &mut v| v != entry_id);
        self.grouped_entries.retain(|_, &mut v| v != entry_id);
    }

    fn push_inbox(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        title: String,
        body: String,
        level: Level,
        progress: Option<(u64, u64)>,
        is_loading: bool,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        inbox.insert(
            0,
            InboxEntry {
                id,
                title,
                body,
                level,
                icon: None,
                progress,
                is_loading,
                read: false,
                created_at: Instant::now(),
                actions: Vec::new(),
                tasks: Vec::new(),
                transfer: None,
                toast_only: false,
            },
        );
        id
    }

    pub fn push_custom(&mut self, inbox: &mut Vec<InboxEntry>, spec: NotificationSpec) -> u64 {
        let NotificationSpec {
            title,
            body,
            level,
            icon,
            progress,
            actions,
            toast_only,
        } = spec;

        let is_loading = progress.is_some_and(|(current, total)| total == 0 || current < total);

        let id = self.next_id;
        self.next_id += 1;
        inbox.insert(
            0,
            InboxEntry {
                id,
                title,
                body,
                level,
                icon,
                progress: progress.map(|(current, total)| (current, total.max(1))),
                is_loading,
                read: false,
                created_at: Instant::now(),
                actions,
                tasks: Vec::new(),
                transfer: None,
                toast_only,
            },
        );

        if progress.is_some() {
            self.ensure_progress_toast(id);
        } else {
            self.push_ephemeral_toast(id, MESSAGE_TOAST_TTL);
        }

        id
    }

    fn update_inbox_entry(
        &self,
        inbox: &mut [InboxEntry],
        entry_id: u64,
        title: impl Into<String>,
        body: impl Into<String>,
        progress: Option<(u64, u64)>,
        is_loading: bool,
    ) {
        if let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) {
            entry.title = title.into();
            entry.body = body.into();
            entry.progress = progress;
            entry.is_loading = is_loading;
        }
    }

    fn push_ephemeral_toast(&mut self, entry_id: u64, ttl: Duration) {
        let toast_id = self.next_id;
        self.next_id += 1;
        self.active_toasts.push(ActiveToast { toast_id, entry_id });
        self.pending_timers.push(ToastDismissTimer {
            toast_id,
            entry_id,
            after: ttl,
        });
    }

    fn ensure_progress_toast(&mut self, entry_id: u64) {
        if self
            .active_toasts
            .iter()
            .any(|toast| toast.entry_id == entry_id)
        {
            return;
        }

        let toast_id = self.next_id;
        self.next_id += 1;
        self.active_toasts.push(ActiveToast { toast_id, entry_id });
    }

    fn handle_progress(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        id: Uuid,
        label: String,
        current: u64,
        total: u64,
    ) {
        let done = total > 0 && current >= total;
        let body = progress_body(&label, current, total);
        let progress = Some((current, total.max(1)));

        let entry_id = if let Some(&entry_id) = self.progress_entries.get(&id) {
            entry_id
        } else {
            let entry_id = self.push_inbox(
                inbox,
                label.clone(),
                body.clone(),
                Level::Info,
                progress,
                !done,
            );
            self.progress_entries.insert(id, entry_id);
            entry_id
        };

        self.update_inbox_entry(inbox, entry_id, label, body, progress, !done);
        self.ensure_progress_toast(entry_id);

        // The id->entry mapping is kept even once `done` so a later `ProgressComplete`
        // can convert this same card into its finished state
    }

    /// Converts the in-flight card in place so an operation and its "done" notice stay one
    /// notification falls back to a fresh message if the entry was dismissed mid-flight
    fn handle_progress_complete(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        id: Uuid,
        title: String,
        body: String,
        level: Level,
    ) {
        if let Some(entry_id) = self.progress_entries.remove(&id) {
            self.update_inbox_entry(inbox, entry_id, title, body, None, false);
            if let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) {
                entry.level = level;
            }
            // Progress ticks leave a hovered card read but its outcome is news
            self.mark_unread(inbox, entry_id);
            self.ensure_progress_toast(entry_id);
        } else {
            let entry_id = self.push_inbox(inbox, title, body, level, None, false);
            self.push_ephemeral_toast(entry_id, MESSAGE_TOAST_TTL);
        }
    }

    fn handle_grouped_progress(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        event: GroupedProgressEvent,
    ) {
        match event {
            GroupedProgressEvent::Start { session_id, title } => {
                let entry_id = self.push_inbox(
                    inbox,
                    title.clone(),
                    t("oneclient.notifications.preparing").to_string(),
                    Level::Info,
                    None,
                    true,
                );
                self.grouped_entries.insert(session_id, entry_id);
                self.grouped_tasks.insert(
                    session_id,
                    GroupedTasks {
                        title,
                        ..Default::default()
                    },
                );
            }
            GroupedProgressEvent::Expect {
                session_id,
                category,
                count,
                total,
            } => {
                if let Some(group) = self.grouped_tasks.get_mut(&session_id) {
                    *group.reserved_count.entry(category).or_default() += count;
                    *group.reserved_units.entry(category).or_default() += total;
                }
                self.refresh_grouped_entry(inbox, session_id);
                if let Some(&entry_id) = self.grouped_entries.get(&session_id) {
                    self.ensure_progress_toast(entry_id);
                }
            }
            GroupedProgressEvent::AddChild {
                session_id,
                child_id,
                label,
                total,
                category,
            } => {
                if let Some(group) = self.grouped_tasks.get_mut(&session_id) {
                    group.children.insert(
                        child_id,
                        ChildRec {
                            category,
                            label,
                            phase: "Downloading",
                            current: 0,
                            total: total.max(1),
                        },
                    );
                    *group.seen_count.entry(category).or_default() += 1;
                }
                self.refresh_grouped_entry(inbox, session_id);
                if let Some(&entry_id) = self.grouped_entries.get(&session_id) {
                    self.ensure_progress_toast(entry_id);
                }
            }
            GroupedProgressEvent::UpdateChild {
                session_id,
                child_id,
                current,
                total,
            } => {
                if let Some(group) = self.grouped_tasks.get_mut(&session_id)
                    && let Some(task) = group.children.get_mut(&child_id)
                {
                    task.current = current;
                    task.total = total.max(1);
                }
                self.refresh_grouped_entry(inbox, session_id);
            }
            GroupedProgressEvent::SetChildPhase {
                session_id,
                child_id,
                phase,
            } => {
                if let Some(group) = self.grouped_tasks.get_mut(&session_id)
                    && let Some(task) = group.children.get_mut(&child_id)
                {
                    task.phase = phase.label();
                }
                self.refresh_grouped_entry(inbox, session_id);
            }
            GroupedProgressEvent::FinishChild {
                session_id,
                child_id,
            } => {
                if let Some(group) = self.grouped_tasks.get_mut(&session_id)
                    && let Some(task) = group.children.remove(&child_id)
                {
                    *group.done_units.entry(task.category).or_default() += task.total;
                    *group.done_count.entry(task.category).or_default() += 1;
                    if task.phase == TaskPhase::Downloading.label() {
                        group.last_done = Some(task.label);
                    }
                }
                self.refresh_grouped_entry(inbox, session_id);
            }
            GroupedProgressEvent::Abort { session_id } => {
                self.grouped_tasks.remove(&session_id);
                if let Some(entry_id) = self.grouped_entries.remove(&session_id) {
                    self.forget_entry(inbox, entry_id);
                }
            }
            GroupedProgressEvent::End { session_id } => {
                self.grouped_tasks.remove(&session_id);
                if let Some(entry_id) = self.grouped_entries.remove(&session_id) {
                    let had_progress = inbox
                        .iter()
                        .find(|e| e.id == entry_id)
                        .is_some_and(|e| e.progress.is_some());
                    if !had_progress {
                        self.forget_entry(inbox, entry_id);
                    } else if let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) {
                        entry.body = t("oneclient.notifications.complete").to_string();
                        entry.progress = Some((1, 1));
                        entry.is_loading = false;
                        entry.read = false;
                        entry.tasks = Vec::new();
                        entry.transfer = None;
                    }
                }
            }
        }
    }

    /// Reuses the same inbox id so a progress card morphs into its result instead of
    /// becoming a second entry
    /// `spec: None` forgets the entry entirely
    pub fn finish_grouped_as_actions(
        &mut self,
        inbox: &mut Vec<InboxEntry>,
        session_id: Uuid,
        spec: Option<NotificationSpec>,
    ) {
        self.grouped_tasks.remove(&session_id);
        let entry_id = self.grouped_entries.remove(&session_id);

        let Some(spec) = spec else {
            if let Some(entry_id) = entry_id {
                self.forget_entry(inbox, entry_id);
            }
            return;
        };

        let NotificationSpec {
            title,
            body,
            level,
            icon,
            progress: _,
            actions,
            toast_only,
        } = spec;

        match entry_id.and_then(|id| inbox.iter_mut().find(|e| e.id == id)) {
            Some(entry) => {
                entry.title = title;
                entry.body = body;
                entry.level = level;
                entry.icon = icon;
                entry.progress = None;
                entry.is_loading = false;
                entry.read = false;
                entry.created_at = Instant::now();
                entry.actions = actions;
                entry.tasks = Vec::new();
                entry.transfer = None;
                entry.toast_only = toast_only;
                // Keeping it in `active_toasts` lets the loop arm a dismiss timer
                // now that the entry is no longer loading
                self.ensure_progress_toast(entry.id);
            }
            None => {
                self.push_custom(
                    inbox,
                    NotificationSpec {
                        title,
                        body,
                        level,
                        icon,
                        progress: None,
                        actions,
                        toast_only,
                    },
                );
            }
        }
    }

    fn refresh_grouped_entry(&mut self, inbox: &mut [InboxEntry], session_id: Uuid) {
        let Some(&entry_id) = self.grouped_entries.get(&session_id) else {
            return;
        };
        let Some(group) = self.grouped_tasks.get_mut(&session_id) else {
            return;
        };

        let tasks = group.task_list();
        let body = group
            .active_body()
            .unwrap_or_else(|| t("oneclient.notifications.preparing").to_string());
        let title = group.title.clone();

        let completed: u64 = tasks.iter().map(|t| t.current.min(t.total)).sum();
        let total: u64 = tasks.iter().map(|t| t.total).sum::<u64>().max(1);

        // Below 1 B/s the estimate is noise
        let transfer = group
            .meter
            .sample(completed, total)
            .filter(|stats| stats.speed_bps >= 1.0);

        let Some(entry) = inbox.iter_mut().find(|e| e.id == entry_id) else {
            return;
        };
        entry.title = title;
        entry.body = body;
        entry.progress = Some((completed, total));
        entry.is_loading = true;
        entry.tasks = tasks;
        entry.transfer = transfer;
    }
}

fn progress_body(label: &str, current: u64, total: u64) -> String {
    if total == 0 {
        return label.to_string();
    }

    let percent = ((current as f64 / total as f64) * 100.0).round() as u64;
    format!("{label} - {percent}%")
}

#[cfg(test)]
mod grouped_download_name_tests {
    use super::*;

    fn child(label: &str, total: u64) -> ChildRec {
        ChildRec {
            category: TaskCategory::Packages,
            label: label.into(),
            phase: TaskPhase::Downloading.label(),
            current: 0,
            total,
        }
    }

    #[test]
    fn the_body_names_what_is_being_downloaded() {
        let mut group = GroupedTasks::default();
        group
            .children
            .insert(Uuid::new_v4(), child("Sodium 0.5.8", 100));
        assert_eq!(
            group.active_body().as_deref(),
            Some("Downloading Sodium 0.5.8")
        );

        group.children.insert(Uuid::new_v4(), child("Lithium", 40));
        group.seen_count.insert(TaskCategory::Packages, 2);
        assert_eq!(
            group.active_body().as_deref(),
            Some("Downloading Sodium 0.5.8 and 1 more")
        );

        group.reserved_count.insert(TaskCategory::Packages, 10);
        group.done_count.insert(TaskCategory::Packages, 3);
        assert_eq!(
            group.active_body().as_deref(),
            Some("Downloading Sodium 0.5.8 and 6 more")
        );
    }

    #[test]
    fn the_body_says_what_finished_once_the_downloads_drain() {
        let mut group = GroupedTasks::default();
        group.last_done = Some("Sodium 0.5.8".into());
        assert_eq!(
            group.active_body().as_deref(),
            Some("Downloaded Sodium 0.5.8")
        );

        group.children.insert(Uuid::new_v4(), child("Lithium", 40));
        assert_eq!(group.active_body().as_deref(), Some("Downloading Lithium"));
    }
}

#[cfg(test)]
mod message_link_tests {
    use super::*;

    fn message(link: Option<&str>) -> Event {
        Event::Notification(Notification::Message(oneclient_events::Message {
            title: "Update available".into(),
            body: String::new(),
            level: Level::Info,
            link: link.map(Into::into),
        }))
    }

    #[test]
    fn a_link_becomes_a_single_open_link_action() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();

        state.dispatch(&mut inbox, message(Some("https://polyfrost.org")));

        let kinds: Vec<_> = inbox[0].actions.iter().map(|a| a.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![NotificationActionKind::OpenUrl(
                "https://polyfrost.org".into()
            )]
        );
    }

    #[test]
    fn no_link_keeps_the_plain_message_toast() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();

        state.dispatch(&mut inbox, message(None));

        assert!(inbox[0].actions.is_empty());
    }
}

#[cfg(test)]
mod package_update_tests {
    use super::*;
    use oneclient_common::domain::ProviderId;

    fn update(hash: &str) -> BrowserPackageUpdate {
        BrowserPackageUpdate {
            cluster_id: 1,
            hash: hash.into(),
            provider: ProviderId::Modrinth,
            project_id: "sodium".into(),
            installed_version_id: "v1".into(),
            installed_version_name: "1.0".into(),
            latest_version_id: "v2".into(),
            latest_version_name: "2.0".into(),
            display_name: "Sodium".into(),
            skipped: false,
        }
    }

    fn group(hashes: &[&str]) -> PackageUpdateGroup {
        PackageUpdateGroup {
            cluster_id: 1,
            cluster_name: "Test".into(),
            packages: hashes.iter().map(|hash| update(hash)).collect(),
        }
    }

    #[test]
    fn the_launch_resumes_once_every_row_is_answered() {
        let mut state = NotificationState::default();
        let (done, mut wait) = oneshot::channel();
        state.open_package_updates(vec![group(&["a", "b"])], Some(done));

        state.resolve_package_update(1, "a");
        assert!(
            wait.try_recv().is_err(),
            "a launch must wait while rows are still unanswered"
        );

        state.resolve_package_update(1, "b");
        assert!(
            wait.try_recv().is_ok(),
            "the last answer releases the launch"
        );
        assert!(state.package_updates.is_none());
    }

    #[test]
    fn dismissing_the_modal_still_releases_the_launch() {
        let mut state = NotificationState::default();
        let (done, mut wait) = oneshot::channel();
        state.open_package_updates(vec![group(&["a"])], Some(done));

        state.close_package_updates();

        assert!(
            wait.try_recv().is_ok(),
            "\"Not now\" declines the updates, not the launch"
        );
    }

    #[test]
    fn nothing_to_show_releases_the_launch_immediately() {
        let mut state = NotificationState::default();
        let (done, mut wait) = oneshot::channel();

        state.open_package_updates(vec![group(&[])], Some(done));

        assert!(
            wait.try_recv().is_ok(),
            "a modal that never opens cannot be answered"
        );
        assert!(state.package_updates.is_none());
    }

    #[test]
    fn a_second_modal_does_not_strand_the_first_launch() {
        let mut state = NotificationState::default();
        let (first, mut first_wait) = oneshot::channel();
        let (second, mut second_wait) = oneshot::channel();

        state.open_package_updates(vec![group(&["a"])], Some(first));
        state.open_package_updates(vec![group(&["b"])], Some(second));

        assert!(
            first_wait.try_recv().is_ok(),
            "the replaced launch is let go"
        );
        assert!(second_wait.try_recv().is_err(), "the new one still waits");
    }

    #[test]
    fn resolving_an_unknown_package_is_a_no_op() {
        let mut state = NotificationState::default();
        let (done, mut wait) = oneshot::channel();
        state.open_package_updates(vec![group(&["a"])], Some(done));

        state.resolve_package_update(1, "not-here");
        state.resolve_package_update(99, "a");

        assert!(wait.try_recv().is_err());
        assert!(state.package_updates.is_some());
    }

    fn cluster(cluster_id: ClusterId) -> BlockedTarget {
        BlockedTarget::Cluster {
            cluster_id,
            bundle_name: oneclient_content::modpacks::MODPACK_BUNDLE_NAME.into(),
        }
    }

    #[test]
    fn only_one_scan_claims_a_found_pack_download() {
        let pack = BlockedTarget::Pack(PackRetry::Install(ModpackSource::Provider {
            provider: ProviderId::CurseForge,
            project_id: "1".into(),
            version_id: "2".into(),
        }));
        let mut state = NotificationState::default();
        state.open_blocked_downloads(BlockedDownloads {
            target: pack.clone(),
            cluster_name: "Pack".into(),
            files: vec![blocked_file("aa")],
            added: HashSet::new(),
            open_when_done: false,
        });

        assert!(!state.take_blocked_downloads_for(&cluster(1)));
        assert!(state.take_blocked_downloads_for(&pack));
        assert!(!state.take_blocked_downloads_for(&pack));
    }

    fn blocked_file(sha1: &str) -> BlockedFile {
        BlockedFile {
            project_id: "1".into(),
            version_id: "2".into(),
            project_name: sha1.into(),
            file_name: format!("{sha1}.jar"),
            path: format!("mods/{sha1}.jar"),
            sha1: sha1.into(),
            size: 1,
            content_type: oneclient_content::packages::ContentType::Mod,
            page_url: None,
        }
    }

    #[test]
    fn manual_downloads_for_a_second_instance_wait_their_turn() {
        let mut state = NotificationState::default();
        for (cluster_id, sha1) in [(1, "aa"), (2, "bb")] {
            state.open_blocked_downloads(BlockedDownloads {
                target: cluster(cluster_id),
                cluster_name: "Pack".into(),
                files: vec![blocked_file(sha1)],
                added: HashSet::new(),
                open_when_done: false,
            });
        }

        assert_eq!(state.take_blocked_downloads().unwrap().target, cluster(1));
        assert_eq!(state.take_blocked_downloads().unwrap().target, cluster(2));
        assert!(state.take_blocked_downloads().is_none());
    }

    #[test]
    fn a_found_manual_download_stays_listed_as_added() {
        let mut state = NotificationState::default();
        state.open_blocked_downloads(BlockedDownloads {
            target: cluster(7),
            cluster_name: "Pack".into(),
            files: vec![blocked_file("aa"), blocked_file("bb")],
            added: HashSet::new(),
            open_when_done: true,
        });

        state.resolve_blocked_downloads(&cluster(8), &["aa".to_string()]);
        state.resolve_blocked_downloads(&cluster(7), &["aa".to_string()]);

        let blocked = state.take_blocked_downloads().unwrap();
        assert_eq!(blocked.files.len(), 2);
        assert!(blocked.is_added(&blocked.files[0]));
        assert!(!blocked.is_added(&blocked.files[1]));
        assert_eq!(
            blocked
                .remaining()
                .iter()
                .map(|file| file.sha1.as_str())
                .collect::<Vec<_>>(),
            vec!["bb"]
        );
    }

    fn spec(title: &str) -> NotificationSpec {
        NotificationSpec {
            title: title.to_string(),
            body: String::new(),
            level: Level::Info,
            icon: None,
            progress: None,
            actions: Vec::new(),
            toast_only: false,
        }
    }

    fn toast_only(title: &str) -> NotificationSpec {
        NotificationSpec {
            toast_only: true,
            ..spec(title)
        }
    }

    #[test]
    fn a_hovered_download_stays_read_until_it_finishes() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let id = Uuid::new_v4();

        state.handle_progress(&mut inbox, id, "Downloading".into(), 1, 10);
        let entry_id = inbox[0].id;
        state.mark_read(&mut inbox, entry_id);

        state.handle_progress(&mut inbox, id, "Downloading".into(), 5, 10);
        assert_eq!(
            NotificationState::unread_count(&inbox),
            0,
            "progress ticks must not undo the hover"
        );

        state.handle_progress_complete(&mut inbox, id, "Done".into(), String::new(), Level::Info);
        assert_eq!(
            NotificationState::unread_count(&inbox),
            1,
            "the finished result is new again"
        );
    }

    #[test]
    fn a_failed_task_finishes_as_an_error() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let id = Uuid::new_v4();

        state.handle_progress(&mut inbox, id, "Syncing".into(), 1, 4);
        state.handle_progress_complete(
            &mut inbox,
            id,
            "Failed".into(),
            String::new(),
            Level::Error,
        );

        assert_eq!(inbox.len(), 1, "the progress card turns into the result");
        assert_eq!(inbox[0].level, Level::Error);
    }

    #[test]
    fn a_normal_notice_survives_its_toast_expiring() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();

        let id = state.push_custom(&mut inbox, spec("kept"));
        state.expire_toast(&mut inbox, id);

        assert!(
            inbox.iter().any(|e| e.id == id),
            "the inbox entry must stay"
        );
    }

    #[test]
    fn a_toast_only_notice_is_dropped_when_its_toast_expires() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();

        let id = state.push_custom(&mut inbox, toast_only("gone"));
        state.expire_toast(&mut inbox, id);

        assert!(
            inbox.iter().all(|e| e.id != id),
            "a toast-only notice must not linger in the inbox"
        );
    }

    fn undo_spec(undo: &crate::install::InstallUndo) -> NotificationSpec {
        NotificationSpec {
            actions: vec![NotificationAction {
                label: "Undo".into(),
                kind: NotificationActionKind::UndoInstall(undo.clone()),
            }],
            ..spec("Installed")
        }
    }

    #[test]
    fn only_the_newest_undos_of_an_instance_stay() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let other = state.push_custom(
            &mut inbox,
            undo_spec(&crate::install::InstallUndo::new(2, Vec::new())),
        );
        let ids: Vec<u64> = (0..MAX_UNDOS_PER_CLUSTER + 2)
            .map(|_| {
                state.push_custom(
                    &mut inbox,
                    undo_spec(&crate::install::InstallUndo::new(1, Vec::new())),
                )
            })
            .collect();
        state.trim_cluster_undos(&mut inbox, 1);

        let kept: Vec<u64> = inbox
            .iter()
            .map(|e| e.id)
            .filter(|id| ids.contains(id))
            .collect();
        assert_eq!(kept.len(), MAX_UNDOS_PER_CLUSTER);
        assert!(kept.iter().all(|id| *id >= ids[2]));
        assert!(inbox.iter().any(|e| e.id == other));
    }

    #[test]
    fn an_install_keeps_its_undo_in_the_center_after_the_toast_goes() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let undo = crate::install::InstallUndo::new(3, Vec::new());

        let expired = state.push_custom(&mut inbox, undo_spec(&undo));
        state.expire_toast(&mut inbox, expired);
        let dismissed = state.push_custom(&mut inbox, undo_spec(&undo));
        state.dismiss_toast(&mut inbox, dismissed);

        assert!(inbox.iter().any(|e| e.id == expired));
        assert!(inbox.iter().any(|e| e.id == dismissed));
        assert!(state.active_toast_entry_ids().is_empty());
    }

    #[test]
    fn a_running_undo_hides_its_toast_and_a_successful_one_is_consumed() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let undo = crate::install::InstallUndo::new(3, Vec::new());
        let other = crate::install::InstallUndo::new(3, Vec::new());

        let id = state.push_custom(&mut inbox, undo_spec(&undo));
        let kept = state.push_custom(&mut inbox, undo_spec(&other));
        let mut retry_spec = undo_spec(&undo);
        retry_spec.toast_only = true;
        let retry_id = state.push_custom(&mut inbox, retry_spec);
        state.hide_undo_toasts(&mut inbox, &undo);
        assert_eq!(state.active_toast_entry_ids(), vec![kept]);
        assert!(
            inbox.iter().any(|e| e.id == id),
            "a failed attempt can still be retried from the center"
        );
        assert!(
            inbox.iter().all(|e| e.id != retry_id),
            "transient toast_only retry errors should not remain stranded in inbox"
        );

        state.consume_undo(&mut inbox, &undo);
        assert!(inbox.iter().all(|e| e.id != id));
        assert!(
            inbox.iter().any(|e| e.id == kept),
            "only that install's undo is spent"
        );
    }

    #[test]
    fn a_toast_only_notice_is_dropped_when_its_toast_is_dismissed() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();

        let id = state.push_custom(&mut inbox, toast_only("gone"));
        state.dismiss_toast(&mut inbox, id);

        assert!(
            inbox.iter().all(|e| e.id != id),
            "a toast-only notice must not linger in the inbox"
        );
    }

    #[test]
    fn deleting_an_instance_consumes_only_its_undos() {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let deleted = crate::install::InstallUndo::new(3, Vec::new());
        let other = crate::install::InstallUndo::new(4, Vec::new());
        let original = state.push_custom(&mut inbox, undo_spec(&deleted));
        let retry = state.push_custom(&mut inbox, undo_spec(&deleted));
        let kept = state.push_custom(&mut inbox, undo_spec(&other));
        let regular = state.push_custom(&mut inbox, spec("Regular notice"));

        state.consume_cluster_undos(&mut inbox, 3);

        for id in [original, retry] {
            assert!(!inbox.iter().any(|entry| entry.id == id));
            assert!(!state.active_toast_entry_ids().contains(&id));
        }
        for id in [kept, regular] {
            assert!(inbox.iter().any(|entry| entry.id == id));
            assert!(state.active_toast_entry_ids().contains(&id));
        }
    }
}

#[cfg(test)]
mod grouped_body_tests {
    use super::*;

    fn group(phases: &[&'static str]) -> GroupedTasks {
        let mut group = GroupedTasks::default();
        for (index, phase) in phases.iter().enumerate() {
            group.children.insert(
                Uuid::new_v4(),
                ChildRec {
                    category: TaskCategory::Packages,
                    label: format!("item {index}"),
                    phase,
                    current: 0,
                    total: 1,
                },
            );
        }
        group
    }

    #[test]
    fn an_export_reads_as_an_export() {
        let exporting = TaskPhase::Exporting.label();
        assert_eq!(
            group(&[exporting]).active_body().as_deref(),
            Some("Exporting Instance")
        );
        assert_eq!(
            group(&[exporting, "Downloading"]).active_body().as_deref(),
            Some("Downloading item 1")
        );
        assert_eq!(group(&[]).active_body(), None);
    }

    #[test]
    fn an_import_shows_the_stage_it_is_in() {
        let importing = TaskPhase::Importing.label();
        assert_eq!(group(&[importing]).active_body().as_deref(), Some("item 0"));
        assert_eq!(
            group(&[importing, "Downloading"]).active_body().as_deref(),
            Some("Downloading item 1")
        );
    }
}

#[cfg(test)]
mod grouped_abort_tests {
    use super::*;

    fn run(finish: GroupedProgressEvent) -> Vec<InboxEntry> {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let session_id = match &finish {
            GroupedProgressEvent::End { session_id }
            | GroupedProgressEvent::Abort { session_id } => *session_id,
            _ => unreachable!(),
        };
        state.handle_grouped_progress(
            &mut inbox,
            GroupedProgressEvent::Start {
                session_id,
                title: "Exporting".into(),
            },
        );
        state.handle_grouped_progress(
            &mut inbox,
            GroupedProgressEvent::AddChild {
                session_id,
                child_id: Uuid::new_v4(),
                label: "pack".into(),
                total: 10,
                category: TaskCategory::Packages,
            },
        );
        state.handle_grouped_progress(&mut inbox, finish);
        inbox
    }

    #[test]
    fn a_failed_task_does_not_end_on_complete() {
        let ended = run(GroupedProgressEvent::End {
            session_id: Uuid::new_v4(),
        });
        assert!(ended.iter().any(|entry| entry.body == "Complete"));

        let aborted = run(GroupedProgressEvent::Abort {
            session_id: Uuid::new_v4(),
        });
        assert!(aborted.iter().all(|entry| entry.body != "Complete"));
        assert!(aborted.is_empty());
    }
}
