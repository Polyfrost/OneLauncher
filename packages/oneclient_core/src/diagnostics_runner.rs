use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oneclient_auth::MinecraftAccount;
use oneclient_cluster::logs::cluster_output_log;
use oneclient_common::domain::{ContentType, GameLoader, GraphicsBackend};
use oneclient_common::paths;
use oneclient_content::packages::store::artifact_absolute_path;
use oneclient_content::packages::{LinkedArtifactInfo, PackageStore};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_diagnostics::{
    ApiComparisonScope, AutoLoadRoute, AutoLoadStrategy, BENCHMARK_WORLD_FOLDER, BenchmarkMode,
    BenchmarkPass, BenchmarkPassResult, BenchmarkPlan, BenchmarkRunConfig, BenchmarkSequencer,
    DiagnosticPayload, EnvironmentAudit, GraphicsApiPlan, GraphicsApiTestToggle, HardwareProfile,
    LauncherSource, ModEntry, PayloadFormat, PublishOutcome, SparkTelemetrySummary,
    VulkanToggleMechanism, WorldInjectionSource, apply_fabric_dependency_overrides,
    build_benchmark_plan, classify_mod, cleanup_benchmark_agent, cleanup_legacy_autojoin,
    copy_to_clipboard, discover_mods_in_dir, force_remove_injected_world_dir,
    inject_benchmark_world_with_versions_dir, inspect_mod_jar, is_benchmark_pinned_mod,
    prepare_legacy_autojoin, prepare_pass_benchmark_agent, read_pass_telemetry,
    refresh_environment_audit, resolve_auto_load_route, resolve_graphics_api_plan,
    run_environment_audit, scan_standard_launchers, scrape_instance_dir, upload_to_mclogs,
};
use oneclient_events::Signal;
use tokio::sync::watch;

use crate::clusters::Cluster;
use crate::game::{
    launch_cluster_with_extra_args, read_graphics_backend, uses_cluster_mods_folder,
    write_graphics_backend,
};
use crate::state::LauncherState;
use crate::LauncherResult;

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(250);
const KILL_WAIT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsRunOptions {
    pub mode: BenchmarkMode,
    pub api_toggle: GraphicsApiTestToggle,
    pub api_scope: ApiComparisonScope,
    pub payload_format: PayloadFormat,
    pub auto_upload: bool,
    pub copy_to_clipboard: bool,
    pub benchmark_world_template: Option<PathBuf>,
    pub preflight_hardware: Option<HardwareProfile>,
}

impl Default for DiagnosticsRunOptions {
    fn default() -> Self {
        Self {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            api_scope: ApiComparisonScope::BaselineOnly,
            payload_format: PayloadFormat::Markdown,
            auto_upload: true,
            copy_to_clipboard: true,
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
    pub avg_fps: Option<f32>,
    pub duration_secs: Option<u64>,
    pub note: Option<String>,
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
    let mods_dir = resolve_active_mods_dir(&cluster, &game_dir, &custom_args)?;
    let (mods, _, _) = collect_cluster_mods(state, &cluster, &mods_dir).await;
    let enabled_count = mods.iter().filter(|m| m.enabled).count();

    let environment_audit = match tokio::task::spawn_blocking(move || {
        run_environment_audit(Some(configured_ram_mb))
    })
    .await
    {
        Ok(audit) => audit,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "preflight environment audit task panicked; retrying on blocking worker");
            tokio::task::spawn_blocking(move || run_environment_audit(Some(configured_ram_mb)))
                .await
                .expect("environment audit worker panicked")
        }
    };

    let auto_load_route = resolve_auto_load_route(
        &cluster.mc_version,
        cluster.mc_loader,
        BENCHMARK_WORLD_FOLDER,
    );
    let vulkanmod_available = mods
        .iter()
        .any(|m| m.enabled && m.id.to_ascii_lowercase().contains("vulkanmod"));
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
    })
}

struct ModRestoreState {
    linked_artifacts: Vec<(String, String, bool)>,
    unmanaged_files: Vec<(String, PathBuf, bool)>,
    original_graphics_backend: Option<GraphicsBackend>,
    game_dir: PathBuf,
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

