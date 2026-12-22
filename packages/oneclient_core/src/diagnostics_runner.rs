use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use oneclient_auth::MinecraftAccount;
use oneclient_cluster::logs::cluster_output_log;
use oneclient_cluster::{ClusterKind, CreateClusterOptions};
use oneclient_common::domain::{ContentType, GameLoader, GraphicsBackend};
use oneclient_common::paths;
use oneclient_content::packages::store::artifact_absolute_path;
use oneclient_content::packages::{LinkedArtifactInfo, PackageStore};
use oneclient_db::dao::{
    artifact as artifact_dao, cluster_bisect as bisect_dao, cluster_bundle as cluster_bundle_dao,
};
use oneclient_diagnostics::{
    ApiComparisonScope, AutoLoadRoute, AutoLoadStrategy, BENCHMARK_WORLD_FOLDER, BenchmarkMode,
    BenchmarkPass, BenchmarkPassKind, BenchmarkPassResult, BenchmarkPlan, BenchmarkRunConfig,
    BenchmarkSequencer, BottleneckInsight, ConfigScanReport, CustomPassSpec, DiagnosticPayload,
    EnvironmentAudit, GraphicsApiPlan, GraphicsApiTestToggle, HardwareProfile, LauncherSource,
    ModEntry, PayloadFormat, PublishOutcome, RamAllocationStatus, SparkTelemetrySummary,
    VulkanToggleMechanism, WorldInjectionSource, apply_fabric_dependency_overrides,
    build_benchmark_plan, classify_mod, cleanup_benchmark_agent, cleanup_legacy_autojoin,
    copy_to_clipboard, discover_mods_in_dir, force_remove_injected_world_dir,
    inject_benchmark_world_with_versions_dir, inspect_mod_jars_parallel, is_benchmark_pinned_mod,
    is_vulkanmod_entry, prepare_legacy_autojoin, prepare_pass_benchmark_agent_with_spark,
    read_pass_telemetry, redact_sensitive_paths, refresh_environment_audit_opt_in,
    resolve_auto_load_route, resolve_graphics_api_plan, resolve_world_version_spec,
    run_environment_audit_opt_in, sanitize_profile_jvm_args, scan_standard_launchers,
    scrape_instance_dir, upload_to_mclogs,
};
use oneclient_events::Signal;
use serde::{Deserialize, Serialize};
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System,
};
use tokio::sync::watch;

use crate::clusters::Cluster;
use crate::game::{
    find_java, launch_cluster_with_extra_args, read_graphics_backend, uses_cluster_mods_folder,
    write_graphics_backend,
};
use crate::settings::GameSettingsProfile;
use crate::state::LauncherState;
use crate::LauncherResult;

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(250);
const KILL_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
const GPU_DRIVER_COOLDOWN: Duration = Duration::from_millis(1500);
const SHADOW_CLUSTER_MARKER: &str = ".oneclient_diag_shadow";
const DIAGNOSTICS_RESTORE_JOURNAL_FILE: &str = ".oneclient_diag_restore_journal.json";
const DIAGNOSTICS_RESTORE_JOURNAL_VERSION: u32 = 1;
const PASS_STARTUP_AND_EXIT_SLACK_SECS: u64 = 210;
const MANUAL_PASS_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(300);

static ACTIVE_SHADOW_CLUSTERS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
static ACTIVE_DIAGNOSTICS_CLUSTERS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();
static ACTIVE_DIAGNOSTICS_GAME_DIRS: OnceLock<Mutex<HashMap<i64, PathBuf>>> = OnceLock::new();

fn active_shadow_clusters() -> &'static Mutex<HashSet<i64>> {
    ACTIVE_SHADOW_CLUSTERS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn active_diagnostics_clusters() -> &'static Mutex<HashSet<i64>> {
    ACTIVE_DIAGNOSTICS_CLUSTERS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn active_diagnostics_game_dirs() -> &'static Mutex<HashMap<i64, PathBuf>> {
    ACTIVE_DIAGNOSTICS_GAME_DIRS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_diagnostics_game_dir(cluster_id: i64, game_dir: PathBuf) {
    if let Ok(mut guard) = active_diagnostics_game_dirs().lock() {
        guard.insert(cluster_id, game_dir);
    }
}

fn normalize_dir_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let unified = stripped.replace('\\', "/").trim_end_matches('/').to_string();
    if cfg!(windows) {
        unified.to_ascii_lowercase()
    } else {
        unified
    }
}

/// Returns the cluster ID actively executing Performance Diagnostics in `dir` (excluding
/// `exclude_cluster_id` if provided) so shared-directory clusters cannot launch concurrently.
#[must_use]
pub fn is_diagnostics_active_game_dir(dir: &Path, exclude_cluster_id: Option<i64>) -> Option<i64> {
    let needle = normalize_dir_key(dir);
    active_diagnostics_game_dirs().lock().ok().and_then(|guard| {
        guard
            .iter()
            .find(|(cid, active_dir)| {
                exclude_cluster_id != Some(**cid) && normalize_dir_key(active_dir) == needle
            })
            .map(|(cid, _)| *cid)
    })
}

fn register_shadow_cluster(cluster_id: i64) {
    if let Ok(mut guard) = active_shadow_clusters().lock() {
        guard.insert(cluster_id);
    }
}

fn unregister_shadow_cluster(cluster_id: i64) {
    if let Ok(mut guard) = active_shadow_clusters().lock() {
        guard.remove(&cluster_id);
    }
}

struct ShadowClusterGuard(i64);

impl ShadowClusterGuard {
    fn enter(cluster_id: i64) -> Self {
        register_shadow_cluster(cluster_id);
        Self(cluster_id)
    }
}

impl Drop for ShadowClusterGuard {
    fn drop(&mut self) {
        unregister_shadow_cluster(self.0);
    }
}

struct ActiveDiagnosticsGuard(i64);

impl ActiveDiagnosticsGuard {
    fn enter(cluster_id: i64) -> Self {
        if let Ok(mut guard) = active_diagnostics_clusters().lock() {
            guard.insert(cluster_id);
        }
        Self(cluster_id)
    }
}

impl Drop for ActiveDiagnosticsGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = active_diagnostics_clusters().lock() {
            guard.remove(&self.0);
        }
        if let Ok(mut guard) = active_diagnostics_game_dirs().lock() {
            guard.remove(&self.0);
        }
    }
}

/// Returns `true` when `cluster_id` belongs to a temporary diagnostics cross-client shadow
/// instance so UI listeners do not navigate onto the temporary cluster before deletion.
#[must_use]
pub fn is_diagnostics_shadow_cluster(cluster_id: i64) -> bool {
    active_shadow_clusters()
        .lock()
        .is_ok_and(|guard| guard.contains(&cluster_id))
}

