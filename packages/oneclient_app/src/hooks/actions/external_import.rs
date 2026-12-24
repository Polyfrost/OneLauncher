use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use freya::prelude::spawn_global;
use oneclient_common::domain::ProviderId;
use oneclient_content::ContentError;
use oneclient_content::modpacks::{MODPACK_BUNDLE_NAME, SHARE_EXTENSION, detect_format};
use oneclient_content::packages::PackageError;
use oneclient_core::busy::{claim_import, import_running, modpack_job_idle, set_import_running};
use oneclient_core::clusters::ModpackSource;
use oneclient_core::clusters::features::{self, BundleSelection};
use oneclient_core::{
    ExternalImportReport, ExternalInstance, ImportChoices, InstanceArchive, InstanceKey,
    UnpublishedCheck, UnpublishedFile, alternative_version_id, discard_instance_archive,
    find_unpublished_mods, import_external_instance, instance_mods_stamp, is_instance_archive,
    open_instance_archive,
};
use oneclient_events::{GroupedProgressSession, TaskCategory, TaskPhase};

use super::Actions;
use crate::i18n::{t, tf};
use crate::launcher::{self, off_ui};
use crate::notifications::{BlockedDownloads, BlockedTarget, UnpublishedInstance};

const MAX_LISTED: usize = 3;

type ReviewedInstance = (ExternalInstance, Option<(u64, Vec<UnpublishedFile>)>);

static QUEUE: Mutex<Option<Vec<ExternalImportJob>>> = Mutex::new(None);

fn queue() -> MutexGuard<'static, Option<Vec<ExternalImportJob>>> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Admission {
    Start(Vec<ExternalImportJob>),
    Queued,
    Busy(Vec<ExternalImportJob>),
}

fn admit(jobs: Vec<ExternalImportJob>) -> Admission {
    let mut queue = queue();
    match queue.as_mut() {
        Some(pending) => {
            pending.extend(jobs);
            Admission::Queued
        }
        None => {
            if claim_import().is_err() {
                return Admission::Busy(jobs);
            }
            *queue = Some(Vec::new());
            Admission::Start(jobs)
        }
    }
}

fn next_batch() -> Option<Vec<ExternalImportJob>> {
    let mut queue = queue();
    let pending = queue.as_mut()?;
    if pending.is_empty() {
        *queue = None;
        set_import_running(false);
        return None;
    }
    Some(std::mem::take(pending))
}

type HeldImport = (ExternalImportJob, Option<Vec<String>>);

static CONFIRMING: Mutex<Vec<HeldImport>> = Mutex::new(Vec::new());

fn confirming() -> MutexGuard<'static, Vec<HeldImport>> {
    CONFIRMING.lock().unwrap_or_else(PoisonError::into_inner)
}

static WAITING_FOR_INSTALL: Mutex<Vec<ExternalImportJob>> = Mutex::new(Vec::new());

pub(super) fn take_waiting() -> Vec<ExternalImportJob> {
    std::mem::take(
        &mut *WAITING_FOR_INSTALL
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    )
}

fn queued_count() -> usize {
    queue().as_ref().map_or(0, Vec::len)
}

struct RunningImport {
    actions: Actions,
    workdirs: HashSet<PathBuf>,
    finished: bool,
}

impl RunningImport {
    fn hold(&mut self, jobs: &[ExternalImportJob]) {
        self.workdirs
            .extend(jobs.iter().filter_map(|job| job.workdir.clone()));
    }
}

impl Drop for RunningImport {
    fn drop(&mut self) {
        self.actions.set_importing(false);
        if self.finished {
            return;
        }
        let dropped = {
            let mut queue = queue();
            let dropped = queue.take();
            if dropped.is_some() {
                set_import_running(false);
            }
            dropped.unwrap_or_default()
        };
        self.hold(&dropped);
        discard_workdir_set(std::mem::take(&mut self.workdirs));
        self.actions
            .notify(t("oneclient.actions.external_import.stopped.title"))
            .body(t("oneclient.actions.external_import.stopped.body"))
            .error()
            .send();
        self.actions.resume_imports();
    }
}

