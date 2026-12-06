//! Native automated performance diagnostic suite for OneClient / OneLauncher.

pub mod benchmark;
pub mod config_scraper;
pub mod env_audit;

pub use benchmark::{
    ApiComparisonScope, BenchmarkError, BenchmarkMode, BenchmarkPass, BenchmarkPassKind,
    BenchmarkPassResult, BenchmarkPlan, BenchmarkRunConfig, BenchmarkSequencer,
    BenchmarkSessionReport, GraphicsApiPlan, GraphicsApiTestToggle, ModCategory, ModEntry,
    SparkTelemetrySummary, VulkanToggleMechanism, apply_graphics_backend_to_options,
    build_benchmark_plan, classify_mod, discover_mods_in_dir, is_benchmark_pinned_mod,
    resolve_graphics_api_plan, sample_diagnostic_mod_set,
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
    evaluate_ram_allocation, run_environment_audit, run_environment_audit_with,
};