/// Returns `true` when `cluster_id` is actively executing Performance Diagnostics (either the
/// target cluster or a temporary cross-client shadow cluster).
#[must_use]
pub fn is_diagnostics_active_cluster(cluster_id: i64) -> bool {
    active_diagnostics_clusters()
        .lock()
        .is_ok_and(|guard| guard.contains(&cluster_id))
        || is_diagnostics_shadow_cluster(cluster_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedExternalTarget {
    pub launcher_name: String,
    pub id: String,
    pub name: String,
    pub mc_version: String,
    pub loader: GameLoader,
    pub loader_version: Option<String>,
    pub game_dir: PathBuf,
    pub mods_dir_override: Option<PathBuf>,
    pub java_path: Option<PathBuf>,
    pub mem_max: Option<u32>,
    pub jvm_args: Option<String>,
    pub env: Vec<(String, String)>,
    pub resolution: Option<(u32, u32)>,
    pub mod_count: usize,
}

impl DetectedExternalTarget {
    #[must_use]
    pub fn display_label(&self) -> String {
        format!(
            "{} — {} (MC {} · {} · {} mods)",
            self.launcher_name, self.name, self.mc_version, self.loader, self.mod_count
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsRunOptions {
    pub mode: BenchmarkMode,
    pub custom_passes: Vec<CustomPassSpec>,
    pub api_toggle: GraphicsApiTestToggle,
    pub api_scope: ApiComparisonScope,
    pub payload_format: PayloadFormat,
    pub auto_upload: bool,
    pub copy_to_clipboard: bool,
    pub audit_processes_and_startup: bool,
    pub include_external_launcher_configs: bool,
    pub run_cross_client_benchmark: bool,
    pub selected_external_target: Option<DetectedExternalTarget>,
    pub benchmark_world_template: Option<PathBuf>,
    pub preflight_hardware: Option<HardwareProfile>,
}

impl Default for DiagnosticsRunOptions {
    fn default() -> Self {
        Self {
            mode: BenchmarkMode::Standard,
            custom_passes: Vec::new(),
            api_toggle: GraphicsApiTestToggle::KeepDefault,
            api_scope: ApiComparisonScope::BaselineOnly,
            payload_format: PayloadFormat::Markdown,
            auto_upload: true,
            copy_to_clipboard: true,
            audit_processes_and_startup: false,
            include_external_launcher_configs: false,
            run_cross_client_benchmark: false,
            selected_external_target: None,
            benchmark_world_template: None,
            preflight_hardware: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticsPhase {
    AuditingEnvironment,
    PreparingWorld,
    PreparingPass,
    LaunchingPass,
    WaitingForGameExit,
    RestoringCluster,
    UploadingReport,
    Completed,
    Cancelled,
    Failed,
}

impl DiagnosticsPhase {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassExecutionState {
    Pending,
    Preparing,
    Running,
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PassProgressEntry {
    pub index: usize,
    pub id: String,
    pub label: String,
    pub graphics_backend: GraphicsBackend,
    pub enabled_mod_count: usize,
    pub disabled_mod_count: usize,
    pub state: PassExecutionState,
    pub spark_url: Option<String>,
    pub log_url: Option<String>,
    pub avg_fps: Option<f32>,
    pub one_percent_low_fps: Option<f32>,
    pub duration_secs: Option<u64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RamFixSuggestion {
    pub current_mb: u32,
    pub recommended_mb: u32,
    pub original_cluster_override_mb: Option<u32>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphicsBackendFixSuggestion {
    pub game_dir: PathBuf,
    pub original_backend: GraphicsBackend,
    pub recommended_backend: GraphicsBackend,
    pub winner_avg_fps: f32,
    pub baseline_avg_fps: f32,
    pub gain_pct: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiagnosticsRemediationPlan {
    pub ram_fix: Option<RamFixSuggestion>,
    pub graphics_backend_fix: Option<GraphicsBackendFixSuggestion>,
}

impl DiagnosticsRemediationPlan {
    #[must_use]
    pub const fn has_any(&self) -> bool {
        self.ram_fix.is_some() || self.graphics_backend_fix.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsProgress {
    pub cluster_id: i64,
    pub cluster_name: String,
    pub phase: DiagnosticsPhase,
    pub status_message: String,
    pub current_pass_index: usize,
    pub total_passes: usize,
    pub progress_pct: f32,
    pub auto_load_route: Option<AutoLoadRoute>,
    pub world_source: Option<WorldInjectionSource>,
    pub pass_statuses: Vec<PassProgressEntry>,
    pub environment_audit: Option<EnvironmentAudit>,
    pub plan: Option<BenchmarkPlan>,
    pub bottleneck_insights: Vec<BottleneckInsight>,
    pub remediation: DiagnosticsRemediationPlan,
    pub publish_outcome: Option<PublishOutcome>,
    pub rendered_preview: Option<String>,
    pub error: Option<String>,
}

impl DiagnosticsProgress {
    #[must_use]
    pub fn initial(cluster_id: i64, cluster_name: impl Into<String>) -> Self {
        Self {
            cluster_id,
            cluster_name: cluster_name.into(),
            phase: DiagnosticsPhase::AuditingEnvironment,
            status_message: "Running pre-launch hardware, process, and RAM audit...".to_string(),
            current_pass_index: 0,
            total_passes: 0,
            progress_pct: 5.0,
            auto_load_route: None,
            world_source: None,
            pass_statuses: Vec::new(),
            environment_audit: None,
            plan: None,
            bottleneck_insights: Vec::new(),
            remediation: DiagnosticsRemediationPlan::default(),
            publish_outcome: None,
            rendered_preview: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiagnosticsPreflight {
    pub cluster_name: String,
    pub mc_version: String,
    pub loader: GameLoader,
    pub configured_ram_mb: u32,
    pub mod_count: usize,
    pub environment_audit: EnvironmentAudit,
    pub auto_load_route: AutoLoadRoute,
    pub default_api_plan: GraphicsApiPlan,
    pub external_targets: Vec<DetectedExternalTarget>,
}

#[tracing::instrument(skip(state))]
pub async fn preflight_cluster_diagnostics(
    state: &Arc<LauncherState>,
    cluster_id: i64,
) -> LauncherResult<DiagnosticsPreflight> {
    let cluster = state.clusters.get(cluster_id).await?;
    let global = state.settings.read().global_game_settings.clone();
    let profile = state.clusters.resolve_settings(&global, &cluster).await?;
    let configured_ram_mb = profile
        .mem_max
        .unwrap_or_else(oneclient_common::default_mem_max);

    let game_dir = cluster.game_dir()?;
    let custom_args = profile.launch_args.clone().unwrap_or_default();
    let mods_dir = resolve_active_mods_dir(state, &cluster, &game_dir, &custom_args).await?;

    // Run mod inspection, hardware/RAM preflight audit, external client scan, and orphaned shadow
    // cleanup concurrently off the UI thread.
    let audit_fut = async move {
        match tokio::task::spawn_blocking(move || {
            run_environment_audit_opt_in(Some(configured_ram_mb), false)
        })
        .await
        {
            Ok(audit) => audit,
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "preflight environment audit task panicked; retrying on blocking worker");
                tokio::task::spawn_blocking(move || {
                    run_environment_audit_opt_in(Some(configured_ram_mb), false)
                })
                .await
                .expect("environment audit worker panicked")
            }
        }
    };

    let ((mods, _, _), environment_audit, external_targets, ()) = tokio::join!(
        collect_cluster_mods(state, &cluster, &mods_dir),
        audit_fut,
        detect_external_targets(&cluster.mc_version, cluster.mc_loader),
        recover_interrupted_diagnostics(state),
    );

    let enabled_count = mods.iter().filter(|m| m.enabled).count();
    let auto_load_route = resolve_auto_load_route(
        &cluster.mc_version,
        cluster.mc_loader,
        BENCHMARK_WORLD_FOLDER,
    );
    let vulkanmod_available = mods.iter().any(|m| m.enabled && is_vulkanmod_entry(m));
    let default_api_plan = resolve_graphics_api_plan(
        &environment_audit.hardware,
        Some(&cluster.mc_version),
        vulkanmod_available,
        GraphicsApiTestToggle::Auto,
    );

    Ok(DiagnosticsPreflight {
        cluster_name: cluster.name,
        mc_version: cluster.mc_version,
        loader: cluster.mc_loader,
        configured_ram_mb,
        mod_count: enabled_count,
        environment_audit,
        auto_load_route,
        default_api_plan,
        external_targets,
    })
}

struct ModRestoreState {
    linked_artifacts: Vec<(String, String, bool)>,
    unmanaged_files: Vec<(String, PathBuf, bool)>,
    original_options_txt: Option<Vec<u8>>,
    options_txt_existed: bool,
    original_cwb_configs: Vec<(PathBuf, Vec<u8>)>,
    original_spark_config: Option<Vec<u8>>,
    spark_config_existed: bool,
    game_dir: PathBuf,
    journal_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiagnosticsRestoreJournal {
    version: u32,
    cluster_id: i64,
    game_dir: PathBuf,
    linked_artifacts: Vec<(String, String, bool)>,
    unmanaged_files: Vec<(String, PathBuf, bool)>,
    original_options_txt: Option<Vec<u8>>,
    options_txt_existed: bool,
    original_cwb_configs: Vec<(PathBuf, Vec<u8>)>,
    original_spark_config: Option<Vec<u8>>,
    spark_config_existed: bool,
    #[serde(default)]
    active_shadow_cluster_id: Option<i64>,
    #[serde(default)]
    active_shadow_profile_name: Option<String>,
}

/// Automatically recovers any cluster whose previous Performance Diagnostics run was interrupted
/// by a launcher crash, forced termination, or power loss. Safe to invoke on startup and preflight
/// (skips any cluster currently executing diagnostics).
pub async fn recover_interrupted_diagnostics(state: &Arc<LauncherState>) {
    let clusters = state.clusters.list().await.unwrap_or_default();
    for cluster in clusters {
        if is_diagnostics_active_cluster(cluster.id) {
            continue;
        }
        let cluster_dir_opt = cluster.dir().ok();
        let game_dir_opt = cluster.game_dir().ok();

        // 1. Delete any orphaned temporary cross-client shadow cluster row left in SQLite.
        let is_orphan_shadow = cluster.name.starts_with("Diag Shadow ")
            && cluster_dir_opt
                .as_ref()
                .is_some_and(|dir| dir.join(SHADOW_CLUSTER_MARKER).is_file());
        if is_orphan_shadow {
            tracing::warn!(
                shadow_id = cluster.id,
                name = %cluster.name,
                "cleaning up orphaned diagnostics shadow cluster from previous interrupted session"
            );
            let profile_name = format!("__oneclient_diag_shadow_{}", cluster.id);
            cleanup_shadow_cluster(state, cluster.id, Some(&profile_name)).await;
            continue;
        }

        // 2. Replay any crash-recovery restore journal persisted for this cluster.
        let mut candidate_journals = Vec::new();
        if let Some(ref cdir) = cluster_dir_opt {
            candidate_journals.push(cdir.join(DIAGNOSTICS_RESTORE_JOURNAL_FILE));
        }
        if let Some(ref gdir) = game_dir_opt {
            let gpath = gdir.join(DIAGNOSTICS_RESTORE_JOURNAL_FILE);
            if !candidate_journals.contains(&gpath) {
                candidate_journals.push(gpath);
            }
        }

        for journal_path in candidate_journals {
            if !journal_path.is_file() {
                continue;
            }
            let Ok(bytes) = tokio::fs::read(&journal_path).await else {
                continue;
            };
            let Ok(journal) = serde_json::from_slice::<DiagnosticsRestoreJournal>(&bytes) else {
                tracing::warn!(
                    cluster_id = cluster.id,
                    path = %journal_path.display(),
                    "corrupt diagnostics restore journal found; removing file"
                );
                let _ = tokio::fs::remove_file(&journal_path).await;
                continue;
            };

            tracing::warn!(
                cluster_id = journal.cluster_id,
                path = %journal_path.display(),
                "recovering cluster mods, options.txt, and saves from interrupted diagnostics journal"
            );
            if let Some(shadow_id) = journal.active_shadow_cluster_id
                && !is_diagnostics_shadow_cluster(shadow_id)
            {
                let fallback_prof = format!("__oneclient_diag_shadow_{shadow_id}");
                let prof = journal
                    .active_shadow_profile_name
                    .as_deref()
                    .unwrap_or(&fallback_prof);
                cleanup_shadow_cluster(state, shadow_id, Some(prof)).await;
            }

            let restore = ModRestoreState {
                linked_artifacts: journal.linked_artifacts,
                unmanaged_files: journal.unmanaged_files,
                original_options_txt: journal.original_options_txt,
                options_txt_existed: journal.options_txt_existed,
                original_cwb_configs: journal.original_cwb_configs,
                original_spark_config: journal.original_spark_config,
                spark_config_existed: journal.spark_config_existed,
                game_dir: journal.game_dir,
                journal_path: Some(journal_path),
            };
            restore_cluster_state(state, journal.cluster_id, &restore).await;
        }
    }

    sweep_orphaned_shadow_cluster_dirs(state).await;
}

#[tracing::instrument(skip(state, account, progress_tx, cancel_rx))]
pub async fn run_cluster_diagnostics(
    state: Arc<LauncherState>,
    cluster_id: i64,
    account: MinecraftAccount,
    options: DiagnosticsRunOptions,
    progress_tx: watch::Sender<DiagnosticsProgress>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let mut progress = DiagnosticsProgress::initial(cluster_id, format!("Cluster {cluster_id}"));
    let _ = progress_tx.send(progress.clone());

    if is_diagnostics_active_cluster(cluster_id) {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(
            "Performance Diagnostics is already running on this instance.".to_string(),
        );
        progress.status_message =
            "Performance Diagnostics is already running on this instance.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    recover_interrupted_diagnostics(&state).await;

    let _active_guard = ActiveDiagnosticsGuard::enter(cluster_id);

    if state.games.is_active(cluster_id) {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(
            "This instance is already running. Close the game before starting Performance Diagnostics."
                .to_string(),
        );
        progress.status_message = "Cannot start diagnostics while the game is running.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    if crate::clusters::is_resetting(cluster_id) {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(
            "This instance is currently being reset. Wait for the reset to finish before running Performance Diagnostics."
                .to_string(),
        );
        progress.status_message =
            "Cannot start diagnostics while the instance is resetting.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    if crate::bisect::is_switching(cluster_id)
        || bisect_dao::is_active(&state.services.db, cluster_id)
            .await
            .unwrap_or(false)
    {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(
            "Finish or reset the active Problem Mod Search (Bisect) on this instance before running Performance Diagnostics."
                .to_string(),
        );
        progress.status_message =
            "Cannot start diagnostics while Problem Mod Search is active.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    let setup: LauncherResult<(Cluster, GameSettingsProfile, u32, PathBuf, PathBuf)> = async {
        let cluster = state.clusters.get(cluster_id).await?;
        let global = state.settings.read().global_game_settings.clone();
        let profile = state.clusters.resolve_settings(&global, &cluster).await?;
        let configured_ram_mb = profile
            .mem_max
            .unwrap_or_else(oneclient_common::default_mem_max);
        let game_dir = cluster.game_dir()?;
        let custom_args = profile.launch_args.clone().unwrap_or_default();
        let mods_dir = resolve_active_mods_dir(&state, &cluster, &game_dir, &custom_args).await?;
        Ok((cluster, profile, configured_ram_mb, game_dir, mods_dir))
    }
    .await;

    let (cluster, resolved_profile, configured_ram_mb, game_dir, mods_dir) = match setup {
        Ok(tuple) => tuple,
        Err(err) => {
            progress.phase = DiagnosticsPhase::Failed;
            progress.error = Some(format!("{err:#}"));
            progress.status_message = "Failed to inspect cluster configuration.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    if let Some(other_id) = state
        .games
        .dir_in_use_by(&game_dir, Some(cluster_id))
        .or_else(|| is_diagnostics_active_game_dir(&game_dir, Some(cluster_id)))
    {
        let msg = format!(
            "Shared game directory is currently in use by another instance (cluster {other_id}). Close it before starting Performance Diagnostics."
        );
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(msg.clone());
        progress.status_message = msg;
        let _ = progress_tx.send(progress);
        return;
    }
    register_diagnostics_game_dir(cluster_id, game_dir.clone());

    progress.cluster_name = cluster.name.clone();
    let _ = progress_tx.send(progress.clone());

    if is_cancelled(&cancel_rx) {
        progress.phase = DiagnosticsPhase::Cancelled;
        progress.status_message = "Diagnostics cancelled.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    // 1. Environment Audit (Module 1) — executed on Tokio's blocking pool and raced against cancel_rx
    let original_cluster_ram_override_mb = match cluster.setting_profile_name.as_deref() {
        Some(name) => oneclient_db::dao::setting_profile::get_by_name(&state.services.db, name)
            .await
            .ok()
            .flatten()
            .and_then(|row| GameSettingsProfile::from_row(row).ok())
            .and_then(|p| p.mem_max),
        None => None,
    };
    let original_graphics_backend = read_graphics_backend(&game_dir)
        .await
        .unwrap_or(GraphicsBackend::Default);

    let cached_hw = options.preflight_hardware.clone();
    let include_proc = options.audit_processes_and_startup;
    progress.status_message = if include_proc {
        "Auditing hardware, RAM budget, background processes, startup apps, and crash logs..."
            .to_string()
    } else {
        "Auditing hardware and RAM budget (process/startup/crash scan opted out)...".to_string()
    };
    let _ = progress_tx.send(progress.clone());

    let audit = match spawn_blocking_cancellable(&mut cancel_rx, move || match cached_hw {
        Some(hw) => refresh_environment_audit_opt_in(&hw, Some(configured_ram_mb), include_proc),
        None => run_environment_audit_opt_in(Some(configured_ram_mb), include_proc),
    })
    .await
    {
        Ok(Ok(audit)) => audit,
        Ok(Err(err)) => {
            progress.phase = DiagnosticsPhase::Failed;
            progress.error = Some(format!("Environment audit worker failed: {err}"));
            progress.status_message = "Failed while auditing system hardware and processes.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
        Err(()) => {
            progress.phase = DiagnosticsPhase::Cancelled;
            progress.status_message = "Diagnostics cancelled.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    progress.environment_audit = Some(audit.clone());
    progress.progress_pct = 12.0;
    progress.status_message = if options.include_external_launcher_configs {
        "Scraping OneClient + external launcher configs and building plan...".to_string()
    } else {
        "Scraping active OneClient cluster configs and building benchmark plan...".to_string()
    };
    let _ = progress_tx.send(progress.clone());

    // 2. Config Scraping + Mod Discovery + Plan Building (Module 2)
    let game_dir_scrape = game_dir.clone();
    let cluster_name_scrape = cluster.name.clone();
    let active_mc_ver = cluster.mc_version.clone();
    let active_loader = cluster.mc_loader.to_string();
    let active_loader_ver = cluster.mc_loader_version.clone();
    let active_java_path = resolved_profile
        .java_path
        .as_deref()
        .map(redact_sensitive_paths);
    let active_jvm_args = resolved_profile
        .launch_args
        .as_deref()
        .and_then(sanitize_profile_jvm_args);
    let active_resolution = resolved_profile
        .resolution
        .and_then(|res| (res.width > 0 && res.height > 0).then_some((res.width, res.height)));
    let include_external_configs = options.include_external_launcher_configs;
    let mut config_report = match spawn_blocking_cancellable(&mut cancel_rx, move || {
        let mut report = if include_external_configs {
            scan_standard_launchers()
        } else {
            ConfigScanReport::default()
        };
        let mut active_scraped = scrape_instance_dir(
            LauncherSource::OneClient,
            cluster_name_scrape,
            &game_dir_scrape,
        );
        active_scraped.mc_version = Some(active_mc_ver);
        active_scraped.loader = Some(active_loader);
        active_scraped.loader_version = active_loader_ver;
        active_scraped.allocated_ram_mb = Some(configured_ram_mb);
        active_scraped.java_path = active_java_path;
        active_scraped.jvm_args = active_jvm_args;
        active_scraped.window_resolution = active_resolution;

        if let Some(existing) = report
            .instances
            .iter_mut()
            .find(|inst| inst.instance_dir == active_scraped.instance_dir)
        {
            *existing = active_scraped;
        } else {
            report.instances.insert(0, active_scraped);
        }
        report
    })
    .await
    {
        Ok(Ok(report)) => report,
        Ok(Err(_)) => ConfigScanReport::default(),
        Err(()) => {
            progress.phase = DiagnosticsPhase::Cancelled;
            progress.status_message = "Diagnostics cancelled.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    let (mods, linked_artifacts, unmanaged_files) =
        collect_cluster_mods(&state, &cluster, &mods_dir).await;
    let active_enabled_mod_count = mods.iter().filter(|m| m.enabled).count();
    if let Some(active_inst) = config_report
        .instances
        .iter_mut()
        .find(|inst| inst.instance_dir == game_dir)
    {
        active_inst.enabled_mod_count = Some(active_enabled_mod_count);
    }

    if is_cancelled(&cancel_rx) {
        progress.phase = DiagnosticsPhase::Cancelled;
        progress.status_message = "Diagnostics cancelled.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    let mut plan = build_benchmark_plan(
        &audit.hardware,
        &mods,
        &BenchmarkRunConfig {
            mode: options.mode,
            api_toggle: options.api_toggle,
            api_scope: options.api_scope,
            mc_version: Some(cluster.mc_version.clone()),
            custom_passes: options.custom_passes.clone(),
            ..BenchmarkRunConfig::default()
        },
    );

    let external_target = if options.run_cross_client_benchmark {
        match options.selected_external_target.clone() {
            Some(target) => Some(target),
            None => detect_external_targets(&cluster.mc_version, cluster.mc_loader)
                .await
                .into_iter()
                .next(),
        }
    } else {
        None
    };

    if let Some(ref target) = external_target {
        if include_external_configs
            && !config_report
                .instances
                .iter()
                .any(|inst| inst.instance_dir == target.game_dir)
        {
            let mut scraped = scrape_instance_dir(
                LauncherSource::Custom,
                format!("{} — {}", target.launcher_name, target.name),
                &target.game_dir,
            );
            scraped.mc_version = Some(target.mc_version.clone());
            scraped.loader = Some(target.loader.to_string());
            scraped.loader_version = target.loader_version.clone();
            scraped.allocated_ram_mb = target.mem_max;
            scraped.java_path = target
                .java_path
                .as_ref()
                .map(|p| redact_sensitive_paths(&p.to_string_lossy()));
            scraped.jvm_args = target
                .jvm_args
                .as_deref()
                .and_then(sanitize_profile_jvm_args);
            scraped.window_resolution = target.resolution;
            scraped.enabled_mod_count = Some(target.mod_count);
            config_report.instances.push(scraped);
        }

        let target_mods_dir = target
            .mods_dir_override
            .clone()
            .unwrap_or_else(|| target.game_dir.join("mods"));
        let target_mod_count = target.mod_count;
        let external_mod_names = tokio::task::spawn_blocking(move || {
            let mut names = list_top_level_jar_names(&target_mods_dir);
            if names.is_empty() && target_mod_count > 0 {
                names = (0..target_mod_count)
                    .map(|i| format!("external_mod_{i}.jar"))
                    .collect();
            }
            names
        })
        .await
        .unwrap_or_else(|_| {
            (0..target_mod_count)
                .map(|i| format!("external_mod_{i}.jar"))
                .collect()
        });

        let external_backend = read_graphics_backend(&target.game_dir)
            .await
            .unwrap_or(GraphicsBackend::Default);
        let next_idx = plan.passes.len() + 1;
        plan.passes.push(BenchmarkPass {
            index: next_idx,
            id: "cross_client_shadow".to_string(),
            label: format!(
                "Pass {}: Cross-Client ({} · MC {} {})",
                next_idx, target.name, target.mc_version, target.loader
            ),
            kind: BenchmarkPassKind::ExternalClientComparison {
                launcher: target.launcher_name.clone(),
                instance_name: target.name.clone(),
            },
            graphics_backend: external_backend,
            excluded_categories: Vec::new(),
            enabled_mods: external_mod_names,
            disabled_mods: Vec::new(),
            safe_mode_only: false,
        });
    }

    if plan.passes.is_empty() {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(if plan.skipped_pass_notes.is_empty() {
            "Select at least one benchmark pass before starting.".to_string()
        } else {
            plan.skipped_pass_notes.join(" ")
        });
        progress.status_message = "No benchmark passes selected.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    // Persist the atomic crash-recovery journal BEFORE mutating `options.txt`, `cwb.json`,
    // `spark/config.json`, or any mod states so interrupted runs always self-heal on startup.
    let journal_base_dir = cluster.dir().unwrap_or_else(|_| game_dir.clone());
    let journal_path = journal_base_dir.join(DIAGNOSTICS_RESTORE_JOURNAL_FILE);
    let game_dir_patch = game_dir.clone();
    let journal_path_patch = journal_path.clone();
    let linked_for_journal = linked_artifacts.clone();
    let unmanaged_for_journal = unmanaged_files.clone();
    let restore_state = tokio::task::spawn_blocking(move || {
        prepare_restore_state_and_journal_sync(
            cluster_id,
            &game_dir_patch,
            Some(&journal_path_patch),
            linked_for_journal,
            unmanaged_for_journal,
        )
    })
    .await
    .unwrap_or_else(|_| ModRestoreState {
        linked_artifacts,
        unmanaged_files,
        original_options_txt: None,
        options_txt_existed: false,
        original_cwb_configs: Vec::new(),
        original_spark_config: None,
        spark_config_existed: false,
        game_dir: game_dir.clone(),
        journal_path: Some(journal_path),
    });

    let route = resolve_auto_load_route(
        &cluster.mc_version,
        cluster.mc_loader,
        BENCHMARK_WORLD_FOLDER,
    );

    progress.plan = Some(plan.clone());
    progress.auto_load_route = Some(route.clone());
    progress.total_passes = plan.passes.len();
    progress.pass_statuses = plan
        .passes
        .iter()
        .map(|pass| PassProgressEntry {
            index: pass.index,
            id: pass.id.clone(),
            label: pass.label.clone(),
            graphics_backend: pass.graphics_backend,
            enabled_mod_count: pass.enabled_mods.len(),
            disabled_mod_count: pass.disabled_mods.len(),
            state: PassExecutionState::Pending,
            spark_url: None,
            log_url: None,
            avg_fps: None,
            one_percent_low_fps: None,
            duration_secs: None,
            note: None,
        })
        .collect();
    progress.progress_pct = 20.0;
    progress.status_message = format!("Benchmark plan ready ({} passes)...", plan.passes.len());
    let _ = progress_tx.send(progress.clone());

    // Locate the cluster's Spark JAR (if installed) so compatible passes and the shadow pass can reuse it
    let cluster_spark_jar = find_cluster_spark_jar(&state, &mods_dir, &mods, &restore_state).await;

    // 3. Sequential Multi-Pass Execution Loop (with fresh world & temporary benchmark mod per pass)
    let versions_dir = paths::versions_dir().ok();
    let target_data_version =
        resolve_world_version_spec(&cluster.mc_version, versions_dir.as_deref()).data_version;
    let mut sequencer = BenchmarkSequencer::new(plan.clone());
    let mut cancelled = false;
    let mut fatal_error: Option<String> = None;

    let total_passes = plan.passes.len().max(1);
    let pass_span = 66.0 / total_passes as f32;

    for idx in 0..plan.passes.len() {
        if is_cancelled(&cancel_rx) {
            cancelled = true;
            break;
        }

        let pass = plan.passes[idx].clone();
        if matches!(pass.kind, BenchmarkPassKind::ExternalClientComparison { .. }) {
            let Some(ref target) = external_target else {
                let _ = sequencer.record_result(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec!["No external client instance selected or found.".to_string()],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                });
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Skipped;
                    entry.note = Some("No external instance found".to_string());
                }
                continue;
            };

            let outcome = execute_external_shadow_pass(
                &state,
                &account,
                &cluster,
                configured_ram_mb,
                target,
                &pass,
                idx,
                plan.passes.len(),
                pass_span,
                plan.warmup_secs,
                plan.sample_duration_secs,
                options.auto_upload,
                options.benchmark_world_template.as_deref(),
                versions_dir.as_deref(),
                cluster_spark_jar.as_deref(),
                restore_state.journal_path.as_deref(),
                &mut progress,
                &progress_tx,
                &mut cancel_rx,
            )
            .await;

            match outcome {
                ExternalShadowOutcome::Cancelled => {
                    cancelled = true;
                    if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                        entry.state = PassExecutionState::Skipped;
                        entry.note = Some("Cancelled by user".to_string());
                    }
                    break;
                }
                ExternalShadowOutcome::Finished(pass_result, elapsed_secs) => {
                    let pass_result = *pass_result;
                    if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                        entry.state = if pass_result.succeeded {
                            PassExecutionState::Completed
                        } else {
                            PassExecutionState::Failed
                        };
                        entry.spark_url = pass_result.telemetry.spark_report_url.clone();
                        entry.log_url = pass_result.isolated_log_url.clone();
                        entry.avg_fps = pass_result.telemetry.avg_fps;
                        entry.one_percent_low_fps = pass_result.telemetry.one_percent_low_fps;
                        entry.duration_secs = Some(elapsed_secs);
                        if !pass_result.succeeded {
                            entry.note = pass_result.notes.first().cloned();
                        }
                    }
                    if let Err(err) = sequencer.record_result(pass_result) {
                        fatal_error = Some(err.to_string());
                        break;
                    }
                    progress.progress_pct = 20.0 + (idx as f32 + 1.0) * pass_span;
                    let _ = progress_tx.send(progress.clone());
                    continue;
                }
            }
        }

        progress.current_pass_index = pass.index;
        progress.phase = DiagnosticsPhase::PreparingWorld;
        progress.progress_pct = 20.0 + (idx as f32) * pass_span;
        progress.status_message = format!(
            "Injecting fresh clean benchmark world for {} ({}/{})...",
            pass.label,
            pass.index,
            plan.passes.len(),
        );
        if let Some(entry) = progress.pass_statuses.get_mut(idx) {
            entry.state = PassExecutionState::Preparing;
        }
        let _ = progress_tx.send(progress.clone());

        // Delete any world state from previous pass and re-inject a fresh vanilla world
        let game_dir_world = game_dir.clone();
        let template_opt = options.benchmark_world_template.clone();
        let mc_ver_world = cluster.mc_version.clone();
        let versions_dir_pass = versions_dir.clone();
        // Not cancellable: a copy still running during cleanup would leave an unmarked save behind
        match tokio::task::spawn_blocking(move || {
            let _ = force_remove_injected_world_dir(&game_dir_world);
            inject_benchmark_world_with_versions_dir(
                &game_dir_world,
                template_opt.as_deref(),
                &mc_ver_world,
                versions_dir_pass.as_deref(),
            )
        })
        .await
        {
            Ok(Ok(world)) => {
                progress.world_source = Some(world.source.clone());
            }
            Ok(Err(err)) => {
                fatal_error = Some(format!("Could not create the benchmark world: {err}"));
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Failed;
                    entry.note = fatal_error.clone();
                }
                break;
            }
            Err(err) => {
                tracing::warn!(cluster_id, pass = %pass.id, error = %err, "world injection task panicked");
            }
        }

        if is_cancelled(&cancel_rx) {
            cancelled = true;
            break;
        }

        progress.phase = DiagnosticsPhase::PreparingPass;
        progress.status_message = format!(
            "Preparing {} ({}/{}) — syncing {} active / {} disabled mods...",
            pass.label,
            pass.index,
            plan.passes.len(),
            pass.enabled_mods.len(),
            pass.disabled_mods.len()
        );
        let _ = progress_tx.send(progress.clone());

        if let Err(err) = apply_pass_mod_state(&state, cluster_id, &restore_state, &pass).await {
            fatal_error = Some(format!("Failed to swap mods for {}: {err:#}", pass.label));
            if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                entry.state = PassExecutionState::Failed;
                entry.note = fatal_error.clone();
            }
            break;
        }

        if is_cancelled(&cancel_rx) {
            cancelled = true;
            if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                entry.state = PassExecutionState::Skipped;
                entry.note = Some("Cancelled by user".to_string());
            }
            break;
        }

        if plan.api_plan.vulkan_enabled
            && plan.api_plan.mechanism == VulkanToggleMechanism::NativeOptionsTxt
            && let Err(err) = write_diagnostics_graphics_backend(
                &game_dir,
                pass.graphics_backend,
                target_data_version,
            )
            .await
        {
            tracing::warn!(
                cluster_id,
                backend = %pass.graphics_backend,
                error = %err,
                "could not update preferredGraphicsBackend before pass"
            );
        }

        let legacy_hook = {
            let gd = game_dir.clone();
            let md = mods_dir.clone();
            let rt = route.clone();
            let pid = pass.id.clone();
            let dur = plan.sample_duration_secs;
            tokio::task::spawn_blocking(move || prepare_legacy_autojoin(&gd, &md, &rt, &pid, dur))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        };

        let pass_spark_jar = cluster_spark_jar.clone().filter(|p| p.is_file());
        let agent_prep = {
            let gd = game_dir.clone();
            let loader = cluster.mc_loader;
            let pid = pass.id.clone();
            let warmup = plan.warmup_secs;
            let dur = plan.sample_duration_secs;
            tokio::task::spawn_blocking(move || {
                prepare_pass_benchmark_agent_with_spark(
                    &gd,
                    loader,
                    &pid,
                    warmup,
                    dur,
                    pass_spark_jar.as_deref(),
                )
            })
            .await
            .ok()
            .and_then(Result::ok)
        };

        let (route_jvm_arg, mut extra_game_args) = launch_args_for_route(&route);
        if let Err(err) = write_options_fullscreen(&game_dir, true).await {
            tracing::debug!(cluster_id, error = %err, "could not set fullscreen:true in options.txt before pass");
        }
        ensure_fullscreen_game_arg(&mut extra_game_args);
        let merged_jvm_arg = merge_jvm_args(
            route_jvm_arg.as_deref(),
            agent_prep.as_ref().map(|a| a.jvm_args.as_str()),
        );

        progress.phase = DiagnosticsPhase::LaunchingPass;
        progress.status_message = format!(
            "Launching {} ({}/{}) with {}...",
            pass.label,
            pass.index,
            plan.passes.len(),
            pass.graphics_backend
        );
        if let Some(entry) = progress.pass_statuses.get_mut(idx) {
            entry.state = PassExecutionState::Running;
        }
        let _ = progress_tx.send(progress.clone());

        let launch_wall_time = SystemTime::now();
        let pass_start = Instant::now();
        let launch_outcome = tokio::select! {
            biased;
            () = wait_for_cancel(&mut cancel_rx) => None,
            res = launch_cluster_with_extra_args(
                &state,
                cluster_id,
                &account,
                true,
                merged_jvm_arg.as_deref(),
                &extra_game_args,
                None,
                true,
            ) => Some(res),
        };

        match launch_outcome {
            None => {
                if let Some(ref hook) = legacy_hook {
                    cleanup_legacy_autojoin(hook);
                }
                kill_cluster_game(&state, cluster_id).await;
                cancelled = true;
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Skipped;
                    entry.note = Some("Cancelled by user".to_string());
                }
                break;
            }
            Some(Err(err)) => {
                if let Some(ref hook) = legacy_hook {
                    cleanup_legacy_autojoin(hook);
                }
                let elapsed_secs = pass_start.elapsed().as_secs();
                let err_note = format!("Launch failed on {}: {err:#}", pass.label);
                let isolated_log_url = upload_isolated_pass_log(
                    &game_dir,
                    &cluster,
                    &pass.label,
                    Some(launch_wall_time),
                    options.auto_upload,
                    &mut cancel_rx,
                )
                .await;
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Failed;
                    entry.log_url = isolated_log_url.clone();
                    entry.duration_secs = Some(elapsed_secs);
                    entry.note = Some(err_note.clone());
                }
                if let Err(seq_err) = sequencer.record_result(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![err_note],
                    isolated_log_url,
                    f3_debug_lines: Vec::new(),
                }) {
                    fatal_error = Some(seq_err.to_string());
                    break;
                }
                progress.progress_pct = 20.0 + (idx as f32 + 1.0) * pass_span;
                let _ = progress_tx.send(progress.clone());
                continue;
            }
            Some(Ok(launched)) => {
                spawn_game_window_focus_task(Arc::clone(&state), cluster_id, launched.pid);
            }
        }

        progress.phase = DiagnosticsPhase::WaitingForGameExit;
        progress.progress_pct = 20.0 + (idx as f32 + 0.35) * pass_span;
        progress.status_message = format!(
            "{} is running automated {}s telemetry capture — confirmations & exit are handled automatically.",
            pass.label, plan.sample_duration_secs
        );
        let _ = progress_tx.send(progress.clone());

        let (wait_outcome, host_metrics) = wait_for_game_exit(
            &state,
            cluster_id,
            &pass.label,
            idx,
            pass_span,
            plan.warmup_secs,
            plan.sample_duration_secs,
            &route,
            &mut progress,
            &progress_tx,
            &mut cancel_rx,
        )
        .await;

        if let Some(ref hook) = legacy_hook {
            cleanup_legacy_autojoin(hook);
        }

        let timed_out_secs = match wait_outcome {
            GameWaitOutcome::Cancelled => {
                cancelled = true;
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Skipped;
                    entry.note = Some("Cancelled by user".to_string());
                }
                break;
            }
            GameWaitOutcome::Exited => None,
            GameWaitOutcome::TimedOut(secs) => Some(secs),
        };

        if idx + 1 < plan.passes.len() && wait_gpu_driver_cooldown(&mut cancel_rx).await {
            cancelled = true;
            break;
        }

        let elapsed_secs = pass_start.elapsed().as_secs();
        let (mut pass_result, primary_spark, isolated_log_url, recorded_avg_fps, recorded_low_fps) =
            collect_finished_pass_result(
                PassCollectionParams {
                    game_dir: &game_dir,
                    cluster: &cluster,
                    pass: &pass,
                    route: &route,
                    elapsed_secs,
                    launch_wall_time,
                    auto_upload: options.auto_upload,
                    host_metrics,
                },
                &mut cancel_rx,
            )
            .await;

        if let Some(timeout_secs) = timed_out_secs {
            pass_result.succeeded = false;
            pass_result.notes.insert(
                0,
                format!(
                    "Pass timed out after {timeout_secs}s (game hung during startup, capture, or shutdown) and was terminated automatically."
                ),
            );
        }

        let pass_succeeded = pass_result.succeeded;
        let pass_failure_note = if pass_succeeded {
            None
        } else {
            pass_result
                .notes
                .iter()
                .find(|n| n.contains("timed out") || n.contains("exited before"))
                .cloned()
                .or_else(|| pass_result.notes.last().cloned())
        };

        if let Err(err) = sequencer.record_result(pass_result) {
            fatal_error = Some(err.to_string());
            break;
        }

        progress.progress_pct = 20.0 + (idx as f32 + 1.0) * pass_span;
        if let Some(entry) = progress.pass_statuses.get_mut(idx) {
            entry.state = if pass_succeeded {
                PassExecutionState::Completed
            } else {
                PassExecutionState::Failed
            };
            entry.spark_url = primary_spark;
            entry.log_url = isolated_log_url;
            entry.avg_fps = recorded_avg_fps;
            entry.one_percent_low_fps = recorded_low_fps;
            entry.duration_secs = Some(elapsed_secs);
            if !pass_succeeded {
                entry.note = pass_failure_note;
            }
        }
        let _ = progress_tx.send(progress.clone());
    }

    // 5. Always restore original cluster state (mods, graphics backend, injected benchmark world & agent)
    progress.phase = DiagnosticsPhase::RestoringCluster;
    progress.progress_pct = 90.0;
    progress.status_message = "Restoring original mods, settings, and saves...".to_string();
    let _ = progress_tx.send(progress.clone());

    restore_cluster_state(&state, cluster_id, &restore_state).await;

    if cancelled {
        progress.phase = DiagnosticsPhase::Cancelled;
        progress.status_message =
            "Diagnostics cancelled. Original mods and world saves were restored.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    if let Some(err_msg) = fatal_error {
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(err_msg.clone());
        progress.status_message = format!(
            "Diagnostics stopped ({err_msg}). Original mods and world saves were restored."
        );
        let _ = progress_tx.send(progress);
        return;
    }

    // 6. Aggregate payload & auto-upload to mclo.gs + copy URL to clipboard (Module 3)
    let session = match sequencer.into_report() {
        Ok(report) => report,
        Err(err) => {
            progress.phase = DiagnosticsPhase::Failed;
            progress.error = Some(err.to_string());
            progress.status_message = "Failed to finalize benchmark session report.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    let any_succeeded = session.results.iter().any(|r| r.succeeded);
    let any_isolated_log = session.results.iter().any(|r| r.isolated_log_url.is_some());
    if !any_succeeded && !any_isolated_log && !session.results.is_empty() {
        let first_err = session
            .results
            .iter()
            .flat_map(|r| r.notes.iter())
            .next()
            .cloned()
            .unwrap_or_else(|| "All benchmark passes failed before producing telemetry or logs.".to_string());
        progress.phase = DiagnosticsPhase::Failed;
        progress.error = Some(first_err.clone());
        progress.status_message = format!(
            "Diagnostics stopped ({first_err}). Original mods and world saves were restored."
        );
        let _ = progress_tx.send(progress);
        return;
    }

    let payload = DiagnosticPayload::new(audit, config_report).with_benchmark_session(session);
    progress.bottleneck_insights = payload.analyze_bottlenecks();
    progress.remediation = compute_remediation_plan(
        &payload,
        configured_ram_mb,
        original_cluster_ram_override_mb,
        &game_dir,
        original_graphics_backend,
    );
    progress.rendered_preview = payload.render(options.payload_format).ok();

    if options.auto_upload {
        progress.phase = DiagnosticsPhase::UploadingReport;
        progress.progress_pct = 95.0;
        progress.status_message = "Uploading diagnostic report to api.mclo.gs/1/log...".to_string();
        let _ = progress_tx.send(progress.clone());

        match publish_report_cancellable(
            &payload,
            options.payload_format,
            options.copy_to_clipboard,
            &mut cancel_rx,
        )
        .await
        {
            Some(Ok(outcome)) => {
                let url = outcome.upload.url.clone();
                let copied = outcome.copied_to_clipboard;
                progress.phase = DiagnosticsPhase::Completed;
                progress.progress_pct = 100.0;
                progress.publish_outcome = Some(outcome);
                progress.status_message = if copied {
                    format!("Diagnostics complete! Uploaded to {url} and copied to clipboard.")
                } else {
                    format!("Diagnostics complete! Uploaded to {url}.")
                };

                let mut notice = state.services.events.notify("Performance Diagnostics Ready");
                notice = if copied {
                    notice.body(format!("Report uploaded & copied to clipboard: {url}"))
                } else {
                    notice.body(format!("Report uploaded to {url}"))
                };
                notice.link(url).send();
            }
            Some(Err(err)) => {
                progress.phase = DiagnosticsPhase::Failed;
                progress.error = Some(err.to_string());
                progress.status_message = format!(
                    "All passes completed, but mclo.gs upload failed: {err}"
                );
            }
            None => {
                progress.phase = DiagnosticsPhase::Cancelled;
                progress.status_message =
                    "Diagnostics cancelled during upload. Original mods and world saves were restored."
                        .to_string();
            }
        }
    } else {
        progress.phase = DiagnosticsPhase::Completed;
        progress.progress_pct = 100.0;
        progress.status_message = "Diagnostics complete (local report generated).".to_string();
    }

    let _ = progress_tx.send(progress);
}

enum ExternalShadowOutcome {
    Cancelled,
    Finished(Box<BenchmarkPassResult>, u64),
}

#[allow(clippy::too_many_arguments)]
async fn execute_external_shadow_pass(
    state: &Arc<LauncherState>,
    account: &MinecraftAccount,
    reference_cluster: &Cluster,
    configured_ram_mb: u32,
    target: &DetectedExternalTarget,
    pass: &BenchmarkPass,
    idx: usize,
    total_passes: usize,
    pass_span: f32,
    warmup_secs: u32,
    sample_duration_secs: u32,
    auto_upload: bool,
    benchmark_world_template: Option<&Path>,
    versions_dir: Option<&Path>,
    cluster_spark_jar: Option<&Path>,
    journal_path: Option<&Path>,
    progress: &mut DiagnosticsProgress,
    progress_tx: &watch::Sender<DiagnosticsProgress>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ExternalShadowOutcome {
    progress.current_pass_index = pass.index;
    progress.phase = DiagnosticsPhase::PreparingPass;
    progress.progress_pct = 20.0 + (idx as f32) * pass_span;
    progress.status_message = format!(
        "Mounting temporary cross-client shadow profile for '{}' ({}/{})...",
        target.name, pass.index, total_passes
    );
    if let Some(entry) = progress.pass_statuses.get_mut(idx) {
        entry.state = PassExecutionState::Preparing;
    }
    let _ = progress_tx.send(progress.clone());

    let global = state.settings.read().global_game_settings.clone();
    let shadow_kind = if target.loader == GameLoader::Vanilla {
        ClusterKind::Vanilla
    } else {
        ClusterKind::Modded
    };
    let short_name: String = target
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        .take(20)
        .collect();
    let shadow_ram_mb = target.mem_max.unwrap_or(configured_ram_mb);
    sweep_orphaned_shadow_cluster_dirs(state).await;
    let mut create_opts = CreateClusterOptions::new(
        format!("Diag Shadow {}", short_name.trim()),
        &target.mc_version,
        target.loader,
    )
    .kind(shadow_kind)
    .user_created(true)
    .modpack(true);
    create_opts.mc_loader_version = target.loader_version.clone();
    create_opts.mem_max = Some(shadow_ram_mb);

    let shadow_cluster = match state.clusters.create(&global, create_opts).await {
        Ok(c) => c,
        Err(err) => {
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!(
                        "Failed to create cross-client shadow profile for '{}': {err:#}",
                        target.name
                    )],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                }),
                0,
            );
        }
    };
    let shadow_id = shadow_cluster.id;
    let _shadow_guard = ShadowClusterGuard::enter(shadow_id);
    if let Ok(shadow_dir) = shadow_cluster.dir() {
        let _ = std::fs::write(shadow_dir.join(SHADOW_CLUSTER_MARKER), b"shadow\n");
    }
    let temp_profile_name = format!("__oneclient_diag_shadow_{shadow_id}");
    if let Some(jpath) = journal_path {
        let jp = jpath.to_path_buf();
        let tp = temp_profile_name.clone();
        let _ = tokio::task::spawn_blocking(move || {
            update_journal_shadow_state_sync(&jp, Some(shadow_id), Some(tp));
        })
        .await;
    }

    // Pin a dedicated temporary profile with fullscreen=true and all settings copied verbatim
    // from the external instance (RAM, Java runtime, JVM flags, environment variables).
    // Omit explicit windowed `resolution` when `force_fullscreen` is active so `--width/--height`
    // does not force windowed dimensions alongside `--fullscreen`.
    let mut profile_update = oneclient_cluster::ProfileUpdate {
        force_fullscreen: oneclient_common::patch::Patch::Set(true),
        mem_max: oneclient_common::patch::Patch::Set(shadow_ram_mb),
        ..Default::default()
    };
    let mut copied_java_desc = "OneClient managed default Java".to_string();
    if let Some(ref java_path) = target.java_path
        && let Some(resolved_exe) = register_external_java_runtime(state, java_path).await
    {
        copied_java_desc = resolved_exe.clone();
        profile_update.java_path = oneclient_common::patch::Patch::Set(resolved_exe);
    }
    if let Some(ref args) = target.jvm_args
        && let Some(cleaned) = strip_conflicting_shadow_jvm_args(args)
    {
        profile_update.launch_args = oneclient_common::patch::Patch::Set(cleaned);
    }
    if !target.env.is_empty() {
        let formatted_env = target
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        profile_update.launch_env = oneclient_common::patch::Patch::Set(formatted_env);
    }

    let mut copied_runtime_notes = vec![
        format!(
            "Copied cross-client source: {} — {} (MC {} {})",
            target.launcher_name, target.name, target.mc_version, target.loader
        ),
        format!(
            "Copied RAM: {} MiB ({})",
            shadow_ram_mb,
            if target.mem_max.is_some() {
                "from external instance"
            } else {
                "OneClient fallback"
            }
        ),
        format!("Copied Java: {}", redact_sensitive_paths(&copied_java_desc)),
    ];
    if let Some(ref args) = target.jvm_args
        && let Some(sanitized) = sanitize_profile_jvm_args(args)
    {
        copied_runtime_notes.push(format!("Copied JVM args: {sanitized}"));
    } else {
        copied_runtime_notes.push("Copied JVM args: None".to_string());
    }
    if !target.env.is_empty() {
        let keys = target
            .env
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        copied_runtime_notes.push(format!(
            "Copied env vars ({}): {keys}",
            target.env.len()
        ));
    }

    if let Err(err) = state
        .clusters
        .create_and_assign_profile(&global, shadow_id, &temp_profile_name)
        .await
    {
        tracing::warn!(shadow_id, error = %err, "failed to create temporary shadow profile");
    } else if let Err(err) = state
        .clusters
        .update_profile(shadow_id, profile_update)
        .await
    {
        tracing::warn!(shadow_id, error = %err, "failed to configure temporary shadow profile");
    }

    let shadow_cluster = state.clusters.get(shadow_id).await.unwrap_or(shadow_cluster);
    let inner_outcome = run_external_shadow_pass_inner(
        state,
        account,
        reference_cluster,
        &shadow_cluster,
        target,
        copied_runtime_notes,
        pass,
        idx,
        total_passes,
        pass_span,
        warmup_secs,
        sample_duration_secs,
        auto_upload,
        benchmark_world_template,
        versions_dir,
        cluster_spark_jar,
        progress,
        progress_tx,
        cancel_rx,
    )
    .await;

    cleanup_shadow_cluster(state, shadow_id, Some(&temp_profile_name)).await;
    if let Some(jpath) = journal_path {
        let jp = jpath.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || {
            update_journal_shadow_state_sync(&jp, None, None);
        })
        .await;
    }
    drop(_shadow_guard);
    inner_outcome
}

fn normalize_java_lookup_key(raw: &str) -> String {
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let unified = stripped.replace('\\', "/");
    if cfg!(windows) {
        unified.to_ascii_lowercase()
    } else {
        unified
    }
}

async fn register_external_java_runtime(
    state: &Arc<LauncherState>,
    java_path: &Path,
) -> Option<String> {
    if !java_path.exists() {
        return None;
    }
    let canonical = std::fs::canonicalize(java_path).unwrap_or_else(|_| java_path.to_path_buf());
    let clean_raw = canonical.to_string_lossy();
    let clean_path = PathBuf::from(clean_raw.strip_prefix(r"\\?\").unwrap_or(&clean_raw));

    let raw_key = normalize_java_lookup_key(&java_path.to_string_lossy());
    let canonical_key = normalize_java_lookup_key(&clean_path.to_string_lossy());

    if let Ok(existing) = state.java.list_runtimes().await
        && let Some(found) = existing.into_iter().find(|rt| {
            let rt_key = normalize_java_lookup_key(&rt.absolute_path);
            rt_key == canonical_key || rt_key == raw_key
        })
    {
        return Some(found.absolute_path);
    }

    if let Ok(runtime) = state.java.add_custom_runtime(clean_path.clone()).await {
        return Some(runtime.absolute_path);
    }
    if let Some(root) = clean_path.parent().and_then(Path::parent)
        && let Ok(runtime) = state.java.add_custom_runtime(root.to_path_buf()).await
    {
        return Some(runtime.absolute_path);
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn run_external_shadow_pass_inner(
    state: &Arc<LauncherState>,
    account: &MinecraftAccount,
    reference_cluster: &Cluster,
    shadow_cluster: &Cluster,
    target: &DetectedExternalTarget,
    mut copied_runtime_notes: Vec<String>,
    pass: &BenchmarkPass,
    idx: usize,
    total_passes: usize,
    pass_span: f32,
    warmup_secs: u32,
    sample_duration_secs: u32,
    auto_upload: bool,
    benchmark_world_template: Option<&Path>,
    versions_dir: Option<&Path>,
    cluster_spark_jar: Option<&Path>,
    progress: &mut DiagnosticsProgress,
    progress_tx: &watch::Sender<DiagnosticsProgress>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ExternalShadowOutcome {
    let shadow_game_dir = match shadow_cluster.game_dir() {
        Ok(dir) => dir,
        Err(err) => {
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!("Failed to resolve shadow game_dir: {err:#}")],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                }),
                0,
            );
        }
    };
    let shadow_mods_dir = match resolve_active_mods_dir(
        state,
        shadow_cluster,
        &shadow_game_dir,
        target.jvm_args.as_deref().unwrap_or(""),
    )
    .await
    {
        Ok(dir) => dir,
        Err(err) => {
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!("Failed to resolve shadow mods dir: {err:#}")],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                }),
                0,
            );
        }
    };

    let src_game_dir = target.game_dir.clone();
    let src_mods_dir_override = target.mods_dir_override.clone();
    let dst_game_dir = shadow_game_dir.clone();
    let dst_mods_dir = shadow_mods_dir.clone();
    let compatible_spark = cluster_spark_jar
        .filter(|_| {
            target.mc_version == reference_cluster.mc_version
                && target.loader == reference_cluster.mc_loader
        })
        .map(Path::to_path_buf);

    let mount_res = spawn_blocking_cancellable(cancel_rx, move || {
        mount_external_files_into_shadow(
            &src_game_dir,
            src_mods_dir_override.as_deref(),
            &dst_game_dir,
            &dst_mods_dir,
            compatible_spark.as_deref(),
        )
    })
    .await;

    let shadow_spark_jar = match mount_res {
        Err(()) => return ExternalShadowOutcome::Cancelled,
        Ok(Err(err)) => {
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!("Cross-client file mount task panicked: {err}")],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                }),
                0,
            );
        }
        Ok(Ok(Err(err))) => {
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!(
                        "Failed to copy external instance mods/options into shadow profile: {err}"
                    )],
                    isolated_log_url: None,
                    f3_debug_lines: Vec::new(),
                }),
                0,
            );
        }
        Ok(Ok(Ok(spark_opt))) => spark_opt,
    };

    let world_failure = |reason: String| {
        ExternalShadowOutcome::Finished(
            Box::new(BenchmarkPassResult {
                pass_id: pass.id.clone(),
                graphics_backend: pass.graphics_backend,
                succeeded: false,
                telemetry: SparkTelemetrySummary::default(),
                notes: vec![format!("Failed to prepare the benchmark world: {reason}")],
                isolated_log_url: None,
                f3_debug_lines: Vec::new(),
            }),
            0,
        )
    };
    let gd_world = shadow_game_dir.clone();
    let template_opt = benchmark_world_template.map(Path::to_path_buf);
    let mc_ver_world = target.mc_version.clone();
    let versions_dir_opt = versions_dir.map(Path::to_path_buf);
    match tokio::task::spawn_blocking(move || {
        let _ = force_remove_injected_world_dir(&gd_world);
        inject_benchmark_world_with_versions_dir(
            &gd_world,
            template_opt.as_deref(),
            &mc_ver_world,
            versions_dir_opt.as_deref(),
        )
    })
    .await
    {
        Ok(Ok(world)) => progress.world_source = Some(world.source),
        Ok(Err(err)) => return world_failure(err.to_string()),
        Err(err) => return world_failure(err.to_string()),
    }
    if is_cancelled(cancel_rx) {
        return ExternalShadowOutcome::Cancelled;
    }

    let route = resolve_auto_load_route(&target.mc_version, target.loader, BENCHMARK_WORLD_FOLDER);
    let legacy_hook = {
        let gd = shadow_game_dir.clone();
        let md = shadow_mods_dir.clone();
        let rt = route.clone();
        let pid = pass.id.clone();
        tokio::task::spawn_blocking(move || {
            prepare_legacy_autojoin(&gd, &md, &rt, &pid, sample_duration_secs)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
    };

    let agent_prep = {
        let gd = shadow_game_dir.clone();
        let loader = target.loader;
        let pid = pass.id.clone();
        tokio::task::spawn_blocking(move || {
            prepare_pass_benchmark_agent_with_spark(
                &gd,
                loader,
                &pid,
                warmup_secs,
                sample_duration_secs,
                shadow_spark_jar.as_deref(),
            )
        })
        .await
        .ok()
        .and_then(Result::ok)
    };

    if let Err(err) = write_options_fullscreen(&shadow_game_dir, true).await {
        tracing::debug!(shadow_id = shadow_cluster.id, error = %err, "could not set fullscreen:true in shadow options.txt");
    }
    let shadow_gd_patch = shadow_game_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = patch_cwb_fullscreen(&shadow_gd_patch);
        let _ = patch_spark_background_profiler_false(&shadow_gd_patch);
    })
    .await;

    let (route_jvm_arg, mut extra_game_args) = launch_args_for_route(&route);
    ensure_fullscreen_game_arg(&mut extra_game_args);
    let merged_jvm_arg = merge_jvm_args(
        route_jvm_arg.as_deref(),
        agent_prep.as_ref().map(|a| a.jvm_args.as_str()),
    );

    progress.phase = DiagnosticsPhase::LaunchingPass;
    progress.status_message = format!(
        "Launching {} ({}/{})...",
        pass.label, pass.index, total_passes
    );
    if let Some(entry) = progress.pass_statuses.get_mut(idx) {
        entry.state = PassExecutionState::Running;
    }
    let _ = progress_tx.send(progress.clone());

    let launch_wall_time = SystemTime::now();
    let pass_start = Instant::now();
    let launch_outcome = tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => None,
        res = launch_cluster_with_extra_args(
            state,
            shadow_cluster.id,
            account,
            true,
            merged_jvm_arg.as_deref(),
            &extra_game_args,
            None,
            true,
        ) => Some(res),
    };

    match launch_outcome {
        None => {
            if let Some(ref hook) = legacy_hook {
                cleanup_legacy_autojoin(hook);
            }
            kill_cluster_game(state, shadow_cluster.id).await;
            return ExternalShadowOutcome::Cancelled;
        }
        Some(Err(err)) => {
            if let Some(ref hook) = legacy_hook {
                cleanup_legacy_autojoin(hook);
            }
            let elapsed_secs = pass_start.elapsed().as_secs();
            let log_url = upload_isolated_pass_log(
                &shadow_game_dir,
                shadow_cluster,
                &pass.label,
                Some(launch_wall_time),
                auto_upload,
                cancel_rx,
            )
            .await;
            return ExternalShadowOutcome::Finished(
                Box::new(BenchmarkPassResult {
                    pass_id: pass.id.clone(),
                    graphics_backend: pass.graphics_backend,
                    succeeded: false,
                    telemetry: SparkTelemetrySummary::default(),
                    notes: vec![format!("Cross-client shadow pass launch failed: {err:#}")],
                    isolated_log_url: log_url,
                    f3_debug_lines: Vec::new(),
                }),
                elapsed_secs,
            );
        }
        Some(Ok(launched)) => {
            spawn_game_window_focus_task(Arc::clone(state), shadow_cluster.id, launched.pid);
        }
    }

    progress.phase = DiagnosticsPhase::WaitingForGameExit;
    progress.progress_pct = 20.0 + (idx as f32 + 0.35) * pass_span;
    progress.status_message = format!(
        "{} is running automated {}s telemetry capture...",
        pass.label, sample_duration_secs
    );
    let _ = progress_tx.send(progress.clone());

    let (wait_outcome, host_metrics) = wait_for_game_exit(
        state,
        shadow_cluster.id,
        &pass.label,
        idx,
        pass_span,
        warmup_secs,
        sample_duration_secs,
        &route,
        progress,
        progress_tx,
        cancel_rx,
    )
    .await;
    if let Some(ref hook) = legacy_hook {
        cleanup_legacy_autojoin(hook);
    }
    let timed_out_secs = match wait_outcome {
        GameWaitOutcome::Cancelled => return ExternalShadowOutcome::Cancelled,
        GameWaitOutcome::Exited => None,
        GameWaitOutcome::TimedOut(secs) => Some(secs),
    };

    if wait_gpu_driver_cooldown(cancel_rx).await {
        return ExternalShadowOutcome::Cancelled;
    }

    let elapsed_secs = pass_start.elapsed().as_secs();
    let (mut pass_result, _, _, _, _) = collect_finished_pass_result(
        PassCollectionParams {
            game_dir: &shadow_game_dir,
            cluster: shadow_cluster,
            pass,
            route: &route,
            elapsed_secs,
            launch_wall_time,
            auto_upload,
            host_metrics,
        },
        cancel_rx,
    )
    .await;
    if let Some(timeout_secs) = timed_out_secs {
        pass_result.succeeded = false;
        copied_runtime_notes.insert(
            0,
            format!(
                "Cross-client pass timed out after {timeout_secs}s (game hung during startup, capture, or shutdown) and was terminated automatically."
            ),
        );
    }
    copied_runtime_notes.extend(pass_result.notes);
    pass_result.notes = copied_runtime_notes;

    ExternalShadowOutcome::Finished(Box::new(pass_result), elapsed_secs)
}

async fn cleanup_shadow_cluster(
    state: &Arc<LauncherState>,
    shadow_id: i64,
    temp_profile_name: Option<&str>,
) {
    kill_cluster_game(state, shadow_id).await;
    let shadow_dir = state
        .clusters
        .get(shadow_id)
        .await
        .ok()
        .and_then(|c| c.dir().ok());
    if let Err(err) = state.clusters.delete(shadow_id, true).await {
        tracing::warn!(shadow_id, error = %err, "failed to delete temporary cross-client shadow cluster");
    }
    if let Some(dir) = shadow_dir {
        for _ in 0..10 {
            if !dir.exists() {
                break;
            }
            if tokio::fs::remove_dir_all(&dir).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
    if let Some(profile_name) = temp_profile_name {
        let _ = oneclient_cluster::profiles::delete_named_profile(&state.services.db, profile_name)
            .await;
    }
    sweep_orphaned_shadow_cluster_dirs(state).await;
}

async fn sweep_orphaned_shadow_cluster_dirs(state: &Arc<LauncherState>) {
    let known_folders: HashSet<String> = state
        .clusters
        .list()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.folder_name)
        .collect();
    let Ok(clusters_root) = paths::clusters_dir() else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        sweep_orphaned_shadow_dirs_sync(&clusters_root, &known_folders);
    })
    .await;
}

fn sweep_orphaned_shadow_dirs_sync(clusters_root: &Path, known_folders: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(clusters_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let folder_name = entry.file_name().to_string_lossy().into_owned();
        if !folder_name.starts_with("Diag Shadow ") || known_folders.contains(&folder_name) {
            continue;
        }
        let has_marker = path.join(SHADOW_CLUSTER_MARKER).is_file()
            || path.join(oneclient_diagnostics::BENCHMARK_TELEMETRY_FILE).is_file();
        if has_marker {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn list_top_level_jar_names(mods_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(mods_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            name.to_ascii_lowercase().ends_with(".jar").then_some(name)
        })
        .collect();
    names.sort();
    names
}

fn mount_external_files_into_shadow(
    src_game_dir: &Path,
    src_mods_override: Option<&Path>,
    dst_game_dir: &Path,
    dst_mods_dir: &Path,
    fallback_spark_jar: Option<&Path>,
) -> std::io::Result<Option<PathBuf>> {
    std::fs::create_dir_all(dst_game_dir)?;
    std::fs::create_dir_all(dst_mods_dir)?;

    let src_options = src_game_dir.join("options.txt");
    if src_options.is_file() {
        let _ = std::fs::copy(&src_options, dst_game_dir.join("options.txt"));
    }

    let src_config = src_game_dir.join("config");
    if src_config.is_dir() {
        copy_dir_shallow_and_configs(&src_config, &dst_game_dir.join("config"), 2);
    }

    let mut found_spark_jar: Option<PathBuf> = None;
    let src_mods = src_mods_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| src_game_dir.join("mods"));
    if src_mods.is_dir()
        && let Ok(entries) = std::fs::read_dir(&src_mods)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".jar") {
                continue;
            }
            let dest = dst_mods_dir.join(&name);
            let _ = std::fs::copy(&path, &dest);
            if name.to_ascii_lowercase().contains("spark") {
                found_spark_jar = Some(dest);
            }
        }
    }

    if found_spark_jar.is_none()
        && let Some(spark_src) = fallback_spark_jar
        && spark_src.is_file()
        && let Some(file_name) = spark_src.file_name()
    {
        let dest = dst_mods_dir.join(file_name);
        if std::fs::copy(spark_src, &dest).is_ok() {
            found_spark_jar = Some(dest);
        }
    }

    Ok(found_spark_jar)
}