#[derive(Debug, Clone)]
pub struct ExternalImportJob {
    pub instance: ExternalInstance,
    pub choices: ImportChoices,
    pub alternatives: Vec<AlternativePick>,
    pub workdir: Option<PathBuf>,
    /// OneClient's features to turn on once it is in, for an instance of
    /// its own
    pub features: Option<BundleSelection>,
    pub reviewed: Option<(u64, Vec<UnpublishedFile>)>,
}

#[derive(Debug, Clone)]
pub struct AlternativePick {
    pub provider: ProviderId,
    pub project_id: String,
    pub name: String,
}

fn should_review_mods(choices: &ImportChoices) -> bool {
    choices.into_cluster.is_none() && choices.parts.contains(oneclient_core::Part::Mods)
}

impl ExternalImportJob {
    pub fn as_is(instance: ExternalInstance) -> Self {
        Self {
            instance,
            choices: ImportChoices::default(),
            alternatives: Vec::new(),
            workdir: None,
            features: None,
            reviewed: None,
        }
    }

    fn from_archive(archive: InstanceArchive) -> Vec<Self> {
        let InstanceArchive { instances, workdir } = archive;
        instances
            .into_iter()
            .map(|instance| {
                let mut job = Self::as_is(instance);
                job.choices.move_files = true;
                job.features = Some(BundleSelection::Defaults);
                job.workdir = Some(workdir.clone());
                job
            })
            .collect()
    }
}

/// Turns OneClient's features on for a freshly imported instance. Bundles
/// the player picked by name keep going through the path that records
/// their choices
async fn enable_features(
    actions: &Actions,
    state: &std::sync::Arc<oneclient_core::LauncherState>,
    report: &ExternalImportReport,
    selection: BundleSelection,
    batch: (usize, usize),
) {
    match selection {
        BundleSelection::Picked(bundles) => {
            crate::hooks::take_bundles(
                actions,
                state,
                report.cluster_id,
                &report.cluster_name,
                Some(batch),
                &bundles,
            )
            .await;
        }
        BundleSelection::Defaults => {
            let cluster_id = report.cluster_id;
            let title = crate::hooks::setting_up_title(&report.cluster_name, Some(batch));
            let outcome = off_ui({
                let state = state.clone();
                async move {
                    if matches!(
                        features::cluster_support(&state, cluster_id).await,
                        Ok(features::FeatureSupport::Unsupported(_))
                    ) {
                        return Ok(());
                    }
                    let progress = GroupedProgressSession::start(&state.services.events, title);
                    let result = features::enable_with_progress(
                        &state,
                        cluster_id,
                        BundleSelection::Defaults,
                        &progress,
                    )
                    .await;
                    progress.finish();
                    result
                }
            })
            .await;
            if let Err(err) = outcome {
                tracing::warn!(cluster_id, error = %err, "could not turn on OneClient features for the imported instance");
                actions
                    .notify(tf(
                        "oneclient.actions.external_import.features_failed",
                        &[&report.cluster_name],
                    ))
                    .body(err.to_string())
                    .error()
                    .send();
            }
        }
    }
}

fn discard_workdir_set(workdirs: HashSet<PathBuf>) {
    if workdirs.is_empty() {
        return;
    }
    spawn_global(async move {
        off_ui(async move {
            for workdir in workdirs {
                discard_instance_archive(&workdir).await;
            }
        })
        .await;
    });
}

impl Actions {
    pub(super) fn set_importing(&self, importing: bool) {
        self.station
            .clone()
            .write_channel(super::AppChannel::Game)
            .game
            .importing = importing;
    }

