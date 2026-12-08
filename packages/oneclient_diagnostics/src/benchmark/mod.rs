pub mod bench_agent;
pub mod categories;
pub mod graphics_api;
pub mod mod_metadata;
pub mod world_routing;

use std::collections::HashSet;
use std::fmt::{self, Write as _};

use oneclient_common::domain::GraphicsBackend;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::env_audit::HardwareProfile;

pub use bench_agent::{
    BENCHMARK_AGENT_CONFIG_FILE, BENCHMARK_AGENT_DIR_NAME, BENCHMARK_AGENT_JAR_BYTES,
    BENCHMARK_AGENT_JAR_NAME, BENCHMARK_TELEMETRY_FILE, PreparedBenchmarkAgent,
    RecordedPassTelemetry, SPARK_JAVAAGENT_JAR_NAME, cleanup_benchmark_agent,
    inspect_embedded_agent_entries, prepare_pass_benchmark_agent,
    prepare_pass_benchmark_agent_with_spark, prepare_spark_javaagent_from_jar, read_pass_telemetry,
};
pub use categories::{
    ModCategory, ModEntry, classify_mod, discover_mods_in_dir, is_benchmark_pinned_mod,
    is_oneclient_base_or_spark_mod, sample_diagnostic_mod_set,
};
pub use graphics_api::{
    ApiComparisonScope, GraphicsApiPlan, GraphicsApiTestToggle, VulkanToggleMechanism,
    apply_graphics_backend_to_options, resolve_graphics_api_plan,
};
pub use mod_metadata::{
    IMPLICIT_MOD_IDS, ParsedModMetadata, apply_fabric_dependency_overrides, inspect_mod_jar,
    inspect_mod_jar_bytes, is_implicit_mod_dependency, parse_fabric_mod_json,
    parse_forge_mods_toml, parse_legacy_mcmod_info, parse_quilt_mod_json,
    resolve_required_dependency_closure,
};
pub use world_routing::{
    AutoLoadRoute, AutoLoadStrategy, BENCHMARK_TEMP_MARKER, BENCHMARK_WORLD_FOLDER, InjectedWorld,
    LEGACY_AUTOJOIN_CONFIG_FILE, LEGACY_AUTOJOIN_JVM_PROP, PreparedLegacyAutoJoin,
    WorldInjectionSource, WorldVersionSpec, cleanup_injected_world, cleanup_legacy_autojoin,
    force_remove_injected_world_dir, inject_benchmark_world,
    inject_benchmark_world_with_versions_dir, prepare_legacy_autojoin,
    probe_client_jar_bytes_world_version, probe_client_jar_world_version,
    probe_versions_dir_world_version, read_level_dat_data_version, resolve_auto_load_route,
    resolve_benchmark_world_template, resolve_world_version_spec, supports_native_quick_play,
    synthesize_split_world_gen_settings_dat, synthesize_versioned_level_dat,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkMode {
    /// Three-pass baseline: Pass 1 = Current profile, Pass 2 = Vanilla (no external mods),
    /// Pass 3 = Safe Mode (Core Performance + required dependencies only).
    #[default]
    Standard,
    /// Five-pass cumulative category search:
    /// Current -> No External/Online -> No HUD -> No QOL -> No Utility.
    AdvancedDiagnostics,
}

impl fmt::Display for BenchmarkMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Standard => "Standard (Three-Pass: Current -> External mods disabled -> Safe Mode)",
            Self::AdvancedDiagnostics => "Advanced Diagnostics (5-Pass Category Search)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkPassKind {
    StandardCurrent,
    StandardVanilla,
    StandardSafeMode,
    AdvancedCurrent,
    AdvancedNoExternalOnline,
    AdvancedNoHud,
    AdvancedNoQol,
    AdvancedNoUtility,
    ApiComparison { base_pass_id: String },
    ExternalClientComparison {
        launcher: String,
        instance_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkRunConfig {
    pub mode: BenchmarkMode,
    pub api_toggle: GraphicsApiTestToggle,
    pub api_scope: ApiComparisonScope,
    pub mc_version: Option<String>,
    pub sample_duration_secs: u32,
    pub warmup_secs: u32,
}

impl Default for BenchmarkRunConfig {
    fn default() -> Self {
        Self {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            api_scope: ApiComparisonScope::BaselineOnly,
            mc_version: None,
            sample_duration_secs: 30,
            warmup_secs: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkPass {
    pub index: usize,
    pub id: String,
    pub label: String,
    pub kind: BenchmarkPassKind,
    pub graphics_backend: GraphicsBackend,
    pub excluded_categories: Vec<ModCategory>,
    pub enabled_mods: Vec<String>,
    pub disabled_mods: Vec<String>,
    pub safe_mode_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SparkTelemetrySummary {
    pub spark_report_url: Option<String>,
    pub avg_fps: Option<f32>,
    pub one_percent_low_fps: Option<f32>,
    pub mspt_avg: Option<f32>,
    pub gc_pause_ms_max: Option<f32>,
    pub peak_heap_mb: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkPassResult {
    pub pass_id: String,
    pub graphics_backend: GraphicsBackend,
    pub succeeded: bool,
    pub telemetry: SparkTelemetrySummary,
    pub notes: Vec<String>,
    #[serde(default)]
    pub isolated_log_url: Option<String>,
    #[serde(default)]
    pub f3_debug_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkPlan {
    pub mode: BenchmarkMode,
    pub api_plan: GraphicsApiPlan,
    pub total_mods_considered: usize,
    pub sample_duration_secs: u32,
    pub warmup_secs: u32,
    pub passes: Vec<BenchmarkPass>,
}

impl BenchmarkPlan {
    #[must_use]
    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "=== Benchmark Sequence Plan ===");
        let _ = writeln!(out, "Mode: {}", self.mode);
        let _ = writeln!(
            out,
            "Timing: {}s warmup + {}s capture per pass | Mods evaluated: {}",
            self.warmup_secs, self.sample_duration_secs, self.total_mods_considered
        );
        let _ = writeln!(
            out,
            "Graphics API Policy: {:?} | Backends: {:?} | Mechanism: {:?}",
            self.api_plan.toggle, self.api_plan.backends_to_test, self.api_plan.mechanism
        );
        let _ = writeln!(out, "API Rationale: {}", self.api_plan.reason);
        if let Some(advisory) = &self.api_plan.advisory {
            let _ = writeln!(out, "API Advisory: {advisory}");
        }

        let _ = writeln!(out, "\nPlanned Passes ({}):", self.passes.len());
        for pass in &self.passes {
            let excluded = if pass.excluded_categories.is_empty() {
                "None".to_string()
            } else {
                pass.excluded_categories
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                out,
                "  {}. [{}] {} | Backend: {} | Excluded: [{}] | Enabled mods: {}, Disabled mods: {}",
                pass.index,
                pass.id,
                pass.label,
                pass.graphics_backend,
                excluded,
                pass.enabled_mods.len(),
                pass.disabled_mods.len()
            );
        }

        out
    }
}

impl fmt::Display for BenchmarkPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_summary())
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BenchmarkError {
    #[error("all planned benchmark passes are already complete")]
    AlreadyComplete,
    #[error("expected result for pass '{expected}', got '{actual}'")]
    PassOrderMismatch { expected: String, actual: String },
    #[error("benchmark session is incomplete ({completed}/{total} passes finished)")]
    Incomplete { completed: usize, total: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSessionReport {
    pub plan: BenchmarkPlan,
    pub results: Vec<BenchmarkPassResult>,
}

#[derive(Debug, Clone)]
pub struct BenchmarkSequencer {
    plan: BenchmarkPlan,
    results: Vec<BenchmarkPassResult>,
}

impl BenchmarkSequencer {
    #[must_use]
    pub fn new(plan: BenchmarkPlan) -> Self {
        Self {
            plan,
            results: Vec::new(),
        }
    }

    #[must_use]
    pub fn plan(&self) -> &BenchmarkPlan {
        &self.plan
    }

    #[must_use]
    pub fn current_pass(&self) -> Option<&BenchmarkPass> {
        self.plan.passes.get(self.results.len())
    }

    #[must_use]
    pub fn completed_results(&self) -> &[BenchmarkPassResult] {
        &self.results
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.results.len() >= self.plan.passes.len()
    }

    pub fn record_result(&mut self, result: BenchmarkPassResult) -> Result<(), BenchmarkError> {
        let Some(expected) = self.current_pass() else {
            return Err(BenchmarkError::AlreadyComplete);
        };
        if expected.id != result.pass_id {
            return Err(BenchmarkError::PassOrderMismatch {
                expected: expected.id.clone(),
                actual: result.pass_id,
            });
        }
        self.results.push(result);
        Ok(())
    }

    pub fn into_report(self) -> Result<BenchmarkSessionReport, BenchmarkError> {
        if !self.is_complete() {
            return Err(BenchmarkError::Incomplete {
                completed: self.results.len(),
                total: self.plan.passes.len(),
            });
        }
        Ok(BenchmarkSessionReport {
            plan: self.plan,
            results: self.results,
        })
    }
}

#[must_use]
pub fn build_benchmark_plan(
    hardware: &HardwareProfile,
    mods: &[ModEntry],
    config: &BenchmarkRunConfig,
) -> BenchmarkPlan {
    let vulkanmod_available = mods.iter().any(|m| {
        m.enabled && m.id.to_ascii_lowercase().contains("vulkanmod")
    });
    let api_plan = resolve_graphics_api_plan(
        hardware,
        config.mc_version.as_deref(),
        vulkanmod_available,
        config.api_toggle,
    );

    let active_mods: Vec<&ModEntry> = mods.iter().filter(|m| m.enabled).collect();
    let mut base_passes = match config.mode {
        BenchmarkMode::Standard => build_standard_passes(&active_mods),
        BenchmarkMode::AdvancedDiagnostics => build_advanced_passes(&active_mods),
    };

    if api_plan.vulkan_enabled {
        let extra = match config.api_scope {
            ApiComparisonScope::BaselineOnly => base_passes
                .first()
                .map(|first| vec![make_vulkan_mirror(first)])
                .unwrap_or_default(),
            ApiComparisonScope::MirrorAllPasses => {
                base_passes.iter().map(make_vulkan_mirror).collect()
            }
        };
        base_passes.extend(extra);
    }

    for (idx, pass) in base_passes.iter_mut().enumerate() {
        pass.index = idx + 1;
    }

    BenchmarkPlan {
        mode: config.mode,
        api_plan,
        total_mods_considered: active_mods.len(),
        sample_duration_secs: config.sample_duration_secs,
        warmup_secs: config.warmup_secs,
        passes: base_passes,
    }
}

fn build_standard_passes(active_mods: &[&ModEntry]) -> Vec<BenchmarkPass> {
    let all_ids: Vec<String> = active_mods.iter().map(|m| m.id.clone()).collect();

    // Pass 2: External mods disabled — disable external and performance mods, keeping only
    // OneClient core, Spark, and their recursive required dependencies.
    let vanilla_seeds: HashSet<String> = active_mods
        .iter()
        .filter(|m| {
            let key = format!("{} {} {}", m.id, m.name, m.file_name);
            is_oneclient_base_or_spark_mod(&key) || m.pinned_for_benchmark
        })
        .map(|m| m.id.clone())
        .collect();
    let vanilla_kept = resolve_required_dependency_closure(active_mods, &vanilla_seeds);

    let mut vanilla_enabled = Vec::new();
    let mut vanilla_disabled = Vec::new();
    for m in active_mods {
        if vanilla_kept.contains(&m.id) {
            vanilla_enabled.push(m.id.clone());
        } else {
            vanilla_disabled.push(m.id.clone());
        }
    }

    let safe_seeds: HashSet<String> = active_mods
        .iter()
        .filter(|m| m.category == ModCategory::CorePerformance || m.pinned_for_benchmark)
        .map(|m| m.id.clone())
        .collect();
    let safe_kept = resolve_required_dependency_closure(active_mods, &safe_seeds);

    let mut safe_enabled = Vec::new();
    let mut safe_disabled = Vec::new();
    for m in active_mods {
        if safe_kept.contains(&m.id) {
            safe_enabled.push(m.id.clone());
        } else {
            safe_disabled.push(m.id.clone());
        }
    }

    vec![
        BenchmarkPass {
            index: 1,
            id: "standard_pass_1_current".to_string(),
            label: "Pass 1: Current Profile".to_string(),
            kind: BenchmarkPassKind::StandardCurrent,
            graphics_backend: GraphicsBackend::OpenGl,
            excluded_categories: Vec::new(),
            enabled_mods: all_ids,
            disabled_mods: Vec::new(),
            safe_mode_only: false,
        },
        BenchmarkPass {
            index: 2,
            id: "standard_pass_2_vanilla".to_string(),
            label: "Pass 2: External mods disabled".to_string(),
            kind: BenchmarkPassKind::StandardVanilla,
            graphics_backend: GraphicsBackend::OpenGl,
            excluded_categories: vec![
                ModCategory::CorePerformance,
                ModCategory::ExternalOnline,
                ModCategory::Hud,
                ModCategory::Qol,
                ModCategory::Utility,
                ModCategory::Uncategorized,
            ],
            enabled_mods: vanilla_enabled,
            disabled_mods: vanilla_disabled,
            safe_mode_only: false,
        },
        BenchmarkPass {
            index: 3,
            id: "standard_pass_3_safe_mode".to_string(),
            label: "Pass 3: Safe Mode (Core Performance + Dependencies)".to_string(),
            kind: BenchmarkPassKind::StandardSafeMode,
            graphics_backend: GraphicsBackend::OpenGl,
            excluded_categories: vec![
                ModCategory::ExternalOnline,
                ModCategory::Hud,
                ModCategory::Qol,
                ModCategory::Utility,
                ModCategory::Uncategorized,
            ],
            enabled_mods: safe_enabled,
            disabled_mods: safe_disabled,
            safe_mode_only: true,
        },
    ]
}

fn build_advanced_passes(active_mods: &[&ModEntry]) -> Vec<BenchmarkPass> {
    let stages: [(&str, &str, BenchmarkPassKind, &[ModCategory]); 5] = [
        (
            "adv_pass_1_current",
            "Pass 1: Current Profile",
            BenchmarkPassKind::AdvancedCurrent,
            &[],
        ),
        (
            "adv_pass_2_no_external_online",
            "Pass 2: No External/Online",
            BenchmarkPassKind::AdvancedNoExternalOnline,
            &[ModCategory::ExternalOnline],
        ),
        (
            "adv_pass_3_no_hud",
            "Pass 3: No HUD",
            BenchmarkPassKind::AdvancedNoHud,
            &[ModCategory::ExternalOnline, ModCategory::Hud],
        ),
        (
            "adv_pass_4_no_qol",
            "Pass 4: No QOL",
            BenchmarkPassKind::AdvancedNoQol,
            &[
                ModCategory::ExternalOnline,
                ModCategory::Hud,
                ModCategory::Qol,
            ],
        ),
        (
            "adv_pass_5_no_utility",
            "Pass 5: No Utility",
            BenchmarkPassKind::AdvancedNoUtility,
            &[
                ModCategory::ExternalOnline,
                ModCategory::Hud,
                ModCategory::Qol,
                ModCategory::Utility,
            ],
        ),
    ];

    stages
        .into_iter()
        .enumerate()
        .map(|(idx, (id, label, kind, excluded))| {
            let seeds: HashSet<String> = active_mods
                .iter()
                .filter(|m| m.pinned_for_benchmark || !excluded.contains(&m.category))
                .map(|m| m.id.clone())
                .collect();
            let kept = resolve_required_dependency_closure(active_mods, &seeds);

            let mut enabled_mods = Vec::new();
            let mut disabled_mods = Vec::new();
            for m in active_mods {
                if kept.contains(&m.id) {
                    enabled_mods.push(m.id.clone());
                } else {
                    disabled_mods.push(m.id.clone());
                }
            }
            BenchmarkPass {
                index: idx + 1,
                id: id.to_string(),
                label: label.to_string(),
                kind,
                graphics_backend: GraphicsBackend::OpenGl,
                excluded_categories: excluded.to_vec(),
                enabled_mods,
                disabled_mods,
                safe_mode_only: false,
            }
        })
        .collect()
}

fn make_vulkan_mirror(base: &BenchmarkPass) -> BenchmarkPass {
    BenchmarkPass {
        index: 0,
        id: format!("{}_vulkan", base.id),
        label: format!("{} [Vulkan API]", base.label),
        kind: BenchmarkPassKind::ApiComparison {
            base_pass_id: base.id.clone(),
        },
        graphics_backend: GraphicsBackend::Vulkan,
        excluded_categories: base.excluded_categories.clone(),
        enabled_mods: base.enabled_mods.clone(),
        disabled_mods: base.disabled_mods.clone(),
        safe_mode_only: base.safe_mode_only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env_audit::{CpuInfo, GpuInfo, GpuKind, GpuTopology, GpuVendor, MemoryInfo};

    fn hardware(topology: GpuTopology) -> HardwareProfile {
        let (kind, shared) = match topology {
            GpuTopology::IntegratedOnly => (GpuKind::Integrated, true),
            _ => (GpuKind::Discrete, false),
        };
        HardwareProfile {
            os_version: Some("Windows 11".to_string()),
            cpu: CpuInfo {
                model: "AMD Ryzen 5 8600G w/ Radeon 760M Graphics".to_string(),
                vendor_id: "AuthenticAMD".to_string(),
                physical_cores: Some(6),
                logical_cores: 12,
                base_frequency_mhz: 4300,
                architecture: "x86_64".to_string(),
            },
            memory: MemoryInfo {
                total_usable_bytes: 13_705 * 1024 * 1024,
                total_usable_mb: 13_705,
                available_bytes: 8_000 * 1024 * 1024,
                available_mb: 8_000,
                used_bytes: 5_705 * 1024 * 1024,
                used_mb: 5_705,
                installed_physical_bytes: Some(16_384 * 1024 * 1024),
                installed_physical_mb: Some(16_384),
                hardware_reserved_mb: Some(2_679),
            },
            gpus: vec![GpuInfo {
                name: "Test GPU".to_string(),
                vendor: GpuVendor::Amd,
                kind,
                vram_bytes: Some(2_147_483_648),
                vram_mb: Some(2048),
                shared_memory: shared,
                pnp_device_id: None,
            }],
            gpu_topology: topology,
        }
    }

    #[test]
    fn standard_mode_runs_two_passes_on_igpu_and_keeps_core_perf_mods_in_safe_mode() {
        let igpu = hardware(GpuTopology::IntegratedOnly);
        let mods = sample_diagnostic_mod_set();
        let config = BenchmarkRunConfig {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            mc_version: Some("26.2".to_string()),
            ..BenchmarkRunConfig::default()
        };

        let plan = build_benchmark_plan(&igpu, &mods, &config);
        assert!(!plan.api_plan.vulkan_enabled);
        assert!(plan.api_plan.vulkan_disabled_by_igpu_default);
        assert_eq!(plan.passes.len(), 3);

        let pass1 = &plan.passes[0];
        assert_eq!(pass1.kind, BenchmarkPassKind::StandardCurrent);
        assert!(pass1.disabled_mods.is_empty());
        assert_eq!(pass1.enabled_mods.len(), mods.len());

        let pass2 = &plan.passes[1];
        assert_eq!(pass2.kind, BenchmarkPassKind::StandardVanilla);
        assert!(pass2.enabled_mods.contains(&"spark".to_string()));
        assert!(pass2.enabled_mods.contains(&"fabric-api".to_string()));
        assert!(pass2.disabled_mods.contains(&"sodium".to_string()));
        assert!(pass2.disabled_mods.contains(&"polydium".to_string()));
        assert!(pass2.disabled_mods.contains(&"essential".to_string()));

        let pass3 = &plan.passes[2];
        assert_eq!(pass3.kind, BenchmarkPassKind::StandardSafeMode);
        assert!(pass3.safe_mode_only);
        assert!(pass3.enabled_mods.contains(&"sodium".to_string()));
        assert!(pass3.enabled_mods.contains(&"polydium".to_string()));
        assert!(pass3.enabled_mods.contains(&"spark".to_string()));
        assert!(pass3.disabled_mods.contains(&"essential".to_string()));
        assert!(pass3.disabled_mods.contains(&"appleskin".to_string()));
        assert!(pass3.disabled_mods.contains(&"continuity".to_string()));
        assert!(pass3.disabled_mods.contains(&"debugify".to_string()));
    }

    #[test]
    fn advanced_mode_executes_five_pass_cumulative_category_search() {
        let igpu = hardware(GpuTopology::IntegratedOnly);
        let mods = sample_diagnostic_mod_set();
        let config = BenchmarkRunConfig {
            mode: BenchmarkMode::AdvancedDiagnostics,
            api_toggle: GraphicsApiTestToggle::Auto,
            mc_version: Some("26.2".to_string()),
            ..BenchmarkRunConfig::default()
        };

        let plan = build_benchmark_plan(&igpu, &mods, &config);
        assert_eq!(plan.passes.len(), 5);
        assert_eq!(plan.passes[0].kind, BenchmarkPassKind::AdvancedCurrent);
        assert_eq!(
            plan.passes[1].kind,
            BenchmarkPassKind::AdvancedNoExternalOnline
        );
        assert_eq!(plan.passes[2].kind, BenchmarkPassKind::AdvancedNoHud);
        assert_eq!(plan.passes[3].kind, BenchmarkPassKind::AdvancedNoQol);
        assert_eq!(plan.passes[4].kind, BenchmarkPassKind::AdvancedNoUtility);

        // Pass 2 disables External/Online only
        assert!(plan.passes[1].disabled_mods.contains(&"essential".to_string()));
        assert!(!plan.passes[1].disabled_mods.contains(&"appleskin".to_string()));

        // Pass 3 cumulatively disables HUD
        assert!(plan.passes[2].disabled_mods.contains(&"essential".to_string()));
        assert!(plan.passes[2].disabled_mods.contains(&"appleskin".to_string()));

        // Pass 4 cumulatively disables QOL
        assert!(plan.passes[3].disabled_mods.contains(&"continuity".to_string()));

        // Pass 5 cumulatively disables Utility (while keeping pinned Spark)
        assert!(plan.passes[4].disabled_mods.contains(&"debugify".to_string()));
        assert!(plan.passes[4].enabled_mods.contains(&"spark".to_string()));
    }

    #[test]
    fn vulkan_opt_in_appends_api_comparison_passes_and_sequencer_tracks_completion() {
        let igpu = hardware(GpuTopology::IntegratedOnly);
        let mods = sample_diagnostic_mod_set();
        let config = BenchmarkRunConfig {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::ForceEnableVulkanComparison,
            api_scope: ApiComparisonScope::BaselineOnly,
            mc_version: Some("26.2".to_string()),
            ..BenchmarkRunConfig::default()
        };

        let plan = build_benchmark_plan(&igpu, &mods, &config);
        assert!(plan.api_plan.vulkan_enabled);
        assert_eq!(plan.passes.len(), 4);
        assert_eq!(plan.passes[3].graphics_backend, GraphicsBackend::Vulkan);

        let mut seq = BenchmarkSequencer::new(plan);
        assert!(!seq.is_complete());

        assert_eq!(
            seq.record_result(BenchmarkPassResult {
                pass_id: "wrong_id".to_string(),
                graphics_backend: GraphicsBackend::OpenGl,
                succeeded: true,
                telemetry: SparkTelemetrySummary::default(),
                notes: Vec::new(),
                isolated_log_url: None,
                f3_debug_lines: Vec::new(),
            }),
            Err(BenchmarkError::PassOrderMismatch {
                expected: "standard_pass_1_current".to_string(),
                actual: "wrong_id".to_string(),
            })
        );

        while let Some(pass) = seq.current_pass().cloned() {
            seq.record_result(BenchmarkPassResult {
                pass_id: pass.id,
                graphics_backend: pass.graphics_backend,
                succeeded: true,
                telemetry: SparkTelemetrySummary {
                    avg_fps: Some(180.0),
                    ..SparkTelemetrySummary::default()
                },
                notes: Vec::new(),
                isolated_log_url: None,
                f3_debug_lines: Vec::new(),
            })
            .expect("record pass result");
        }

        assert!(seq.is_complete());
        let report = seq.into_report().expect("complete report");
        assert_eq!(report.results.len(), 4);
    }

    #[test]
    fn standard_safe_mode_recursively_retains_dependencies_of_core_and_pinned_mods() {
        let igpu = hardware(GpuTopology::IntegratedOnly);
        let mods = vec![
            ModEntry {
                id: "artifact:polydium".to_string(),
                name: "Polydium".to_string(),
                file_name: "polydium.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                provided_mod_ids: vec!["polydium".to_string()],
                required_dependencies: vec!["fabric-language-kotlin".to_string()],
            },
            ModEntry {
                id: "artifact:oneconfig".to_string(),
                name: "OneConfig".to_string(),
                file_name: "oneconfig.jar".to_string(),
                enabled: true,
                category: ModCategory::Uncategorized,
                pinned_for_benchmark: true,
                provided_mod_ids: vec!["oneconfig".to_string()],
                required_dependencies: vec![
                    "polycompose".to_string(),
                    "fabric-language-kotlin".to_string(),
                ],
            },
            ModEntry {
                id: "artifact:polycompose".to_string(),
                name: "PolyCompose".to_string(),
                file_name: "polycompose.jar".to_string(),
                enabled: true,
                category: ModCategory::Uncategorized,
                pinned_for_benchmark: false,
                provided_mod_ids: vec!["polycompose".to_string()],
                required_dependencies: vec!["fabric-language-kotlin".to_string()],
            },
            ModEntry {
                id: "artifact:flk".to_string(),
                name: "Fabric Language Kotlin".to_string(),
                file_name: "fabric-language-kotlin.jar".to_string(),
                enabled: true,
                category: ModCategory::Uncategorized,
                pinned_for_benchmark: false,
                provided_mod_ids: vec!["fabric-language-kotlin".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:jade".to_string(),
                name: "Jade".to_string(),
                file_name: "Jade.jar".to_string(),
                enabled: true,
                category: ModCategory::Hud,
                pinned_for_benchmark: false,
                provided_mod_ids: vec!["jade".to_string()],
                required_dependencies: Vec::new(),
            },
        ];

        let plan = build_benchmark_plan(&igpu, &mods, &BenchmarkRunConfig::default());
        let pass2_vanilla = &plan.passes[1];
        assert_eq!(pass2_vanilla.kind, BenchmarkPassKind::StandardVanilla);
        assert!(pass2_vanilla.enabled_mods.contains(&"artifact:oneconfig".to_string()));
        assert!(pass2_vanilla.enabled_mods.contains(&"artifact:polycompose".to_string()));
        assert!(pass2_vanilla.enabled_mods.contains(&"artifact:flk".to_string()));
        assert!(pass2_vanilla.disabled_mods.contains(&"artifact:polydium".to_string()));
        assert!(pass2_vanilla.disabled_mods.contains(&"artifact:jade".to_string()));

        let pass3_safe = &plan.passes[2];
        assert_eq!(pass3_safe.kind, BenchmarkPassKind::StandardSafeMode);
        assert!(pass3_safe.enabled_mods.contains(&"artifact:polydium".to_string()));
        assert!(pass3_safe.enabled_mods.contains(&"artifact:oneconfig".to_string()));
        assert!(pass3_safe.enabled_mods.contains(&"artifact:polycompose".to_string()));
        assert!(pass3_safe.enabled_mods.contains(&"artifact:flk".to_string()));
        assert!(pass3_safe.disabled_mods.contains(&"artifact:jade".to_string()));
    }
}