fn copy_dir_shallow_and_configs(src: &Path, dst: &Path, depth_left: usize) {
    let Ok(entries) = std::fs::read_dir(src) else {
        return;
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let path = entry.path();
        let dest_path = dst.join(entry.file_name());
        if path.is_file() {
            let _ = std::fs::copy(&path, &dest_path);
        } else if path.is_dir() && depth_left > 0 {
            copy_dir_shallow_and_configs(&path, &dest_path, depth_left - 1);
        }
    }
}

async fn detect_external_targets(
    cluster_mc_version: &str,
    cluster_loader: GameLoader,
) -> Vec<DetectedExternalTarget> {
    crate::diagnostics_external::detect_all_external_targets(cluster_mc_version, cluster_loader)
        .await
}

async fn find_cluster_spark_jar(
    state: &Arc<LauncherState>,
    mods_dir: &Path,
    mods: &[ModEntry],
    restore_state: &ModRestoreState,
) -> Option<PathBuf> {
    if let Ok(mut entries) = tokio::fs::read_dir(mods_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".jar") && name.contains("spark") && entry.path().is_file() {
                return Some(entry.path());
            }
        }
    }

    for m in mods {
        let lower = format!("{} {}", m.id, m.file_name).to_ascii_lowercase();
        if !lower.contains("spark") {
            continue;
        }
        let disk = mods_dir.join(&m.file_name);
        if disk.is_file() {
            return Some(disk);
        }
        if let Some((_, hash, _)) = restore_state
            .linked_artifacts
            .iter()
            .find(|(id, _, _)| id == &m.id)
            && let Ok(Some(row)) = artifact_dao::get_artifact_by_hash(&state.services.db, hash).await
            && let Ok(path) = artifact_absolute_path(&row.path)
            && path.is_file()
        {
            return Some(path);
        }
    }
    None
}