    pub fn import_external_instances(&self, jobs: Vec<ExternalImportJob>) {
        if jobs.is_empty() {
            return;
        }

        // No launch may take a destination's folder while the check runs
        self.set_importing(true);
        let upcoming = UpcomingImport::new();
        let actions = self.clone();
        spawn_global(async move {
            let _upcoming = upcoming;
            let mut held = HeldForCheck {
                actions: actions.clone(),
                jobs: Some(jobs),
            };
            let Ok(state) = launcher::state() else {
                actions.set_importing(import_running());
                actions.start_external_imports(held.jobs.take().unwrap_or_default());
                return;
            };
            let to_check: Vec<(ReviewedInstance, HashSet<String>)> = held
                .jobs
                .iter()
                .flatten()
                .filter(|job| should_review_mods(&job.choices))
                .map(|job| {
                    let reviewed = (job.instance.clone(), job.reviewed.clone());
                    (reviewed, job.choices.skip.clone())
                })
                .collect();
            let found = off_ui(async move {
                let mut session = None;
                let mut found = Vec::new();
                for ((instance, reviewed), skip) in to_check {
                    let mut check = match reviewed {
                        Some((stamp, mods)) if instance_mods_stamp(&instance).await == stamp => {
                            UnpublishedCheck {
                                mods,
                                unconfirmed: 0,
                            }
                        }
                        _ => {
                            session.get_or_insert_with(|| {
                                GroupedProgressSession::start(
                                    &state.services.events,
                                    t("oneclient.actions.external_import.checking"),
                                )
                            });
                            find_unpublished_mods(&state, &instance, &skip).await
                        }
                    };
                    // Mods the player already chose to leave out aren't asked about again
                    check
                        .mods
                        .retain(|file| !skip.contains(&polyio::normalize_hash(&file.hash)));
                    if !check.mods.is_empty() || check.unconfirmed > 0 {
                        found.push(unpublished_view(&instance, check));
                    }
                }
                if let Some(session) = session {
                    session.finish();
                }
                found
            })
            .await;
            let jobs = held.jobs.take().unwrap_or_default();
            actions.set_importing(import_running());

            if found.is_empty() {
                actions.start_external_imports(jobs);
                return;
            }
            let warned: HashMap<_, Vec<String>> = found
                .iter()
                .map(|(key, view)| {
                    let hashes = view.mods.iter().map(|file| file.hash.clone()).collect();
                    (key.clone(), hashes)
                })
                .collect();
            let held: Vec<HeldImport> = jobs
                .into_iter()
                .map(|job| {
                    let unpublished = warned.get(&job.instance.key()).cloned();
                    (job, unpublished)
                })
                .collect();
            let others = held
                .iter()
                .filter(|(_, unpublished)| unpublished.is_none())
                .count();
            confirming().extend(held);
            let views = found.into_iter().map(|(_, view)| view).collect();
            actions
                .with_engine(move |app| app.notifications.open_unpublished_import(views, others));
        });
    }

    pub fn confirm_unpublished_import(&self, all: bool) {
        self.with_engine(|app| app.notifications.close_unpublished_import());
        let held = std::mem::take(&mut *confirming());
        let (start, skipped): (Vec<_>, Vec<_>) = held
            .into_iter()
            .partition(|(_, unpublished)| all || unpublished.is_none());
        let start: Vec<ExternalImportJob> = start.into_iter().map(|(job, _)| job).collect();
        let kept: HashSet<&PathBuf> = start
            .iter()
            .filter_map(|job| job.workdir.as_ref())
            .collect();
        let unused: HashSet<PathBuf> = skipped
            .into_iter()
            .filter_map(|(job, _)| job.workdir)
            .filter(|workdir| !kept.contains(workdir))
            .collect();
        discard_workdir_set(unused);
        self.start_external_imports(start);
    }

    pub fn confirm_unpublished_import_without(&self) {
        for (job, unpublished) in confirming().iter_mut() {
            job.choices
                .skip
                .extend(unpublished.take().unwrap_or_default());
        }
        self.confirm_unpublished_import(true);
    }

