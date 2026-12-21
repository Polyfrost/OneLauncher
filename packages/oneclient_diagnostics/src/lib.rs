//! Native automated performance diagnostic suite for OneClient / OneLauncher.

pub mod benchmark;
pub mod config_scraper;
pub mod env_audit;
pub mod report;

pub use benchmark::{
    ApiComparisonScope, AutoLoadRoute, AutoLoadStrategy, BENCHMARK_AGENT_CONFIG_FILE,
    BENCHMARK_AGENT_DIR_NAME, BENCHMARK_AGENT_JAR_BYTES, BENCHMARK_AGENT_JAR_NAME,
    BENCHMARK_TELEMETRY_FILE, BENCHMARK_TEMP_MARKER, BENCHMARK_WORLD_FOLDER, BenchmarkError,
    BenchmarkMode, BenchmarkPass, BenchmarkPassKind, BenchmarkPassResult, BenchmarkPlan,
    BenchmarkRunConfig, BenchmarkSequencer, BenchmarkSessionReport, BuiltInPassId,
    CustomPassSpec, GraphicsApiPlan, GraphicsApiTestToggle, IMPLICIT_MOD_IDS, InjectedWorld,
    LEGACY_AUTOJOIN_CONFIG_FILE, LEGACY_AUTOJOIN_JVM_PROP, ModCategory, ModEntry,
    ParsedModMetadata, PreparedBenchmarkAgent, PreparedLegacyAutoJoin, RecordedPassTelemetry,
    SPARK_JAVAAGENT_JAR_NAME, SparkTelemetrySummary, VulkanToggleMechanism, WorldInjectionSource,
    WorldVersionSpec, apply_fabric_dependency_overrides, apply_graphics_backend_to_options,
    build_benchmark_plan, classify_mod, cleanup_benchmark_agent, cleanup_injected_world,
    cleanup_legacy_autojoin, conflicts_with_vulkanmod, discover_mods_in_dir,
    force_remove_injected_world_dir, inject_benchmark_world,
    inject_benchmark_world_with_versions_dir, inspect_embedded_agent_entries, inspect_mod_jar,
    inspect_mod_jar_bytes, inspect_mod_jars_parallel, is_benchmark_pinned_mod,
    is_implicit_mod_dependency, is_vulkanmod_entry,
    parse_fabric_mod_json, parse_forge_mods_toml, parse_legacy_mcmod_info, parse_quilt_mod_json,
    prepare_legacy_autojoin, prepare_pass_benchmark_agent,
    prepare_pass_benchmark_agent_with_spark, prepare_spark_javaagent_from_jar,
    probe_client_jar_bytes_world_version, probe_client_jar_world_version,
    probe_versions_dir_world_version, read_level_dat_data_version, read_pass_telemetry,
    resolve_auto_load_route, resolve_benchmark_world_template, resolve_graphics_api_plan,
    resolve_required_dependency_closure, resolve_world_version_spec, sample_diagnostic_mod_set,
    supports_native_quick_play, synthesize_split_world_gen_settings_dat,
    synthesize_versioned_level_dat,
};
pub use config_scraper::{
    ConfigFinding, ConfigScanReport, LauncherSource, PerformanceModOptions, ScrapedInstanceConfig,
    VideoOptions, default_lunar_roots, default_modrinth_roots, default_oneclient_roots,
    default_pandora_roots, default_prism_roots, evaluate_config_findings,
    sanitize_profile_jvm_args, scan_lunar_root, scan_modrinth_root, scan_oneclient_root,
    scan_pandora_root, scan_prism_root, scan_standard_launchers, scrape_instance_dir,
};
pub use env_audit::{
    AuditConfig, AuditWarning, BackgroundProcessAlert, CpuInfo, EnvironmentAudit, EventLogCategory,
    EventLogEntry, GpuInfo, GpuKind, GpuTopology, GpuVendor, HardwareProfile, MemoryInfo,
    ProcessAlertReason, ProcessThresholds, RamAllocationAdvice, RamAllocationStatus,
    RamBudgetBreakdown, StartupAppEntry, WarningSeverity, classify_startup_bloatware,
    collect_windows_event_log_alerts, collect_windows_startup_apps, detect_screen_recorder_label,
    evaluate_ram_allocation, parse_reg_query_run_output, parse_wevtutil_xml_output,
    refresh_environment_audit_opt_in, refresh_environment_audit_with, refresh_hardware_memory,
    run_environment_audit, run_environment_audit_opt_in, run_environment_audit_with,
};
pub use report::{
    BottleneckInsight, ClipboardTarget, DEFAULT_MCLOGS_ENDPOINT, DIAGNOSTIC_SCHEMA_VERSION,
    DiagnosticPayload, MclogsUploadResult, PayloadFormat, PublishOutcome, SystemClipboard,
    UploadError, copy_to_clipboard, publish_diagnostic_report_blocking, redact_sensitive_paths,
    upload_to_mclogs, upload_to_mclogs_endpoint, upload_to_mclogs_endpoint_blocking,
};