struct PassCollectionParams<'a> {
    game_dir: &'a Path,
    cluster: &'a Cluster,
    pass: &'a BenchmarkPass,
    route: &'a AutoLoadRoute,
    elapsed_secs: u64,
    launch_wall_time: SystemTime,
    auto_upload: bool,
    host_metrics: HostPassMetrics,
}

async fn collect_finished_pass_result(
    params: PassCollectionParams<'_>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> (
    BenchmarkPassResult,
    Option<String>,
    Option<String>,
    Option<f32>,
    Option<f32>,
) {
    let PassCollectionParams {
        game_dir,
        cluster,
        pass,
        route,
        elapsed_secs,
        launch_wall_time,
        auto_upload,
        host_metrics,
    } = params;
    let gd_tel = game_dir.to_path_buf();
    let recorded = tokio::task::spawn_blocking(move || {
        let metrics = read_pass_telemetry(&gd_tel);
        let _ = force_remove_injected_world_dir(&gd_tel);
        metrics
    })
    .await
    .ok()
    .flatten();

    let (raw_log, spark_urls) =
        read_pass_log_and_spark_urls(game_dir, cluster, Some(launch_wall_time)).await;
    let primary_spark = spark_urls.last().cloned();
    let isolated_log_url = if auto_upload {
        upload_log_text_to_mclogs(raw_log.as_deref(), &pass.label, cancel_rx).await
    } else {
        None
    };

    let requires_telemetry = !matches!(route.strategy, AutoLoadStrategy::ManualFallback { .. });
    let succeeded = !requires_telemetry || recorded.is_some();

    let mut notes = vec![format!("Completed in {elapsed_secs}s")];
    if !succeeded {
        notes.push(
            "Game exited before completing telemetry capture — check isolated log for crash details."
                .to_string(),
        );
    }
    if let Some(ref m) = recorded
        && let Some(fps) = m.avg_fps
    {
        notes.push(format!("Avg FPS: {fps:.1}"));
    }
    if let Some(ref url) = primary_spark {
        notes.push(format!("Captured Spark report: {url}"));
    }
    if let Some(ref log_url) = isolated_log_url {
        notes.push(format!("Isolated latest.log: {log_url}"));
    }
    if let (Some(cpu_avg), Some(cpu_peak), Some(min_free)) = (
        host_metrics.cpu_avg_pct,
        host_metrics.cpu_peak_pct,
        host_metrics.min_available_ram_mb,
    ) {
        notes.push(format!(
            "Host 1 Hz telemetry: CPU avg {cpu_avg:.0}% (peak {cpu_peak:.0}%), min free RAM {min_free} MiB"
        ));
    }

    let telemetry = SparkTelemetrySummary {
        spark_report_url: primary_spark.clone(),
        avg_fps: recorded.as_ref().and_then(|m| m.avg_fps),
        one_percent_low_fps: recorded.as_ref().and_then(|m| m.one_percent_low_fps),
        zero_point_one_percent_low_fps: recorded
            .as_ref()
            .and_then(|m| m.zero_point_one_percent_low_fps),
        frame_time_p95_ms: recorded.as_ref().and_then(|m| m.frame_time_p95_ms),
        frame_time_p99_ms: recorded.as_ref().and_then(|m| m.frame_time_p99_ms),
        stutter_count_33ms: recorded.as_ref().and_then(|m| m.stutter_count_33ms),
        stutter_count_50ms: recorded.as_ref().and_then(|m| m.stutter_count_50ms),
        mspt_avg: recorded.as_ref().and_then(|m| m.mspt_avg),
        gc_pause_ms_max: recorded.as_ref().and_then(|m| m.gc_pause_ms_max),
        peak_heap_mb: recorded.as_ref().and_then(|m| m.peak_heap_mb),
        peak_process_rss_mb: host_metrics.peak_process_rss_mb,
        host_cpu_avg_pct: host_metrics.cpu_avg_pct,
        host_cpu_peak_pct: host_metrics.cpu_peak_pct,
        host_min_available_ram_mb: host_metrics.min_available_ram_mb,
    };
    let recorded_avg_fps = telemetry.avg_fps;
    let recorded_low_fps = telemetry.one_percent_low_fps;
    let f3_debug_lines = recorded.map_or_else(Vec::new, |m| m.f3_debug_lines);

    let result = BenchmarkPassResult {
        pass_id: pass.id.clone(),
        graphics_backend: pass.graphics_backend,
        succeeded,
        telemetry,
        notes,
        isolated_log_url: isolated_log_url.clone(),
        f3_debug_lines,
    };

    (
        result,
        primary_spark,
        isolated_log_url,
        recorded_avg_fps,
        recorded_low_fps,
    )
}