    let setup: LauncherResult<(Cluster, u32, PathBuf, PathBuf)> = async {
        let cluster = state.clusters.get(cluster_id).await?;
        let global = state.settings.read().global_game_settings.clone();
        let profile = state.clusters.resolve_settings(&global, &cluster).await?;
        let configured_ram_mb = profile
            .mem_max
            .unwrap_or_else(oneclient_common::default_mem_max);
        let game_dir = cluster.game_dir()?;
        let custom_args = profile.launch_args.clone().unwrap_or_default();
        let mods_dir = resolve_active_mods_dir(&cluster, &game_dir, &custom_args)?;
        Ok((cluster, configured_ram_mb, game_dir, mods_dir))
    }
    .await;

    let (cluster, configured_ram_mb, game_dir, mods_dir) = match setup {
        Ok(tuple) => tuple,
        Err(err) => {
            progress.phase = DiagnosticsPhase::Failed;
            progress.error = Some(format!("{err:#}"));
            progress.status_message = "Failed to inspect cluster configuration.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    progress.cluster_name = cluster.name.clone();
    let _ = progress_tx.send(progress.clone());

    if is_cancelled(&cancel_rx) {
        progress.phase = DiagnosticsPhase::Cancelled;
        progress.status_message = "Diagnostics cancelled.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    // 1. Environment Audit (Module 1) — executed on Tokio's blocking pool and raced against cancel_rx
    let cached_hw = options.preflight_hardware.clone();
    let audit = match spawn_blocking_cancellable(&mut cancel_rx, move || match cached_hw {
        Some(hw) => refresh_environment_audit(&hw, Some(configured_ram_mb)),
        None => run_environment_audit(Some(configured_ram_mb)),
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
    progress.status_message = "Scraping instance configs and building benchmark plan...".to_string();
    let _ = progress_tx.send(progress.clone());

    // 2. Config Scraping + Mod Discovery + Plan Building (Module 2)
    let game_dir_scrape = game_dir.clone();
    let cluster_name_scrape = cluster.name.clone();
    let config_report = match spawn_blocking_cancellable(&mut cancel_rx, move || {
        let mut report = scan_standard_launchers();
        let active_scraped = scrape_instance_dir(
            LauncherSource::OneClient,
            cluster_name_scrape,
            &game_dir_scrape,
        );
        if !report
            .instances
            .iter()
            .any(|inst| inst.instance_dir == active_scraped.instance_dir)
        {
            report.instances.insert(0, active_scraped);
        }
        report
    })
    .await
    {
        Ok(Ok(report)) => report,
        Ok(Err(_)) => Default::default(),
        Err(()) => {
            progress.phase = DiagnosticsPhase::Cancelled;
            progress.status_message = "Diagnostics cancelled.".to_string();
            let _ = progress_tx.send(progress);
            return;
        }
    };

    let (mods, linked_artifacts, unmanaged_files) =
        collect_cluster_mods(&state, &cluster, &mods_dir).await;
    let original_graphics_backend = read_graphics_backend(&game_dir).await;
    let restore_state = ModRestoreState {
        linked_artifacts,
        unmanaged_files,
        original_graphics_backend,
        game_dir: game_dir.clone(),
    };

    if is_cancelled(&cancel_rx) {
        progress.phase = DiagnosticsPhase::Cancelled;
        progress.status_message = "Diagnostics cancelled.".to_string();
        let _ = progress_tx.send(progress);
        return;
    }

    let plan = build_benchmark_plan(
        &audit.hardware,
        &mods,
        &BenchmarkRunConfig {
            mode: options.mode,
            api_toggle: options.api_toggle,
            api_scope: options.api_scope,
            mc_version: Some(cluster.mc_version.clone()),
            ..BenchmarkRunConfig::default()
        },
    );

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
            avg_fps: None,
            duration_secs: None,
            note: None,
        })
        .collect();
    progress.progress_pct = 20.0;
    progress.status_message = format!("Benchmark plan ready ({} passes)...", plan.passes.len());
    let _ = progress_tx.send(progress.clone());

    // 3. Sequential Multi-Pass Execution Loop (with fresh world & temporary benchmark mod per pass)
    let versions_dir = paths::versions_dir().ok();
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
        match spawn_blocking_cancellable(&mut cancel_rx, move || {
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
            Ok(Ok(Ok(world))) => {
                progress.world_source = Some(world.source.clone());
            }
            Ok(Ok(Err(err))) => {
                tracing::warn!(cluster_id, pass = %pass.id, error = %err, "failed to inject fresh benchmark world; continuing anyway");
            }
            Ok(Err(err)) => {
                tracing::warn!(cluster_id, pass = %pass.id, error = %err, "world injection task panicked");
            }
            Err(()) => {
                cancelled = true;
                break;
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

        if plan.api_plan.mechanism == VulkanToggleMechanism::NativeOptionsTxt
            && let Err(err) = write_graphics_backend(&game_dir, pass.graphics_backend).await
        {
            tracing::debug!(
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

        let agent_prep = {
            let gd = game_dir.clone();
            let loader = cluster.mc_loader;
            let pid = pass.id.clone();
            let warmup = plan.warmup_secs;
            let dur = plan.sample_duration_secs;
            tokio::task::spawn_blocking(move || {
                prepare_pass_benchmark_agent(&gd, loader, &pid, warmup, dur)
            })
            .await
            .ok()
            .and_then(Result::ok)
        };

        let (route_jvm_arg, extra_game_args) = launch_args_for_route(&route);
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
                fatal_error = Some(format!("Launch failed on {}: {err:#}", pass.label));
                if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                    entry.state = PassExecutionState::Failed;
                    entry.note = fatal_error.clone();
                }
                break;
            }
            Some(Ok(_launched)) => {}
        }

        progress.phase = DiagnosticsPhase::WaitingForGameExit;
        progress.progress_pct = 20.0 + (idx as f32 + 0.35) * pass_span;
        progress.status_message = format!(
            "{} is running automated {}s telemetry capture — confirmations & exit are handled automatically.",
            pass.label, plan.sample_duration_secs
        );
        let _ = progress_tx.send(progress.clone());

        let aborted = wait_for_game_exit(&state, cluster_id, &mut cancel_rx).await;

        if let Some(ref hook) = legacy_hook {
            cleanup_legacy_autojoin(hook);
        }

        if aborted {
            cancelled = true;
            if let Some(entry) = progress.pass_statuses.get_mut(idx) {
                entry.state = PassExecutionState::Skipped;
                entry.note = Some("Cancelled by user".to_string());
            }
            break;
        }

        let elapsed_secs = pass_start.elapsed().as_secs();
        let gd_tel = game_dir.clone();
        let recorded = tokio::task::spawn_blocking(move || {
            let metrics = read_pass_telemetry(&gd_tel);
            let _ = force_remove_injected_world_dir(&gd_tel);
            metrics
        })
        .await
        .ok()
        .flatten();

        let spark_urls = read_spark_urls_from_cluster_log(&cluster).await;
        let primary_spark = spark_urls.last().cloned();
        let mut notes = vec![format!("Completed in {elapsed_secs}s")];
        if let Some(ref m) = recorded
            && let Some(fps) = m.avg_fps
        {
            notes.push(format!("Avg FPS: {fps:.1}"));
        }
        if let Some(ref url) = primary_spark {
            notes.push(format!("Captured Spark report: {url}"));
        }

        let telemetry = SparkTelemetrySummary {
            spark_report_url: primary_spark.clone(),
            avg_fps: recorded.as_ref().and_then(|m| m.avg_fps),
            one_percent_low_fps: recorded.as_ref().and_then(|m| m.one_percent_low_fps),
            mspt_avg: recorded.as_ref().and_then(|m| m.mspt_avg),
            gc_pause_ms_max: recorded.as_ref().and_then(|m| m.gc_pause_ms_max),
            peak_heap_mb: recorded.as_ref().and_then(|m| m.peak_heap_mb),
        };
        let recorded_avg_fps = telemetry.avg_fps;

        let pass_result = BenchmarkPassResult {
            pass_id: pass.id.clone(),
            graphics_backend: pass.graphics_backend,
            succeeded: true,
            telemetry,
            notes,
        };

        if let Err(err) = sequencer.record_result(pass_result) {
            fatal_error = Some(err.to_string());
            break;
        }

        progress.progress_pct = 20.0 + (idx as f32 + 1.0) * pass_span;
        if let Some(entry) = progress.pass_statuses.get_mut(idx) {
            entry.state = PassExecutionState::Completed;
            entry.spark_url = primary_spark;
            entry.avg_fps = recorded_avg_fps;
            entry.duration_secs = Some(elapsed_secs);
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

    let payload = DiagnosticPayload::new(audit, config_report).with_benchmark_session(session);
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

async fn wait_for_game_exit(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    cancel_rx: &mut watch::Receiver<bool>,
) -> bool {
    loop {
        if *cancel_rx.borrow() {
            kill_cluster_game(state, cluster_id).await;
            return true;
        }
        if !state.games.is_active(cluster_id) {
            return false;
        }
        tokio::select! {
            biased;
            () = wait_for_cancel(cancel_rx) => {
                kill_cluster_game(state, cluster_id).await;
                return true;
            }
            _ = tokio::time::sleep(EXIT_POLL_INTERVAL) => {}
        }
    }
}

fn resolve_active_mods_dir(
    cluster: &Cluster,
    game_dir: &Path,
    custom_args: &str,
) -> LauncherResult<PathBuf> {
    if uses_cluster_mods_folder(cluster.mc_loader, cluster.mc_loader_version.as_deref(), custom_args)
    {
        Ok(paths::cluster_mods_dir(&cluster.folder_name)?)
    } else {
        Ok(game_dir.join(ContentType::Mod.folder_name()))
    }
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

    let inspected_linked = tokio::task::spawn_blocking(move || {
        pending_jar_paths
            .into_iter()
            .map(|path_opt| path_opt.and_then(|path| inspect_mod_jar(&path)))
            .collect::<Vec<_>>()
    })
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

    for (id, hash, was_enabled) in &restore.linked_artifacts {
        if !was_enabled {
            continue;
        }
        let target = want_enabled.contains(id.as_str());
        PackageStore::set_artifact_enabled_to(cluster_id, hash, target, &ctx).await?;
    }

    for (id, original_path, was_enabled) in &restore.unmanaged_files {
        if !was_enabled {
            continue;
        }
        let target = want_enabled.contains(id.as_str());
        set_unmanaged_jar_enabled(original_path, target).await?;
    }

    state.services.events.signal(Signal::ClustersChanged);
    Ok(())
}

async fn restore_cluster_state(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    restore: &ModRestoreState,
) {
    let ctx = state.services.content();
    for (_id, hash, was_enabled) in &restore.linked_artifacts {
        if let Err(err) =
            PackageStore::set_artifact_enabled_to(cluster_id, hash, *was_enabled, &ctx).await
        {
            tracing::warn!(cluster_id, %hash, error = %err, "failed to restore mod artifact state");
        }
    }

    for (_id, original_path, was_enabled) in &restore.unmanaged_files {
        if let Err(err) = set_unmanaged_jar_enabled(original_path, *was_enabled).await {
            tracing::warn!(
                cluster_id,
                path = %original_path.display(),
                error = %err,
                "failed to restore unmanaged mod file state"
            );
        }
    }

    if let Some(backend) = restore.original_graphics_backend
        && let Err(err) = write_graphics_backend(&restore.game_dir, backend).await
    {
        tracing::warn!(cluster_id, error = %err, "failed to restore graphics backend");
    }

    let game_dir_cleanup = restore.game_dir.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || {
        cleanup_benchmark_agent(&game_dir_cleanup);
        if let Err(err) = force_remove_injected_world_dir(&game_dir_cleanup) {
            tracing::warn!(cluster_id, error = %err, "failed to clean up injected benchmark world");
        }
    })
    .await
    {
        tracing::warn!(cluster_id, error = %err, "benchmark cleanup task panicked");
    }

    state.services.events.signal(Signal::ClustersChanged);
}

async fn set_unmanaged_jar_enabled(original_enabled_path: &Path, enabled: bool) -> std::io::Result<()> {
    let disabled_path = PathBuf::from(format!("{}.disabled", original_enabled_path.display()));
    if enabled {
        if !original_enabled_path.exists() && disabled_path.exists() {
            tokio::fs::rename(&disabled_path, original_enabled_path).await?;
        }
    } else if original_enabled_path.exists() && !disabled_path.exists() {
        tokio::fs::rename(original_enabled_path, &disabled_path).await?;
    }
    Ok(())
}

async fn read_spark_urls_from_cluster_log(cluster: &Cluster) -> Vec<String> {
    let Ok(log_path) = cluster_output_log(cluster) else {
        return Vec::new();
    };
    let Ok(contents) = tokio::fs::read_to_string(&log_path).await else {
        return Vec::new();
    };
    extract_spark_urls_from_log(&contents)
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
}
