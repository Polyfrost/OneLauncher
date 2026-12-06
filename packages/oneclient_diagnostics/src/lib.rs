//! Native automated performance diagnostic suite for OneClient / OneLauncher.

pub mod benchmark;
pub mod config_scraper;
pub mod env_audit;
pub mod report;

pub use benchmark::{
    ApiComparisonScope, AutoLoadRoute, AutoLoadStrategy, BENCHMARK_TEMP_MARKER,
    BENCHMARK_WORLD_FOLDER, BenchmarkError, BenchmarkMode, BenchmarkPass, BenchmarkPassKind,
    BenchmarkPassResult, BenchmarkPlan, BenchmarkRunConfig, BenchmarkSequencer,
    BenchmarkSessionReport, GraphicsApiPlan, GraphicsApiTestToggle, InjectedWorld,
    LEGACY_AUTOJOIN_CONFIG_FILE, LEGACY_AUTOJOIN_JVM_PROP, ModCategory, ModEntry,
    PreparedLegacyAutoJoin, SparkTelemetrySummary, VulkanToggleMechanism, WorldInjectionSource,
    apply_graphics_backend_to_options, build_benchmark_plan, classify_mod,
    cleanup_injected_world, cleanup_legacy_autojoin, discover_mods_in_dir, inject_benchmark_world,
    is_benchmark_pinned_mod, prepare_legacy_autojoin, resolve_auto_load_route,
    resolve_benchmark_world_template, resolve_graphics_api_plan, sample_diagnostic_mod_set,
    supports_native_quick_play,
};
pub use config_scraper::{
    ConfigFinding, ConfigScanReport, LauncherSource, PerformanceModOptions, ScrapedInstanceConfig,
    VideoOptions, default_lunar_roots, default_oneclient_roots, default_prism_roots,
    evaluate_config_findings, scan_lunar_root, scan_oneclient_root, scan_prism_root,
    scan_standard_launchers, scrape_instance_dir,
};
pub use env_audit::{
    AuditConfig, AuditWarning, BackgroundProcessAlert, CpuInfo, EnvironmentAudit, GpuInfo, GpuKind,
    GpuTopology, GpuVendor, HardwareProfile, MemoryInfo, ProcessAlertReason, ProcessThresholds,
    RamAllocationAdvice, RamAllocationStatus, RamBudgetBreakdown, WarningSeverity,
    evaluate_ram_allocation, refresh_environment_audit, refresh_environment_audit_with,
    refresh_hardware_memory, run_environment_audit, run_environment_audit_with,
};
pub use report::{
    ClipboardTarget, DEFAULT_MCLOGS_ENDPOINT, DIAGNOSTIC_SCHEMA_VERSION, DiagnosticPayload,
    MclogsUploadResult, PayloadFormat, PublishOutcome, SystemClipboard, UploadError,
    copy_to_clipboard, publish_diagnostic_report, publish_diagnostic_report_blocking,
    redact_sensitive_paths, upload_to_mclogs, upload_to_mclogs_blocking,
    upload_to_mclogs_endpoint, upload_to_mclogs_endpoint_blocking,
};