async fn read_pass_log_and_spark_urls(
    game_dir: &Path,
    cluster: &Cluster,
    launch_wall_time: Option<SystemTime>,
) -> (Option<String>, Vec<String>) {
    let mut candidate_logs = Vec::new();
    if let Ok(cluster_dir) = cluster.dir() {
        candidate_logs.push(cluster_dir.join("logs").join("latest.log"));
    }
    let game_log = game_dir.join("logs").join("latest.log");
    if !candidate_logs.contains(&game_log) {
        candidate_logs.push(game_log);
    }

    let mut best_latest: Option<(SystemTime, String)> = None;
    for path in candidate_logs {
        if !is_log_fresh_since_launch(&path, launch_wall_time) {
            continue;
        }
        let Ok(text) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let modified = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best_latest
            .as_ref()
            .is_none_or(|(prev_mod, _)| modified > *prev_mod)
        {
            best_latest = Some((modified, text));
        }
    }
    let latest_text = best_latest.map(|(_, text)| text);
    let output_text = match cluster_output_log(cluster) {
        Ok(path) => tokio::fs::read_to_string(&path)
            .await
            .ok()
            .filter(|s| !s.trim().is_empty()),
        Err(_) => None,
    };

    let mut urls = Vec::new();
    if let Some(ref txt) = output_text {
        for url in extract_spark_urls_from_log(txt) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    if let Some(ref txt) = latest_text {
        for url in extract_spark_urls_from_log(txt) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }

    (latest_text.or(output_text), urls)
}

fn is_log_fresh_since_launch(log_path: &Path, launch_wall_time: Option<SystemTime>) -> bool {
    let Some(cutoff_base) = launch_wall_time else {
        return true;
    };
    let Ok(meta) = std::fs::metadata(log_path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return true;
    };
    let cutoff = cutoff_base
        .checked_sub(Duration::from_secs(2))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    modified >= cutoff
}

async fn upload_isolated_pass_log(
    game_dir: &Path,
    cluster: &Cluster,
    pass_label: &str,
    launch_wall_time: Option<SystemTime>,
    auto_upload: bool,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Option<String> {
    if !auto_upload {
        return None;
    }
    let (raw_log, _) = read_pass_log_and_spark_urls(game_dir, cluster, launch_wall_time).await;
    upload_log_text_to_mclogs(raw_log.as_deref(), pass_label, cancel_rx).await
}

async fn upload_log_text_to_mclogs(
    raw_log: Option<&str>,
    pass_label: &str,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Option<String> {
    let raw = raw_log?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let formatted = format!("# OneLauncher Isolated Game Log - {pass_label}\n{trimmed}");
    let sanitized = redact_sensitive_paths(&formatted);

    let outcome = tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => return None,
        res = upload_to_mclogs(&sanitized) => res,
    };
    match outcome {
        Ok(res) => Some(res.url),
        Err(err) => {
            tracing::warn!(pass = pass_label, error = %err, "isolated pass latest.log upload to mclo.gs failed");
            None
        }
    }
}

fn merge_jvm_args(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a.map(str::trim).filter(|s| !s.is_empty()), b.map(str::trim).filter(|s| !s.is_empty())) {
        (Some(x), Some(y)) => Some(format!("{x} {y}")),
        (Some(x), None) => Some(x.to_string()),
        (None, Some(y)) => Some(y.to_string()),
        (None, None) => None,
    }
}

fn launch_args_for_route(route: &AutoLoadRoute) -> (Option<String>, Vec<String>) {
    match &route.strategy {
        AutoLoadStrategy::NativeQuickPlay { game_args, .. } => (None, game_args.clone()),
        AutoLoadStrategy::LegacyAutoJoinMod { jvm_arg, .. } => (Some(jvm_arg.clone()), Vec::new()),
        AutoLoadStrategy::ManualFallback { .. } => (None, Vec::new()),
    }
}

fn is_cancelled(cancel_rx: &watch::Receiver<bool>) -> bool {
    *cancel_rx.borrow()
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

async fn spawn_blocking_cancellable<T, F>(
    cancel_rx: &mut watch::Receiver<bool>,
    work: F,
) -> Result<Result<T, tokio::task::JoinError>, ()>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    if *cancel_rx.borrow() {
        return Err(());
    }
    let mut handle = tokio::task::spawn_blocking(work);
    tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => {
            handle.abort();
            Err(())
        }
        res = &mut handle => Ok(res),
    }
}

async fn publish_report_cancellable(
    payload: &DiagnosticPayload,
    format: PayloadFormat,
    copy_url: bool,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Option<Result<PublishOutcome, oneclient_diagnostics::UploadError>> {
    let rendered = match payload.render(format) {
        Ok(text) => text,
        Err(err) => return Some(Err(oneclient_diagnostics::UploadError::Serialization(err))),
    };
    let payload_bytes = rendered.len();

    let upload_res = tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => return None,
        res = upload_to_mclogs(&rendered) => res,
    };

    let upload = match upload_res {
        Ok(upload) => upload,
        Err(err) => return Some(Err(err)),
    };

    let (copied_to_clipboard, clipboard_error) = if copy_url {
        let url_for_clip = upload.url.clone();
        match tokio::task::spawn_blocking(move || copy_to_clipboard(&url_for_clip)).await {
            Ok(Ok(())) => (true, None),
            Ok(Err(err)) => {
                tracing::warn!(error = %err, url = %upload.url, "failed to copy mclo.gs URL to clipboard");
                (false, Some(err.to_string()))
            }
            Err(err) => (false, Some(err.to_string())),
        }
    } else {
        (false, None)
    };

    Some(Ok(PublishOutcome {
        upload,
        copied_to_clipboard,
        clipboard_error,
        format,
        payload_bytes,
    }))
}