    pub fn cancel_unpublished_import(&self) {
        self.with_engine(|app| app.notifications.close_unpublished_import());
        let held = std::mem::take(&mut *confirming());
        discard_workdir_set(
            held.into_iter()
                .filter_map(|(job, _)| job.workdir)
                .collect(),
        );
    }

    fn notify_import_busy(&self) {
        self.notify(t("oneclient.actions.modpacks.busy.import"))
            .body(t("oneclient.actions.modpacks.busy.body"))
            .error()
            .send();
    }

    /// Instances go one at a time: each can pull a whole modpack and hash
    /// hundreds of files, and running them side by side only fights over disk
    pub(super) fn start_external_imports(&self, jobs: Vec<ExternalImportJob>) {
        if jobs.is_empty() {
            return;
        }
        if queue().is_none() && import_running() {
            discard_workdir_set(jobs.into_iter().filter_map(|job| job.workdir).collect());
            self.notify_import_busy();
            return;
        }
        if !modpack_job_idle() {
            WAITING_FOR_INSTALL
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(jobs);
            self.notify(t("oneclient.actions.external_import.queued.title"))
                .body(t("oneclient.actions.external_import.queued.after_install"))
                .send();
            return;
        }
        let jobs = match admit(jobs) {
            Admission::Start(jobs) => jobs,
            Admission::Queued => {
                self.notify(t("oneclient.actions.external_import.queued.title"))
                    .body(t("oneclient.actions.external_import.queued.after_import"))
                    .send();
                return;
            }
            Admission::Busy(jobs) => {
                discard_workdir_set(jobs.into_iter().filter_map(|job| job.workdir).collect());
                self.notify_import_busy();
                return;
            }
        };

        self.set_importing(true);
        let actions = self.clone();
        spawn_global(async move {
            let mut running = RunningImport {
                actions: actions.clone(),
                workdirs: HashSet::new(),
                finished: false,
            };
            running.hold(&jobs);
            let Ok(state) = launcher::state() else {
                return;
            };
            let events = state.services.events.clone();

            let mut imported: Vec<ExternalImportReport> = Vec::new();
            let mut unavailable: Vec<String> = Vec::new();
            let mut done = 0usize;
            let mut batch = jobs;
            loop {
                let batch_len = batch.len();
                for (index, job) in batch.into_iter().enumerate() {
                    let ExternalImportJob {
                        instance,
                        choices,
                        alternatives,
                        workdir: _,
                        features,
                        reviewed: _,
                    } = job;
                    let name = instance.name.clone();
                    let total = done + (batch_len - index) + queued_count();
                    let position = done + 1;
                    done += 1;
                    let outcome = off_ui({
                        let state = state.clone();
                        async move {
                            let title = if total > 1 {
                                tf(
                                    "oneclient.actions.external_import.importing_batch",
                                    &[&instance.name, &position, &total],
                                )
                            } else {
                                tf(
                                    "oneclient.actions.external_import.importing",
                                    &[&instance.name],
                                )
                            };
                            let session =
                                GroupedProgressSession::start(&state.services.events, title);
                            let outcome = import_external_instance(
                                &state,
                                &instance,
                                &choices,
                                Some(&session),
                            )
                            .await;
                            // The batch summary below is the completion notice. Remove the
                            // temporary progress card before the next instance starts.
                            session.abort();
                            outcome
                        }
                    })
                    .await;

                    events.signal(oneclient_events::Signal::ClustersChanged);
                    crate::hooks::invalidate_cluster_queries().await;

                    match outcome {
                        Ok(report) => {
                            if !report.blocked.is_empty() {
                                actions.open_blocked_downloads(BlockedDownloads {
                                    target: BlockedTarget::Cluster {
                                        cluster_id: report.cluster_id,
                                        bundle_name: MODPACK_BUNDLE_NAME.into(),
                                    },
                                    cluster_name: report.cluster_name.clone(),
                                    files: report.blocked.clone(),
                                    added: Default::default(),
                                    open_when_done: false,
                                });
                            }
                            if let Some(selection) = features {
                                enable_features(
                                    &actions,
                                    &state,
                                    &report,
                                    selection,
                                    (position, total),
                                )
                                .await;
                                crate::hooks::invalidate_cluster_queries().await;
                            }
                            unavailable.extend(
                                actions
                                    .install_alternatives(report.cluster_id, alternatives)
                                    .await,
                            );
                            imported.push(report);
                        }
                        Err(err) => {
                            tracing::warn!(instance = %name, error = %err, "could not import instance");
                            actions
                                .notify(tf(
                                    "oneclient.actions.external_import.import_failed",
                                    &[&name],
                                ))
                                .body(err.to_string())
                                .error()
                                .send();
                        }
                    }
                }

                match next_batch() {
                    Some(next) => {
                        running.hold(&next);
                        batch = next;
                    }
                    None => {
                        running.finished = true;
                        break;
                    }
                }
            }

            discard_workdir_set(std::mem::take(&mut running.workdirs));
            notify_summary(&actions, &imported, &unavailable);
            // Never out of setup, which may still be finishing
            if let [only] = imported.as_slice()
                && state.settings.read().seen_onboarding
            {
                actions.open_cluster_page(only.cluster_id);
            }
            actions.resume_imports();
        });
    }

    pub fn import_file(&self, path: PathBuf) {
        let is_mrpack = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(SHARE_EXTENSION));
        if is_mrpack {
            self.install_modpack(ModpackSource::File(path));
            return;
        }

        let actions = self.clone();
        spawn_global(async move {
            let probe = path.clone();
            let verdict = off_ui(async move {
                if is_instance_archive(&probe).await {
                    return Ok(true);
                }
                match detect_format(&probe).await {
                    Ok(_) => Ok(false),
                    Err(ContentError::Package(PackageError::UnsupportedModpackFormat)) => Err(None),
                    Err(err) => Err(Some(err.to_string())),
                }
            })
            .await;
            match verdict {
                Ok(true) => actions.import_instance_archive(path),
                Ok(false) => actions.install_modpack(ModpackSource::File(path)),
                Err(reason) => {
                    let file = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| {
                            t("oneclient.actions.external_import.the_file").to_string()
                        });
                    if let Some(reason) = &reason {
                        tracing::warn!(file, error = %reason, "could not read the dropped file");
                    }
                    actions
                        .notify(tf(
                            "oneclient.actions.external_import.unsupported.title",
                            &[&file],
                        ))
                        .body(reason.unwrap_or_else(|| {
                            t("oneclient.actions.external_import.unsupported.body").to_string()
                        }))
                        .error()
                        .send();
                }
            }
        });
    }

    pub fn import_instance_archive(&self, path: PathBuf) {
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else {
                return;
            };
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| t("oneclient.actions.external_import.the_file").to_string());

            let opened = off_ui({
                let state = state.clone();
                let file = file.clone();
                async move {
                    let session = GroupedProgressSession::start(
                        &state.services.events,
                        tf("oneclient.actions.external_import.reading", &[&file]),
                    );
                    let child = session.child(
                        t("oneclient.actions.external_import.unpacking"),
                        1,
                        TaskCategory::Packages,
                    );
                    child.set_phase(TaskPhase::Importing);
                    let opened = open_instance_archive(&path).await;
                    child.finish();
                    if opened.is_ok() {
                        session.finish();
                    } else {
                        session.abort();
                    }
                    opened
                }
            })
            .await;

            match opened {
                Ok(archive) => {
                    actions.import_external_instances(ExternalImportJob::from_archive(archive));
                }
                Err(err) => {
                    tracing::warn!(file, error = %err, "could not open an instance export");
                    actions
                        .notify(tf(
                            "oneclient.actions.external_import.open_failed",
                            &[&file],
                        ))
                        .body(err.to_string())
                        .error()
                        .send();
                }
            }
        });
    }

    async fn install_alternatives(
        &self,
        cluster_id: i64,
        alternatives: Vec<AlternativePick>,
    ) -> Vec<String> {
        let Ok(state) = launcher::state() else {
            return alternatives.into_iter().map(|pick| pick.name).collect();
        };

        let mut unavailable = Vec::new();
        for AlternativePick {
            provider,
            project_id,
            name,
        } in alternatives
        {
            let picked =
                off_ui({
                    let state = state.clone();
                    let project_id = project_id.clone();
                    async move {
                        alternative_version_id(&state, cluster_id, provider, &project_id).await
                    }
                })
                .await;
            match picked {
                Ok(Some(version_id)) => {
                    self.start_install(
                        cluster_id,
                        provider,
                        project_id,
                        version_id,
                        None,
                        true,
                        crate::install::IncompatibleMode::Refuse,
                    );
                }
                Ok(None) => unavailable.push(name),
                Err(err) => {
                    tracing::warn!(%project_id, error = %err, "could not pick a version of an alternative mod");
                    unavailable.push(name);
                }
            }
        }
        unavailable
    }
}