async fn kill_cluster_game(state: &Arc<LauncherState>, cluster_id: i64) {
    if state.games.is_active(cluster_id) {
        let _ = state.games.kill(cluster_id);
        let deadline = Instant::now() + KILL_WAIT_TIMEOUT;
        while state.games.is_active(cluster_id) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct HostPassMetrics {
    peak_process_rss_mb: Option<u64>,
    cpu_avg_pct: Option<f32>,
    cpu_peak_pct: Option<f32>,
    min_available_ram_mb: Option<u64>,
}

struct HostPassSampler {
    system: System,
    java_pid: Option<u32>,
    peak_process_rss_mb: Option<u64>,
    cpu_sum: f64,
    cpu_samples: u32,
    cpu_peak: f32,
    min_available_ram_mb: Option<u64>,
}

impl HostPassSampler {
    fn new() -> Self {
        let system = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
                .with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        Self {
            system,
            java_pid: None,
            peak_process_rss_mb: None,
            cpu_sum: 0.0,
            cpu_samples: 0,
            cpu_peak: 0.0,
            min_available_ram_mb: None,
        }
    }

    fn sample(&mut self, game_pid: Option<u32>) {
        // A launch wrapper such as gamescope keeps the pid and runs Java as its child
        self.java_pid = self
            .java_pid
            .or_else(|| find_java(game_pid?).map(|(pid, _)| pid));
        if let Some(pid) = self.java_pid.map(Pid::from_u32) {
            self.system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_memory(),
            );
            let rss_mb = self
                .system
                .process(pid)
                .map(|p| p.memory() / (1024 * 1024));
            self.peak_process_rss_mb = self.peak_process_rss_mb.max(rss_mb);
        }
        self.system.refresh_cpu_usage();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let cpu = self.system.global_cpu_usage();
        let avail_mb = self.system.available_memory() / (1024 * 1024);
        self.record_sample(cpu, avail_mb);
    }

    fn record_sample(&mut self, cpu_pct: f32, available_ram_mb: u64) {
        if cpu_pct.is_finite() {
            let clamped = cpu_pct.clamp(0.0, 100.0);
            self.cpu_sum += f64::from(clamped);
            self.cpu_samples = self.cpu_samples.saturating_add(1);
            if clamped > self.cpu_peak {
                self.cpu_peak = clamped;
            }
        }
        self.min_available_ram_mb = Some(match self.min_available_ram_mb {
            Some(prev) => prev.min(available_ram_mb),
            None => available_ram_mb,
        });
    }

    fn finish(self) -> HostPassMetrics {
        let (cpu_avg_pct, cpu_peak_pct) = if self.cpu_samples > 0 {
            (
                Some((self.cpu_sum / f64::from(self.cpu_samples)) as f32),
                Some(self.cpu_peak),
            )
        } else {
            (None, None)
        };
        HostPassMetrics {
            peak_process_rss_mb: self.peak_process_rss_mb,
            cpu_avg_pct,
            cpu_peak_pct,
            min_available_ram_mb: self.min_available_ram_mb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GameWaitOutcome {
    Exited,
    Cancelled,
    TimedOut(u64),
}

fn pass_watchdog_timeout(
    route: &AutoLoadRoute,
    warmup_secs: u32,
    sample_duration_secs: u32,
) -> Duration {
    if matches!(route.strategy, AutoLoadStrategy::ManualFallback { .. }) {
        MANUAL_PASS_WATCHDOG_TIMEOUT
    } else {
        Duration::from_secs(
            u64::from(warmup_secs)
                .saturating_add(u64::from(sample_duration_secs))
                .saturating_add(PASS_STARTUP_AND_EXIT_SLACK_SECS),
        )
    }
}

fn interpolate_pass_running_progress(
    idx: usize,
    pass_span: f32,
    elapsed_secs: u64,
    warmup_secs: u32,
    sample_duration_secs: u32,
) -> f32 {
    let expected_secs = (f32::from(warmup_secs as u16) + f32::from(sample_duration_secs as u16) + 35.0)
        .max(10.0);
    let ratio = (elapsed_secs as f32 / expected_secs).clamp(0.0, 1.0);
    let sub_span = 0.35 + 0.55 * ratio;
    20.0 + (idx as f32 + sub_span) * pass_span
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_game_exit(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    pass_label: &str,
    idx: usize,
    pass_span: f32,
    warmup_secs: u32,
    sample_duration_secs: u32,
    route: &AutoLoadRoute,
    progress: &mut DiagnosticsProgress,
    progress_tx: &watch::Sender<DiagnosticsProgress>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> (GameWaitOutcome, HostPassMetrics) {
    let started = Instant::now();
    let mut last_ui_tick = Instant::now();
    let mut sampler = HostPassSampler::new();
    let watchdog_timeout = pass_watchdog_timeout(route, warmup_secs, sample_duration_secs);
    let is_manual = matches!(route.strategy, AutoLoadStrategy::ManualFallback { .. });

    loop {
        if *cancel_rx.borrow() {
            kill_cluster_game(state, cluster_id).await;
            return (GameWaitOutcome::Cancelled, sampler.finish());
        }
        if !state.games.is_active(cluster_id) {
            return (GameWaitOutcome::Exited, sampler.finish());
        }
        let elapsed = started.elapsed();
        if elapsed >= watchdog_timeout {
            tracing::warn!(
                cluster_id,
                pass = pass_label,
                timeout_secs = watchdog_timeout.as_secs(),
                "benchmark pass exceeded watchdog timeout; terminating hung game process"
            );
            kill_cluster_game(state, cluster_id).await;
            return (GameWaitOutcome::TimedOut(elapsed.as_secs()), sampler.finish());
        }

        if last_ui_tick.elapsed() >= Duration::from_secs(1) {
            last_ui_tick = Instant::now();
            sampler.sample(state.games.pid(cluster_id));
            let secs = elapsed.as_secs();
            progress.progress_pct = interpolate_pass_running_progress(
                idx,
                pass_span,
                secs,
                warmup_secs,
                sample_duration_secs,
            );
            progress.status_message = if is_manual {
                format!(
                    "{pass_label} is running ({secs}s elapsed) — close Minecraft when ready to continue."
                )
            } else {
                format!(
                    "{pass_label} — running automated {sample_duration_secs}s telemetry capture ({secs}s elapsed)..."
                )
            };
            let _ = progress_tx.send(progress.clone());
        }

        tokio::select! {
            biased;
            () = wait_for_cancel(cancel_rx) => {
                kill_cluster_game(state, cluster_id).await;
                return (GameWaitOutcome::Cancelled, sampler.finish());
            }
            _ = tokio::time::sleep(EXIT_POLL_INTERVAL) => {}
        }
    }
}

/// Computes opt-in, reversible one-click safe fixes from completed diagnostics telemetry.
fn compute_remediation_plan(
    payload: &DiagnosticPayload,
    configured_ram_mb: u32,
    original_cluster_override_mb: Option<u32>,
    game_dir: &Path,
    original_graphics_backend: GraphicsBackend,
) -> DiagnosticsRemediationPlan {
    let ram = &payload.environment.ram_advice;
    let ram_fix = if matches!(
        ram.status,
        RamAllocationStatus::Excessive
            | RamAllocationStatus::TooLow
            | RamAllocationStatus::SubOptimalHigh
    ) && ram.recommended_mb != configured_ram_mb
    {
        Some(RamFixSuggestion {
            current_mb: configured_ram_mb,
            recommended_mb: ram.recommended_mb,
            original_cluster_override_mb,
            reason: ram.summary.clone(),
        })
    } else {
        None
    };

    let mut graphics_backend_fix = None;
    if let Some(plan) = &payload.benchmark_plan
        && plan.api_plan.mechanism == VulkanToggleMechanism::NativeOptionsTxt
    {
        for res in &payload.benchmark_results {
            if !res.succeeded {
                continue;
            }
            let base_id = plan
                .passes
                .iter()
                .find(|p| p.id == res.pass_id)
                .and_then(|p| match &p.kind {
                    BenchmarkPassKind::ApiComparison { base_pass_id } => {
                        Some(base_pass_id.as_str())
                    }
                    _ => None,
                });
            let Some(base_id) = base_id else {
                continue;
            };
            // The fix changes the user's normal profile, so a reduced mod set can't recommend it
            if !plan.passes.iter().any(|p| {
                p.id == base_id
                    && matches!(
                        p.kind,
                        BenchmarkPassKind::StandardCurrent | BenchmarkPassKind::AdvancedCurrent
                    )
            }) {
                continue;
            }
            let Some(base_res) = payload
                .benchmark_results
                .iter()
                .find(|r| r.pass_id == base_id && r.succeeded)
            else {
                continue;
            };
            let (Some(base_fps), Some(cmp_fps)) =
                (base_res.telemetry.avg_fps, res.telemetry.avg_fps)
            else {
                continue;
            };
            if base_fps <= 0.0 || cmp_fps <= 0.0 {
                continue;
            }

            let (winner_backend, winner_fps, loser_fps) = if cmp_fps >= base_fps {
                (res.graphics_backend, cmp_fps, base_fps)
            } else {
                (base_res.graphics_backend, base_fps, cmp_fps)
            };
            let diff = winner_fps - loser_fps;
            let gain_pct = (diff / loser_fps) * 100.0;
            if gain_pct >= 10.0
                && diff >= 10.0
                && winner_backend != original_graphics_backend
                && matches!(
                    winner_backend,
                    GraphicsBackend::OpenGl | GraphicsBackend::Vulkan
                )
            {
                graphics_backend_fix = Some(GraphicsBackendFixSuggestion {
                    game_dir: game_dir.to_path_buf(),
                    original_backend: original_graphics_backend,
                    recommended_backend: winner_backend,
                    winner_avg_fps: winner_fps,
                    baseline_avg_fps: loser_fps,
                    gain_pct,
                });
                break;
            }
        }
    }

    DiagnosticsRemediationPlan {
        ram_fix,
        graphics_backend_fix,
    }
}

/// Safely applies a recommended `preferredGraphicsBackend` change to a Minecraft `26.2+` cluster's
/// `options.txt` (including fresh or shared-directory `options.txt` files) when the cluster is idle.
pub async fn apply_diagnostics_graphics_backend_fix(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    backend: GraphicsBackend,
) -> LauncherResult<()> {
    if state.games.is_active(cluster_id) || is_diagnostics_active_cluster(cluster_id) {
        return Err(std::io::Error::other(
            "Close Minecraft and wait for diagnostics to finish before changing the graphics backend.",
        )
        .into());
    }

    let cluster = state.clusters.get(cluster_id).await?;
    let game_dir = cluster.game_dir()?;
    if state
        .games
        .dir_in_use_by(&game_dir, Some(cluster_id))
        .or_else(|| is_diagnostics_active_game_dir(&game_dir, Some(cluster_id)))
        .is_some()
    {
        return Err(std::io::Error::other(
            "Shared game directory is currently in use by another running instance.",
        )
        .into());
    }

    let versions_dir = paths::versions_dir().ok();
    let target_data_version =
        resolve_world_version_spec(&cluster.mc_version, versions_dir.as_deref()).data_version;
    write_diagnostics_graphics_backend(&game_dir, backend, target_data_version).await?;
    Ok(())
}

fn strip_conflicting_shadow_jvm_args(raw: &str) -> Option<String> {
    let kept: Vec<&str> = raw
        .split_whitespace()
        .filter(|tok| {
            let unquoted = tok.trim_matches('"');
            let lower = unquoted.to_ascii_lowercase();
            !(lower.starts_with("-dfabric.modsfolder=")
                || lower.starts_with("-dfabric.addmods=")
                || lower.starts_with("-dloader.addmods="))
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join(" "))
}

async fn resolve_active_mods_dir(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    game_dir: &Path,
    custom_args: &str,
) -> LauncherResult<PathBuf> {
    let effective_loader_version = if let Some(pinned) = cluster.mc_loader_version.clone() {
        Some(pinned)
    } else if matches!(cluster.mc_loader, GameLoader::Fabric | GameLoader::Ornithe) {
        match crate::clusters::prepare::resolved_loader_version(state, cluster).await {
            Ok(Some(resolved)) => Some(resolved),
            _ if cluster.dir().ok().is_some_and(|d| d.join("mods").is_dir())
                || !cluster.is_isolated() =>
            {
                Some("0.18.0".to_string())
            }
            _ => None,
        }
    } else {
        None
    };

    if uses_cluster_mods_folder(
        cluster.mc_loader,
        effective_loader_version.as_deref(),
        custom_args,
    ) {
        Ok(paths::cluster_mods_dir(&cluster.folder_name)?)
    } else {
        Ok(game_dir.join(ContentType::Mod.folder_name()))
    }
}

async fn write_diagnostics_graphics_backend(
    game_dir: &Path,
    backend: GraphicsBackend,
    mc_data_version: Option<i32>,
) -> std::io::Result<()> {
    if write_graphics_backend(game_dir, backend).await.is_ok() {
        return Ok(());
    }

    let options_path = game_dir.join("options.txt");
    let existing = match tokio::fs::read_to_string(&options_path).await {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let line_ending = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let serialized = serde_json::to_string(&backend).map_err(std::io::Error::other)?;
    let target_backend_line = format!("preferredGraphicsBackend:{serialized}");

    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let mut found_backend = false;
    let mut found_version = false;

    for line in &mut lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("preferredGraphicsBackend:") {
            *line = target_backend_line.clone();
            found_backend = true;
        } else if let Some(raw_ver) = trimmed.strip_prefix("version:") {
            found_version = true;
            if let Some(dv) = mc_data_version
                && raw_ver.trim().parse::<i32>().is_ok_and(|cur| cur < dv)
            {
                *line = format!("version:{dv}");
            }
        }
    }

    if !found_version
        && let Some(dv) = mc_data_version
    {
        lines.insert(0, format!("version:{dv}"));
    }
    if !found_backend {
        lines.push(target_backend_line);
    }

    let mut output = lines.join(line_ending);
    if !output.is_empty() {
        output.push_str(line_ending);
    }
    if let Some(parent) = options_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&options_path, output).await
}

async fn collect_cluster_mods(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    mods_dir: &Path,
) -> (
    Vec<ModEntry>,
    Vec<(String, String, bool)>,
    Vec<(String, PathBuf, bool)>,
) {
    let ctx = state.services.content();
    let linked: Vec<LinkedArtifactInfo> =
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|info| info.content_type == ContentType::Mod)
            .collect();

    let bundle_tracked_rows = if cluster.uses_bundles() {
        cluster_bundle_dao::list_bundle_tracked(&state.services.db, cluster.id)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let bundle_tracked_hashes: HashSet<String> = bundle_tracked_rows
        .iter()
        .map(|row| row.hash.clone())
        .collect();
    let bundle_tracked_files: HashSet<String> = bundle_tracked_rows
        .iter()
        .map(|row| row.cluster_file_name.to_ascii_lowercase())
        .collect();

    let mut mods = Vec::new();
    let mut linked_restore = Vec::new();
    let mut tracked_file_names = HashSet::new();
    let mut pending_jar_paths = Vec::with_capacity(linked.len());

    for info in &linked {
        let on_disk = mods_dir.join(&info.cluster_file_name);
        let on_disk_disabled = PathBuf::from(format!("{}.disabled", on_disk.display()));
        let jar_path = if on_disk.is_file() {
            Some(on_disk)
        } else if on_disk_disabled.is_file() {
            Some(on_disk_disabled)
        } else if let Ok(Some(row)) =
            artifact_dao::get_artifact_by_hash(&state.services.db, &info.hash).await
        {
            artifact_absolute_path(&row.path).ok().filter(|p| p.is_file())
        } else {
            None
        };
        pending_jar_paths.push(jar_path);
    }

    let inspected_linked =
        tokio::task::spawn_blocking(move || inspect_mod_jars_parallel(&pending_jar_paths))
            .await
            .unwrap_or_default();

    for (idx, info) in linked.into_iter().enumerate() {
        let parsed_meta = inspected_linked.get(idx).and_then(Clone::clone);
        let id = format!("artifact:{}", info.hash);
        let display_name = info
            .display_name
            .clone()
            .or_else(|| parsed_meta.as_ref().and_then(|m| m.display_name.clone()))
            .unwrap_or_else(|| info.cluster_file_name.clone());
        let classify_key = match parsed_meta.as_ref().and_then(|m| m.primary_id.as_deref()) {
            Some(mod_id) => format!("{mod_id} {display_name} {}", info.cluster_file_name),
            None => format!("{display_name} {}", info.cluster_file_name),
        };
        let category = classify_mod(&classify_key, None);
        let pinned = is_benchmark_pinned_mod(&classify_key);
        let is_external = if cluster.uses_bundles() && !bundle_tracked_hashes.is_empty() {
            !(bundle_tracked_hashes.contains(&info.hash)
                || bundle_tracked_files.contains(&info.cluster_file_name.to_ascii_lowercase()))
        } else {
            category == oneclient_diagnostics::ModCategory::ExternalOnline
        };
        let (provided_mod_ids, required_dependencies) = match parsed_meta {
            Some(meta) => (meta.provided_mod_ids, meta.required_dependencies),
            None => (Vec::new(), Vec::new()),
        };

        tracked_file_names.insert(info.cluster_file_name.to_ascii_lowercase());
        linked_restore.push((id.clone(), info.hash.clone(), info.enabled));

        mods.push(ModEntry {
            id,
            name: display_name,
            file_name: info.cluster_file_name,
            enabled: info.enabled,
            category,
            pinned_for_benchmark: pinned,
            is_external,
            provided_mod_ids,
            required_dependencies,
        });
    }

    let dir_clone = mods_dir.to_path_buf();
    let disk_mods = tokio::task::spawn_blocking(move || discover_mods_in_dir(&dir_clone))
        .await
        .unwrap_or_default();

    let mut unmanaged_restore = Vec::new();
    for mut entry in disk_mods {
        let base_jar = entry
            .file_name
            .strip_suffix(".disabled")
            .unwrap_or(&entry.file_name)
            .to_ascii_lowercase();
        if tracked_file_names.contains(&base_jar) {
            continue;
        }
        let id = format!("file:{}", entry.file_name);
        let full_path = mods_dir.join(&entry.file_name);
        unmanaged_restore.push((id.clone(), full_path, entry.enabled));
        entry.id = id;
        mods.push(entry);
    }

    // Apply cluster/game-dir `config/fabric_loader_dependencies.json` overrides if present.
    let mut override_paths = Vec::new();
    if let Ok(cluster_dir) = cluster.dir() {
        override_paths.push(cluster_dir.join("config").join("fabric_loader_dependencies.json"));
    }
    if let Ok(game_dir) = cluster.game_dir() {
        let game_overrides = game_dir.join("config").join("fabric_loader_dependencies.json");
        if !override_paths.contains(&game_overrides) {
            override_paths.push(game_overrides);
        }
    }
    for override_path in override_paths {
        if let Ok(overrides_json) = tokio::fs::read_to_string(&override_path).await {
            apply_fabric_dependency_overrides(&mut mods, &overrides_json);
        }
    }

    (mods, linked_restore, unmanaged_restore)
}

async fn apply_pass_mod_state(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    restore: &ModRestoreState,
    pass: &BenchmarkPass,
) -> LauncherResult<()> {
    let ctx = state.services.content();
    let want_enabled: HashSet<&str> = pass.enabled_mods.iter().map(String::as_str).collect();
    let live_enabled: HashMap<String, bool> =
        PackageStore::list_linked_artifacts(cluster_id, &ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|info| (info.hash, info.enabled))
            .collect();

    let mut changed_any = false;

    for (id, hash, was_enabled) in &restore.linked_artifacts {
        if !was_enabled {
            continue;
        }
        let target = want_enabled.contains(id.as_str());
        if live_enabled.get(hash).copied() == Some(target) {
            continue;
        }
        PackageStore::set_artifact_enabled_to(cluster_id, hash, target, &ctx).await?;
        changed_any = true;
    }

    for (id, original_path, was_enabled) in &restore.unmanaged_files {
        if !was_enabled {
            continue;
        }
        let target = want_enabled.contains(id.as_str());
        if set_unmanaged_jar_enabled(original_path, target).await? {
            changed_any = true;
        }
    }

    if changed_any {
        state.services.events.signal(Signal::ClustersChanged);
    }
    Ok(())
}

async fn restore_cluster_state(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    restore: &ModRestoreState,
) {
    let ctx = state.services.content();
    let live_enabled: HashMap<String, bool> =
        PackageStore::list_linked_artifacts(cluster_id, &ctx)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|info| (info.hash, info.enabled))
            .collect();

    let mut changed_any = false;

    for (_id, hash, was_enabled) in &restore.linked_artifacts {
        if live_enabled.get(hash).copied() == Some(*was_enabled) {
            continue;
        }
        match PackageStore::set_artifact_enabled_to(cluster_id, hash, *was_enabled, &ctx).await {
            Ok(_) => changed_any = true,
            Err(err) => {
                tracing::warn!(cluster_id, %hash, error = %err, "failed to restore mod artifact state");
            }
        }
    }

    for (_id, original_path, was_enabled) in &restore.unmanaged_files {
        match set_unmanaged_jar_enabled(original_path, *was_enabled).await {
            Ok(changed) => {
                if changed {
                    changed_any = true;
                }
            }
            Err(err) => {
                tracing::warn!(
                    cluster_id,
                    path = %original_path.display(),
                    error = %err,
                    "failed to restore unmanaged mod file state"
                );
            }
        }
    }

    let game_dir_cleanup = restore.game_dir.clone();
    let options_backup = restore.original_options_txt.clone();
    let options_existed = restore.options_txt_existed;
    let cwb_backups = restore.original_cwb_configs.clone();
    let spark_backup = restore.original_spark_config.clone();
    let spark_existed = restore.spark_config_existed;
    let journal_path = restore.journal_path.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || {
        restore_filesystem_state_sync(
            &game_dir_cleanup,
            options_backup.as_deref(),
            options_existed,
            &cwb_backups,
            spark_backup.as_deref(),
            spark_existed,
            journal_path.as_deref(),
        );
    })
    .await
    {
        tracing::warn!(cluster_id, error = %err, "benchmark cleanup task panicked");
    }

    if changed_any {
        state.services.events.signal(Signal::ClustersChanged);
    }
}

fn snapshot_cwb_configs(game_dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let candidates = [
        game_dir.join("config").join("cwb.json"),
        game_dir
            .join("config")
            .join("modpack_defaults")
            .join("config")
            .join("cwb.json"),
    ];
    let mut backups = Vec::new();
    for path in candidates {
        if path.is_file()
            && let Ok(bytes) = std::fs::read(&path)
        {
            backups.push((path, bytes));
        }
    }
    backups
}

fn snapshot_options_txt(game_dir: &Path) -> (Option<Vec<u8>>, bool) {
    let options_path = game_dir.join("options.txt");
    if options_path.is_file() {
        match std::fs::read(&options_path) {
            Ok(bytes) => (Some(bytes), true),
            Err(_) => (None, true),
        }
    } else {
        (None, false)
    }
}

fn snapshot_spark_config(game_dir: &Path) -> (Option<Vec<u8>>, bool) {
    let spark_cfg = game_dir.join("config").join("spark").join("config.json");
    if spark_cfg.is_file() {
        (std::fs::read(&spark_cfg).ok(), true)
    } else {
        (None, false)
    }
}

fn write_restore_journal_sync(
    journal_path: &Path,
    journal: &DiagnosticsRestoreJournal,
) -> std::io::Result<()> {
    if let Some(parent) = journal_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let encoded = serde_json::to_vec_pretty(journal).map_err(std::io::Error::other)?;
    let tmp_path = PathBuf::from(format!("{}.tmp", journal_path.display()));
    if std::fs::write(&tmp_path, &encoded).is_ok() {
        if std::fs::rename(&tmp_path, journal_path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp_path);
    }
    std::fs::write(journal_path, encoded)
}

fn update_journal_shadow_state_sync(
    journal_path: &Path,
    shadow_id: Option<i64>,
    profile_name: Option<String>,
) {
    let Ok(bytes) = std::fs::read(journal_path) else {
        return;
    };
    let Ok(mut journal) = serde_json::from_slice::<DiagnosticsRestoreJournal>(&bytes) else {
        return;
    };
    journal.active_shadow_cluster_id = shadow_id;
    journal.active_shadow_profile_name = profile_name;
    let _ = write_restore_journal_sync(journal_path, &journal);
}

fn prepare_restore_state_and_journal_sync(
    cluster_id: i64,
    game_dir: &Path,
    journal_path: Option<&Path>,
    linked_artifacts: Vec<(String, String, bool)>,
    unmanaged_files: Vec<(String, PathBuf, bool)>,
) -> ModRestoreState {
    let (original_options_txt, options_txt_existed) = snapshot_options_txt(game_dir);
    let pre_cwb = snapshot_cwb_configs(game_dir);
    let (pre_spark_bytes, pre_spark_existed) = snapshot_spark_config(game_dir);

    if let Some(jpath) = journal_path {
        let journal = DiagnosticsRestoreJournal {
            version: DIAGNOSTICS_RESTORE_JOURNAL_VERSION,
            cluster_id,
            game_dir: game_dir.to_path_buf(),
            linked_artifacts: linked_artifacts.clone(),
            unmanaged_files: unmanaged_files.clone(),
            original_options_txt: original_options_txt.clone(),
            options_txt_existed,
            original_cwb_configs: pre_cwb.clone(),
            original_spark_config: pre_spark_bytes.clone(),
            spark_config_existed: pre_spark_existed,
            active_shadow_cluster_id: None,
            active_shadow_profile_name: None,
        };
        if let Err(err) = write_restore_journal_sync(jpath, &journal) {
            tracing::warn!(
                cluster_id,
                path = %jpath.display(),
                error = %err,
                "failed to write diagnostics crash-recovery journal"
            );
        }
    }

    let patched_cwb = patch_cwb_fullscreen(game_dir);
    let (patched_spark, patched_spark_existed) = patch_spark_background_profiler_false(game_dir);

    ModRestoreState {
        linked_artifacts,
        unmanaged_files,
        original_options_txt,
        options_txt_existed,
        original_cwb_configs: if patched_cwb.is_empty() { pre_cwb } else { patched_cwb },
        original_spark_config: patched_spark.or(pre_spark_bytes),
        spark_config_existed: patched_spark_existed || pre_spark_existed,
        game_dir: game_dir.to_path_buf(),
        journal_path: journal_path.map(Path::to_path_buf),
    }
}

fn restore_options_txt_sync(game_dir: &Path, original: Option<&[u8]>, existed: bool) {
    let options_path = game_dir.join("options.txt");
    if existed {
        if let Some(bytes) = original {
            let _ = std::fs::write(&options_path, bytes);
        }
    } else {
        let _ = std::fs::remove_file(&options_path);
    }
}

fn restore_filesystem_state_sync(
    game_dir: &Path,
    original_options_txt: Option<&[u8]>,
    options_txt_existed: bool,
    cwb_backups: &[(PathBuf, Vec<u8>)],
    spark_backup: Option<&[u8]>,
    spark_existed: bool,
    journal_path: Option<&Path>,
) {
    restore_options_txt_sync(game_dir, original_options_txt, options_txt_existed);
    restore_cwb_config(cwb_backups);
    restore_spark_config(game_dir, spark_backup, spark_existed);
    cleanup_benchmark_agent(game_dir);
    if let Err(err) = force_remove_injected_world_dir(game_dir) {
        tracing::warn!(
            path = %game_dir.display(),
            error = %err,
            "failed to clean up injected benchmark world"
        );
    }
    if let Some(jpath) = journal_path {
        let _ = std::fs::remove_file(jpath);
    }
}

async fn wait_gpu_driver_cooldown(cancel_rx: &mut watch::Receiver<bool>) -> bool {
    if *cancel_rx.borrow() {
        return true;
    }
    tokio::select! {
        biased;
        () = wait_for_cancel(cancel_rx) => true,
        () = tokio::time::sleep(GPU_DRIVER_COOLDOWN) => false,
    }
}

/// Patches `<game_dir>/config/cwb.json` and `<game_dir>/config/modpack_defaults/config/cwb.json`
/// (Cubes Without Borders) to `"fullscreenMode": "EXCLUSIVE"` and `"preferredFullscreenMode": "EXCLUSIVE"`
/// across root + OS-specific sections so borderless/windowed fullscreen managers do not override
/// `options.txt` and trap passes in `854x480`.
fn patch_cwb_fullscreen(game_dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn apply_cwb_exclusive(obj: &mut serde_json::Map<String, serde_json::Value>, set_mode: bool) {
        if set_mode || obj.contains_key("fullscreenMode") {
            obj.insert(
                "fullscreenMode".to_string(),
                serde_json::Value::String("EXCLUSIVE".to_string()),
            );
        }
        obj.insert(
            "preferredFullscreenMode".to_string(),
            serde_json::Value::String("EXCLUSIVE".to_string()),
        );
    }

    let candidates = [
        game_dir.join("config").join("cwb.json"),
        game_dir
            .join("config")
            .join("modpack_defaults")
            .join("config")
            .join("cwb.json"),
    ];

    let mut backups = Vec::new();
    for cwb_path in candidates {
        if !cwb_path.is_file() {
            continue;
        }
        let Ok(original) = std::fs::read(&cwb_path) else {
            continue;
        };
        let Ok(mut root) = serde_json::from_slice::<serde_json::Value>(&original) else {
            continue;
        };
        let Some(obj) = root.as_object_mut() else {
            continue;
        };
        apply_cwb_exclusive(obj, true);
        for os_key in ["windows", "linux", "macos"] {
            if let Some(sub) = obj.get_mut(os_key).and_then(serde_json::Value::as_object_mut) {
                apply_cwb_exclusive(sub, false);
            }
        }
        if let Ok(updated) = serde_json::to_vec_pretty(&root)
            && std::fs::write(&cwb_path, updated).is_ok()
        {
            backups.push((cwb_path, original));
        }
    }
    backups
}

fn restore_cwb_config(backups: &[(PathBuf, Vec<u8>)]) {
    for (cwb_path, bytes) in backups {
        let _ = std::fs::write(cwb_path, bytes);
    }
}

/// Sets `"backgroundProfiler": false` in `<game_dir>/config/spark/config.json` before launch so Spark's
/// `BackgroundSamplerManager` does not immediately restart `JavaSampler` after `/spark profiler stop`
/// and trigger `NullPointerException` storms while the integrated server shuts down.
fn patch_spark_background_profiler_false(game_dir: &Path) -> (Option<Vec<u8>>, bool) {
    let spark_cfg = game_dir.join("config").join("spark").join("config.json");
    let existed = spark_cfg.is_file();
    let original = if existed {
        std::fs::read(&spark_cfg).ok()
    } else {
        None
    };

    let mut root = original
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));

    if let Some(obj) = root.as_object_mut() {
        obj.insert(
            "backgroundProfiler".to_string(),
            serde_json::Value::Bool(false),
        );
    }
    if let Some(parent) = spark_cfg.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(encoded) = serde_json::to_vec_pretty(&root) {
        let _ = std::fs::write(&spark_cfg, encoded);
    }
    (original, existed)
}

fn restore_spark_config(game_dir: &Path, original: Option<&[u8]>, existed: bool) {
    let spark_cfg = game_dir.join("config").join("spark").join("config.json");
    if existed {
        if let Some(bytes) = original {
            let _ = std::fs::write(&spark_cfg, bytes);
        }
    } else {
        let _ = std::fs::remove_file(&spark_cfg);
    }
}

async fn set_unmanaged_jar_enabled(original_enabled_path: &Path, enabled: bool) -> std::io::Result<bool> {
    let disabled_path = PathBuf::from(format!("{}.disabled", original_enabled_path.display()));
    if enabled {
        if !original_enabled_path.exists() && disabled_path.exists() {
            tokio::fs::rename(&disabled_path, original_enabled_path).await?;
            return Ok(true);
        }
    } else if original_enabled_path.exists() && !disabled_path.exists() {
        tokio::fs::rename(original_enabled_path, &disabled_path).await?;
        return Ok(true);
    }
    Ok(false)
}

fn ensure_fullscreen_game_arg(game_args: &mut Vec<String>) {
    if !game_args.iter().any(|arg| arg == "--fullscreen") {
        game_args.push("--fullscreen".to_string());
    }
}

#[cfg(test)]
async fn read_options_fullscreen(game_dir: &Path) -> Option<bool> {
    let options_path = game_dir.join("options.txt");
    let content = tokio::fs::read_to_string(options_path).await.ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("fullscreen:") {
            return match val.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
        }
    }
    None
}

async fn write_options_fullscreen(game_dir: &Path, enabled: bool) -> std::io::Result<()> {
    let options_path = game_dir.join("options.txt");
    let existing = match tokio::fs::read_to_string(&options_path).await {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let line_ending = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let target_line = format!("fullscreen:{}", if enabled { "true" } else { "false" });
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    let mut updated = false;
    for line in &mut lines {
        if line.trim_start().starts_with("fullscreen:") {
            *line = target_line.clone();
            updated = true;
            break;
        }
    }
    if !updated {
        lines.push(target_line);
    }
    let mut output = lines.join(line_ending);
    if !output.is_empty() {
        output.push_str(line_ending);
    }
    if let Some(parent) = options_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&options_path, output).await
}

fn spawn_game_window_focus_task(
    state: Arc<LauncherState>,
    cluster_id: i64,
    pid: Option<u32>,
) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(windows)]
    {
        win32_focus::allow_set_foreground(pid);
        tokio::spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(180);
            while Instant::now() < deadline {
                if !state.games.is_active(cluster_id) {
                    return;
                }
                let focused = tokio::task::spawn_blocking(move || win32_focus::focus_pid_window(pid))
                    .await
                    .unwrap_or(false);
                if focused {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    if state.games.is_active(cluster_id) {
                        let _ = tokio::task::spawn_blocking(move || {
                            win32_focus::focus_pid_window(pid)
                        })
                        .await;
                    }
                    return;
                }
                tokio::time::sleep(Duration::from_millis(350)).await;
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = (state, cluster_id, pid);
    }
}