fn unpublished_view(
    instance: &ExternalInstance,
    check: UnpublishedCheck,
) -> (InstanceKey, UnpublishedInstance) {
    let loader = match &instance.loader_version {
        Some(version) => format!("{} {version}", instance.loader),
        None => instance.loader.to_string(),
    };
    let view = UnpublishedInstance {
        name: instance.name.clone(),
        game: format!("{} · {loader}", instance.mc_version),
        mods: check.mods,
        unconfirmed: check.unconfirmed,
    };
    (instance.key(), view)
}

/// Copies and imports on their way that `import_running` doesn't know of
static UPCOMING: AtomicUsize = AtomicUsize::new(0);

/// Keeps the launcher from quitting under an import that has yet to start
pub(super) struct UpcomingImport;

impl UpcomingImport {
    pub(super) fn new() -> Self {
        UPCOMING.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for UpcomingImport {
    fn drop(&mut self) {
        UPCOMING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Whether an import still has work to do without the player
pub fn imports_unfinished() -> bool {
    import_running() || UPCOMING.load(Ordering::Acquire) > 0
}

/// Whether imports wait for the player to say what to do about their mods
pub fn imports_to_confirm() -> bool {
    !confirming().is_empty()
}

struct HeldForCheck {
    actions: Actions,
    jobs: Option<Vec<ExternalImportJob>>,
}

impl Drop for HeldForCheck {
    fn drop(&mut self) {
        let Some(jobs) = self.jobs.take() else {
            return;
        };
        discard_workdir_set(jobs.into_iter().filter_map(|job| job.workdir).collect());
        self.actions.set_importing(import_running());
        self.actions
            .notify(t("oneclient.actions.external_import.stopped.title"))
            .body(t("oneclient.actions.external_import.stopped.check_failed"))
            .error()
            .send();
    }
}

fn notify_summary(actions: &Actions, imported: &[ExternalImportReport], unavailable: &[String]) {
    if imported.is_empty() {
        return;
    }

    let names = listed(imported.iter().map(|r| r.cluster_name.clone()));
    let mut body = if imported.len() == 1 {
        tf(
            "oneclient.actions.external_import.summary.ready.one",
            &[&names],
        )
    } else {
        tf(
            "oneclient.actions.external_import.summary.ready.other",
            &[&names],
        )
    };

    let failed: Vec<String> = imported
        .iter()
        .flat_map(|r| r.content_failed.iter().cloned())
        .collect();
    let skipped: usize = imported.iter().map(|r| r.mods_skipped).sum();
    let left_out: usize = imported.iter().map(|r| r.mods_left_out).sum();
    let blocked: usize = imported.iter().map(|r| r.blocked.len()).sum();

    if !failed.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.actions.external_import.summary.content_failed",
            &[&listed(failed.into_iter())],
        ));
    }
    if skipped > 0 {
        body.push(' ');
        body.push_str(&if skipped == 1 {
            tf(
                "oneclient.actions.external_import.summary.skipped.one",
                &[&skipped],
            )
        } else {
            tf(
                "oneclient.actions.external_import.summary.skipped.other",
                &[&skipped],
            )
        });
    }
    if left_out > 0 {
        body.push(' ');
        body.push_str(&if left_out == 1 {
            tf(
                "oneclient.actions.external_import.summary.left_out.one",
                &[&left_out],
            )
        } else {
            tf(
                "oneclient.actions.external_import.summary.left_out.other",
                &[&left_out],
            )
        });
    }
    if !unavailable.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.actions.external_import.summary.unavailable",
            &[&listed(unavailable.iter().cloned())],
        ));
    }
    if blocked > 0 {
        body.push(' ');
        body.push_str(t("oneclient.actions.external_import.summary.blocked"));
    }
    for report in imported {
        if !report.parts_skipped.is_empty() {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.external_import.summary.parts_skipped",
                &[
                    &report.cluster_name,
                    &listed(report.parts_skipped.iter().cloned()),
                ],
            ));
        }
        if !report.files_skipped.is_empty() {
            tracing::warn!(instance = %report.cluster_name, files = ?report.files_skipped, "import skipped files it could not copy");
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.external_import.summary.unreadable",
                &[
                    &report.cluster_name,
                    &listed(report.files_skipped.iter().cloned()),
                ],
            ));
        }
        if let Some(major) = report.java_pinned {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.external_import.summary.java_pinned",
                &[&report.cluster_name, &major],
            ));
        }
        if let Some(major) = report.jvm_args_dropped_for {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.external_import.summary.jvm_args_dropped",
                &[&report.cluster_name, &major],
            ));
        }
    }

    let title = match imported.len() {
        1 => t("oneclient.actions.external_import.summary.title.one").to_string(),
        n => tf(
            "oneclient.actions.external_import.summary.title.other",
            &[&n],
        ),
    };
    actions.notify(title).body(body).send();
}

fn listed(names: impl Iterator<Item = String>) -> String {
    let names: Vec<String> = names.collect();
    let shown = names.iter().take(MAX_LISTED).cloned().collect::<Vec<_>>();
    let rest = names.len().saturating_sub(shown.len());
    match (shown.as_slice(), rest) {
        ([], _) => String::new(),
        ([one], 0) => one.clone(),
        (many, 0) => {
            let (last, head) = many.split_last().expect("non-empty");
            tf("oneclient.actions.listed.and", &[&head.join(", "), &last])
        }
        (many, rest) => tf("oneclient.actions.listed.more", &[&many.join(", "), &rest]),
    }
}

#[cfg(test)]
mod tests {
    use super::{Admission, admit, import_running, listed, next_batch, queued_count};

    #[test]
    fn only_review_mods_that_will_be_imported() {
        let mut choices = super::ImportChoices::default();
        assert!(super::should_review_mods(&choices));
        choices.parts.remove(oneclient_core::Part::Mods);
        assert!(!super::should_review_mods(&choices));
        choices.parts.insert(oneclient_core::Part::Mods);
        choices.into_cluster = Some(1);
        assert!(!super::should_review_mods(&choices));
    }

    #[test]
    fn later_imports_wait_in_the_queue() {
        assert!(!import_running());
        assert!(matches!(admit(Vec::new()), Admission::Start(_)));
        assert!(import_running());
        assert!(matches!(admit(Vec::new()), Admission::Queued));
        assert_eq!(queued_count(), 0);
        assert!(next_batch().is_none());
        assert!(!import_running());
    }

    #[test]
    fn lists_read_naturally() {
        let names = |n: &[&str]| listed(n.iter().map(|s| s.to_string()));
        assert_eq!(names(&["A"]), "A");
        assert_eq!(names(&["A", "B"]), "A and B");
        assert_eq!(names(&["A", "B", "C"]), "A, B and C");
        assert_eq!(names(&["A", "B", "C", "D", "E"]), "A, B, C and 2 more");
    }
}