#[cfg(windows)]
mod win32_focus {
    use std::ffi::c_void;

    type Hwnd = isize;
    type Bool = i32;
    type Dword = u32;
    type Lparam = isize;

    const SW_RESTORE: i32 = 9;
    const SW_SHOW: i32 = 5;

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: Dword) -> Bool;
        fn AttachThreadInput(id_attach: Dword, id_attach_to: Dword, f_attach: Bool) -> Bool;
        fn BringWindowToTop(hwnd: Hwnd) -> Bool;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(Hwnd, Lparam) -> Bool,
            l_param: Lparam,
        ) -> Bool;
        fn GetForegroundWindow() -> Hwnd;
        fn GetWindowRect(hwnd: Hwnd, lp_rect: *mut Rect) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut Dword) -> Dword;
        fn IsIconic(hwnd: Hwnd) -> Bool;
        fn IsWindowVisible(hwnd: Hwnd) -> Bool;
        fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
        fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> Bool;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> Dword;
    }

    struct SearchCtx {
        target_pid: Dword,
        found_hwnd: Hwnd,
    }

    unsafe extern "system" fn enum_proc(hwnd: Hwnd, lparam: Lparam) -> Bool {
        let ctx = unsafe { &mut *(lparam as *mut c_void as *mut SearchCtx) };
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut window_pid: Dword = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut window_pid);
        }
        if window_pid == ctx.target_pid {
            let mut rect = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                if width < 200 || height < 200 {
                    return 1;
                }
            }
            ctx.found_hwnd = hwnd;
            return 0;
        }
        1
    }

    pub fn allow_set_foreground(pid: u32) {
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
        }
    }

    pub fn focus_pid_window(pid: u32) -> bool {
        let mut ctx = SearchCtx {
            target_pid: pid,
            found_hwnd: 0,
        };
        unsafe {
            EnumWindows(enum_proc, (&mut ctx as *mut SearchCtx as *mut c_void) as Lparam);
        }
        let hwnd = ctx.found_hwnd;
        if hwnd == 0 {
            return false;
        }

        unsafe {
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let fg_hwnd = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if fg_hwnd != 0 {
                GetWindowThreadProcessId(fg_hwnd, std::ptr::null_mut())
            } else {
                0
            };
            let target_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());

            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 1);
            }
            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 1);
            }

            let ok = SetForegroundWindow(hwnd) != 0;
            let _ = BringWindowToTop(hwnd);

            if target_tid != 0 && target_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, target_tid, 0);
            }
            if fg_tid != 0 && fg_tid != cur_tid {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
            ok || GetForegroundWindow() == hwnd
        }
    }
}

#[must_use]
pub fn extract_spark_urls_from_log(log_text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for line in log_text.lines() {
        let mut rest = line;
        while let Some(pos) = rest.find("https://spark.lucko.me/") {
            let after = &rest[pos..];
            let end = after
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ')' | ']' | '>'))
                .unwrap_or(after.len());
            let candidate = after[..end].trim_end_matches(['.', ',', ';']);
            if candidate.len() > "https://spark.lucko.me/".len()
                && !urls.iter().any(|existing| existing == candidate)
            {
                urls.push(candidate.to_string());
            }
            rest = &after[end..];
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_unique_spark_urls_from_game_logs() {
        let log = "\
[12:00:01] [Render thread/INFO]: [System] [CHAT] Profiler stopped & uploading results...\n\
[12:00:02] [Render thread/INFO]: [System] [CHAT] https://spark.lucko.me/AbC123XyZ.\n\
[12:00:03] [Render thread/INFO]: [System] [CHAT] https://spark.lucko.me/AbC123XyZ\n\
[12:00:04] [Render thread/INFO]: See (https://spark.lucko.me/Second99) for details\n";

        let urls = extract_spark_urls_from_log(log);
        assert_eq!(
            urls,
            vec![
                "https://spark.lucko.me/AbC123XyZ".to_string(),
                "https://spark.lucko.me/Second99".to_string(),
            ]
        );
    }

    #[test]
    fn launch_args_match_auto_load_strategy() {
        let modern = resolve_auto_load_route("26.2", GameLoader::Fabric, BENCHMARK_WORLD_FOLDER);
        let (jvm_modern, game_modern) = launch_args_for_route(&modern);
        assert!(jvm_modern.is_none());
        assert_eq!(
            game_modern,
            vec![
                "--quickPlaySingleplayer".to_string(),
                BENCHMARK_WORLD_FOLDER.to_string()
            ]
        );

        let legacy = resolve_auto_load_route("1.8.9", GameLoader::Forge, BENCHMARK_WORLD_FOLDER);
        let (jvm_legacy, game_legacy) = launch_args_for_route(&legacy);
        assert_eq!(
            jvm_legacy.as_deref(),
            Some("-Doneclient.diag.autoJoinWorld=oneclient_perf_benchmark")
        );
        assert!(game_legacy.is_empty());
    }

    #[tokio::test]
    async fn spawn_blocking_cancellable_completes_and_cancels_immediately() {
        let (_tx, mut rx) = watch::channel(false);
        let ok = spawn_blocking_cancellable(&mut rx, || 42usize).await;
        assert_eq!(ok.expect("not cancelled").expect("joined"), 42);

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let cancel_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = cancel_tx.send(true);
        });

        let started = Instant::now();
        let cancelled = spawn_blocking_cancellable(&mut cancel_rx, || {
            std::thread::sleep(Duration::from_secs(5));
            99usize
        })
        .await;
        cancel_handle.await.expect("cancel sender");

        assert!(cancelled.is_err(), "blocking stage must yield immediately on cancel");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancellation must not wait for 5s blocking work"
        );
    }

    #[tokio::test]
    async fn fullscreen_options_roundtrip_and_cli_arg_dedup() {
        let dir = polyio::tempdir().await.unwrap();
        let game_dir = dir.dir_path();
        tokio::fs::write(
            game_dir.join("options.txt"),
            "fov:0.0\r\nfullscreen:false\r\nmaxFps:260\r\n",
        )
        .await
        .unwrap();

        assert_eq!(read_options_fullscreen(game_dir).await, Some(false));
        write_options_fullscreen(game_dir, true).await.unwrap();
        assert_eq!(read_options_fullscreen(game_dir).await, Some(true));
        let content = tokio::fs::read_to_string(game_dir.join("options.txt"))
            .await
            .unwrap();
        assert!(content.contains("fullscreen:true"));
        assert!(content.contains("maxFps:260"));

        let mut args = vec!["--quickPlaySingleplayer".to_string(), "world".to_string()];
        ensure_fullscreen_game_arg(&mut args);
        ensure_fullscreen_game_arg(&mut args);
        assert_eq!(args.iter().filter(|a| *a == "--fullscreen").count(), 1);
    }

    #[tokio::test]
    async fn cwb_and_spark_config_patch_and_restore_roundtrip() {
        let dir = polyio::tempdir().await.unwrap();
        let game_dir = dir.dir_path();
        let cwb_path = game_dir.join("config").join("cwb.json");
        let defaults_cwb_path = game_dir
            .join("config")
            .join("modpack_defaults")
            .join("config")
            .join("cwb.json");
        std::fs::create_dir_all(cwb_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(defaults_cwb_path.parent().unwrap()).unwrap();
        let orig_cwb = br#"{"fullscreenMode":"OFF","preferredFullscreenMode":"BORDERLESS"}"#;
        let orig_defaults_cwb = br#"{"preferredFullscreenMode":"BORDERLESS"}"#;
        std::fs::write(&cwb_path, orig_cwb).unwrap();
        std::fs::write(&defaults_cwb_path, orig_defaults_cwb).unwrap();

        let cwb_backups = patch_cwb_fullscreen(game_dir);
        assert_eq!(cwb_backups.len(), 2);
        let patched_cwb = std::fs::read_to_string(&cwb_path).unwrap();
        let patched_defaults_cwb = std::fs::read_to_string(&defaults_cwb_path).unwrap();
        assert!(patched_cwb.contains("\"EXCLUSIVE\""));
        assert!(patched_defaults_cwb.contains("\"EXCLUSIVE\""));
        restore_cwb_config(&cwb_backups);
        assert_eq!(std::fs::read(&cwb_path).unwrap(), orig_cwb);
        assert_eq!(std::fs::read(&defaults_cwb_path).unwrap(), orig_defaults_cwb);

        // When config/spark/config.json does not initially exist, restore removes temporary file.
        let (spark_backup, existed) = patch_spark_background_profiler_false(game_dir);
        assert!(!existed);
        let spark_cfg = game_dir.join("config").join("spark").join("config.json");
        let patched_spark = std::fs::read_to_string(&spark_cfg).unwrap();
        assert!(patched_spark.contains("\"backgroundProfiler\": false"));
        restore_spark_config(game_dir, spark_backup.as_deref(), existed);
        assert!(!spark_cfg.exists());

        // Shadow & active cluster RAII registry guards track cluster IDs safely.
        assert!(!is_diagnostics_shadow_cluster(99_999));
        assert!(!is_diagnostics_active_cluster(99_998));
        {
            let _shadow = ShadowClusterGuard::enter(99_999);
            let _active = ActiveDiagnosticsGuard::enter(99_998);
            assert!(is_diagnostics_shadow_cluster(99_999));
            assert!(is_diagnostics_active_cluster(99_999));
            assert!(is_diagnostics_active_cluster(99_998));
        }
        assert!(!is_diagnostics_shadow_cluster(99_999));
        assert!(!is_diagnostics_active_cluster(99_998));
    }

    #[tokio::test]
    async fn sweep_orphaned_shadow_dirs_respects_known_and_markerless_folders() {
        let dir = polyio::tempdir().await.unwrap();
        let clusters_root = dir.dir_path();

        let orphan_with_marker = clusters_root.join("Diag Shadow Fabulously Optimized");
        let known_shadow = clusters_root.join("Diag Shadow Kept Pack");
        let non_shadow_dir = clusters_root.join("Diag Shadow UserManual");
        let normal_cluster = clusters_root.join("26.3 Fabric");

        for d in [
            &orphan_with_marker,
            &known_shadow,
            &non_shadow_dir,
            &normal_cluster,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(orphan_with_marker.join(SHADOW_CLUSTER_MARKER), b"shadow").unwrap();
        std::fs::write(known_shadow.join(SHADOW_CLUSTER_MARKER), b"shadow").unwrap();
        std::fs::write(normal_cluster.join("options.txt"), b"fov:0").unwrap();

        let mut known = HashSet::new();
        known.insert("Diag Shadow Kept Pack".to_string());
        known.insert("26.3 Fabric".to_string());

        sweep_orphaned_shadow_dirs_sync(clusters_root, &known);

        assert!(!orphan_with_marker.exists());
        assert!(known_shadow.exists());
        assert!(non_shadow_dir.exists());
        assert!(normal_cluster.exists());
    }

    #[tokio::test]
    async fn rejects_stale_latest_log_from_earlier_pass() {
        let dir = polyio::tempdir().await.unwrap();
        let log_path = dir.dir_path().join("latest.log");
        std::fs::write(&log_path, "old log").unwrap();

        let future_launch = SystemTime::now() + Duration::from_secs(60);
        assert!(!is_log_fresh_since_launch(&log_path, Some(future_launch)));

        let past_launch = SystemTime::now() - Duration::from_secs(1);
        assert!(is_log_fresh_since_launch(&log_path, Some(past_launch)));
        assert!(is_log_fresh_since_launch(&log_path, None));
    }

    #[tokio::test]
    async fn restore_journal_and_byte_exact_options_txt_roundtrip() {
        let dir = polyio::tempdir().await.unwrap();
        let game_dir = dir.dir_path();
        let journal_path = game_dir.join(DIAGNOSTICS_RESTORE_JOURNAL_FILE);
        let mods_dir = game_dir.join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();

        let orig_options = b"fov:0.25\r\npauseOnLostFocus:true\r\npreferredGraphicsBackend:\"default\"\r\n";
        std::fs::write(game_dir.join("options.txt"), orig_options).unwrap();
        let unmanaged_mod = mods_dir.join("custom-hud.jar");
        std::fs::write(&unmanaged_mod, b"jar").unwrap();

        let restore = prepare_restore_state_and_journal_sync(
            777,
            game_dir,
            Some(&journal_path),
            vec![("artifact:abc".to_string(), "abc".to_string(), true)],
            vec![("file:custom-hud.jar".to_string(), unmanaged_mod.clone(), true)],
        );
        assert!(journal_path.is_file(), "journal must be persisted before mutations");

        // Simulate active pass mutations: shadow cluster registration, fullscreen:true,
        // pauseOnLostFocus:false, disabled unmanaged mod, injected world & benchmark agent.
        update_journal_shadow_state_sync(&journal_path, Some(888), Some("__oneclient_diag_shadow_888".to_string()));
        let persisted: DiagnosticsRestoreJournal =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(persisted.active_shadow_cluster_id, Some(888));

        write_options_fullscreen(game_dir, true).await.unwrap();
        std::fs::write(
            game_dir.join("options.txt"),
            b"fov:0.25\r\npauseOnLostFocus:false\r\nfullscreen:true\r\npreferredGraphicsBackend:\"vulkan\"\r\n",
        )
        .unwrap();
        set_unmanaged_jar_enabled(&unmanaged_mod, false).await.unwrap();
        assert!(!unmanaged_mod.exists());
        let _ = oneclient_diagnostics::prepare_pass_benchmark_agent(
            game_dir,
            GameLoader::Fabric,
            "standard_pass_3_safe_mode",
            3,
            30,
        )
        .unwrap();
        let _ = inject_benchmark_world_with_versions_dir(game_dir, None, "26.3", None).unwrap();

        // Restore unmanaged jar + filesystem state + journal cleanup
        set_unmanaged_jar_enabled(&unmanaged_mod, true).await.unwrap();
        restore_filesystem_state_sync(
            game_dir,
            restore.original_options_txt.as_deref(),
            restore.options_txt_existed,
            &restore.original_cwb_configs,
            restore.original_spark_config.as_deref(),
            restore.spark_config_existed,
            restore.journal_path.as_deref(),
        );

        assert_eq!(
            std::fs::read(game_dir.join("options.txt")).unwrap(),
            orig_options,
            "options.txt must be restored byte-for-byte (including pauseOnLostFocus and absence of injected fullscreen:true)"
        );
        assert!(unmanaged_mod.is_file());
        assert!(!journal_path.exists());
        assert!(!game_dir.join(oneclient_diagnostics::BENCHMARK_AGENT_DIR_NAME).exists());
        assert!(!game_dir.join("saves").join(BENCHMARK_WORLD_FOLDER).exists());
        assert!(!game_dir.join("config").join("spark").join("config.json").exists());
    }

    #[test]
    fn pass_watchdog_timeout_and_live_progress_interpolation_are_bounded() {
        let auto_route = resolve_auto_load_route("26.3", GameLoader::Fabric, BENCHMARK_WORLD_FOLDER);
        assert_eq!(
            pass_watchdog_timeout(&auto_route, 3, 30),
            Duration::from_secs(243)
        );

        let manual_route = resolve_auto_load_route("1.19.4", GameLoader::Vanilla, BENCHMARK_WORLD_FOLDER);
        assert_eq!(
            pass_watchdog_timeout(&manual_route, 3, 30),
            MANUAL_PASS_WATCHDOG_TIMEOUT
        );

        let p0 = interpolate_pass_running_progress(0, 22.0, 0, 3, 30);
        let p_mid = interpolate_pass_running_progress(0, 22.0, 34, 3, 30);
        let p_cap = interpolate_pass_running_progress(0, 22.0, 500, 3, 30);
        assert!((p0 - (20.0 + 0.35 * 22.0)).abs() < 0.01);
        assert!(p_mid > p0 && p_mid < p_cap);
        assert!((p_cap - (20.0 + 0.90 * 22.0)).abs() < 0.01);
    }

    #[tokio::test]
    async fn write_diagnostics_graphics_backend_handles_missing_and_outdated_options_txt() {
        let dir = polyio::tempdir().await.unwrap();
        let game_dir = dir.dir_path();

        // Missing options.txt: writes both version:<dv> and preferredGraphicsBackend:"vulkan"
        write_diagnostics_graphics_backend(game_dir, GraphicsBackend::Vulkan, Some(5023))
            .await
            .unwrap();
        let content = tokio::fs::read_to_string(game_dir.join("options.txt"))
            .await
            .unwrap();
        assert!(content.contains("version:5023"));
        assert!(content.contains("preferredGraphicsBackend:\"vulkan\""));

        // Outdated options.txt without preferredGraphicsBackend: upgrades version & inserts key
        tokio::fs::write(
            game_dir.join("options.txt"),
            "version:4671\r\nfov:0.0\r\n",
        )
        .await
        .unwrap();
        write_diagnostics_graphics_backend(game_dir, GraphicsBackend::OpenGl, Some(5023))
            .await
            .unwrap();
        let updated = tokio::fs::read_to_string(game_dir.join("options.txt"))
            .await
            .unwrap();
        assert!(updated.contains("version:5023\r\n"));
        assert!(updated.contains("preferredGraphicsBackend:\"opengl\""));
    }

    #[test]
    fn strip_conflicting_shadow_jvm_args_removes_loader_overrides() {
        let raw = "-XX:+UseZGC -Dfabric.modsFolder=C:/old/mods -Dfabric.addMods=foo.jar -Dloader.addMods=bar.jar -Dsome.flag=1";
        let cleaned = strip_conflicting_shadow_jvm_args(raw).expect("non-empty args");
        assert_eq!(cleaned, "-XX:+UseZGC -Dsome.flag=1");
        assert_eq!(
            strip_conflicting_shadow_jvm_args("-Dfabric.modsFolder=C:/only"),
            None
        );
    }

    #[test]
    fn active_diagnostics_game_dir_tracks_shared_directory_conflicts() {
        let shared = PathBuf::from(r"C:\Test\SharedMinecraft");
        register_diagnostics_game_dir(91001, shared.clone());
        assert_eq!(is_diagnostics_active_game_dir(&shared, None), Some(91001));
        assert_eq!(is_diagnostics_active_game_dir(&shared, Some(91001)), None);
        assert_eq!(
            is_diagnostics_active_game_dir(Path::new("C:/test/sharedminecraft/"), Some(91002)),
            Some(91001)
        );
        if let Ok(mut guard) = active_diagnostics_game_dirs().lock() {
            guard.remove(&91001);
        }
        assert_eq!(is_diagnostics_active_game_dir(&shared, None), None);
    }

    #[test]
    fn host_pass_sampler_aggregates_cpu_and_min_free_ram() {
        let mut sampler = HostPassSampler::new();
        sampler.record_sample(40.0, 5200);
        sampler.record_sample(80.0, 3900);
        sampler.record_sample(60.0, 4400);
        sampler.record_sample(f32::NAN, 4100);
        let metrics = sampler.finish();
        assert!((metrics.cpu_avg_pct.unwrap() - 60.0).abs() < 0.01);
        assert!((metrics.cpu_peak_pct.unwrap() - 80.0).abs() < 0.01);
        assert_eq!(metrics.min_available_ram_mb, Some(3900));
    }

    #[test]
    fn compute_remediation_plan_suggests_safe_ram_and_winning_graphics_backend() {
        use oneclient_diagnostics::{
            CpuInfo, GpuInfo, GpuKind, GpuTopology, GpuVendor, MemoryInfo,
            evaluate_ram_allocation, sample_diagnostic_mod_set,
        };

        let hw = HardwareProfile {
            os_version: Some("Windows 11".to_string()),
            cpu: CpuInfo {
                model: "Test CPU".to_string(),
                vendor_id: "AuthenticAMD".to_string(),
                physical_cores: Some(6),
                logical_cores: 12,
                base_frequency_mhz: 4000,
                architecture: "x86_64".to_string(),
            },
            memory: MemoryInfo {
                total_usable_bytes: 16_384 * 1024 * 1024,
                total_usable_mb: 16_384,
                available_bytes: 9_000 * 1024 * 1024,
                available_mb: 9_000,
                used_bytes: 7_384 * 1024 * 1024,
                used_mb: 7_384,
                installed_physical_bytes: Some(16_384 * 1024 * 1024),
                installed_physical_mb: Some(16_384),
                hardware_reserved_mb: None,
            },
            gpus: vec![GpuInfo {
                name: "Test iGPU".to_string(),
                vendor: GpuVendor::Amd,
                kind: GpuKind::Integrated,
                vram_bytes: Some(2048 * 1024 * 1024),
                vram_mb: Some(2048),
                shared_memory: true,
                pnp_device_id: None,
            }],
            gpu_topology: GpuTopology::IntegratedOnly,
        };
        let ram_advice = evaluate_ram_allocation(&hw, Some(10_240));
        let audit = EnvironmentAudit {
            hardware: hw.clone(),
            processes_and_startup_audited: false,
            background_processes: Vec::new(),
            startup_apps: Vec::new(),
            event_log_alerts: Vec::new(),
            ram_advice,
            warnings: Vec::new(),
        };
        let plan = build_benchmark_plan(
            &hw,
            &sample_diagnostic_mod_set(),
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Standard,
                api_toggle: GraphicsApiTestToggle::ForceEnableVulkanComparison,
                mc_version: Some("26.2".to_string()),
                ..BenchmarkRunConfig::default()
            },
        );
        let mut seq = BenchmarkSequencer::new(plan);
        while let Some(pass) = seq.current_pass().cloned() {
            let avg_fps = if pass.graphics_backend == GraphicsBackend::Vulkan {
                260.0
            } else {
                180.0
            };
            seq.record_result(BenchmarkPassResult {
                pass_id: pass.id,
                graphics_backend: pass.graphics_backend,
                succeeded: true,
                telemetry: SparkTelemetrySummary {
                    avg_fps: Some(avg_fps),
                    ..SparkTelemetrySummary::default()
                },
                notes: Vec::new(),
                isolated_log_url: None,
                f3_debug_lines: Vec::new(),
            })
            .unwrap();
        }
        let mut payload = DiagnosticPayload::new(audit, ConfigScanReport::default())
            .with_benchmark_session(seq.into_report().unwrap());

        let rem = compute_remediation_plan(
            &payload,
            10_240,
            Some(10_240),
            Path::new("C:/fake/game_dir"),
            GraphicsBackend::OpenGl,
        );
        assert!(rem.has_any());
        let ram_fix = rem.ram_fix.expect("RAM fix expected for excessive 10240 MiB");
        assert_eq!(ram_fix.current_mb, 10_240);
        assert!(ram_fix.recommended_mb < 10_240);
        assert_eq!(ram_fix.original_cluster_override_mb, Some(10_240));

        let api_fix = rem
            .graphics_backend_fix
            .expect("Vulkan beat OpenGL by +44%, fix expected");
        assert_eq!(api_fix.recommended_backend, GraphicsBackend::Vulkan);
        assert_eq!(api_fix.original_backend, GraphicsBackend::OpenGl);
        assert!(api_fix.gain_pct > 40.0);

        for pass in &mut payload.benchmark_plan.as_mut().unwrap().passes {
            if matches!(pass.kind, BenchmarkPassKind::StandardCurrent) {
                pass.kind = BenchmarkPassKind::AdvancedNoHud;
            }
        }
        let reduced = compute_remediation_plan(
            &payload,
            10_240,
            Some(10_240),
            Path::new("C:/fake/game_dir"),
            GraphicsBackend::OpenGl,
        );
        assert!(reduced.graphics_backend_fix.is_none());
    }
}
