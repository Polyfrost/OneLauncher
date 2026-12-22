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
    ModCategory, ModEntry, classify_mod, conflicts_with_vulkanmod, discover_mods_in_dir,
    is_benchmark_pinned_mod, is_vulkanmod_entry, sample_diagnostic_mod_set,
};
pub use graphics_api::{
    ApiComparisonScope, GraphicsApiPlan, GraphicsApiTestToggle, VulkanToggleMechanism,
    apply_graphics_backend_to_options, resolve_graphics_api_plan,
};
pub use mod_metadata::{
    IMPLICIT_MOD_IDS, ParsedModMetadata, apply_fabric_dependency_overrides, inspect_mod_jar,
    inspect_mod_jar_bytes, inspect_mod_jars_parallel, is_implicit_mod_dependency,
    parse_fabric_mod_json, parse_forge_mods_toml, parse_legacy_mcmod_info, parse_quilt_mod_json,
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
    /// Three-pass baseline: Pass 1 = Current profile, Pass 2 = External mods disabled,
    /// Pass 3 = Safe Mode (Core Performance + required dependencies only).
    #[default]
    Standard,
    /// Five-pass cumulative category search:
    /// Current -> No External/Online -> No HUD -> No QOL -> No Utility.
    AdvancedDiagnostics,
    /// Custom selection of built-in passes (and extensible for custom mod-set passes).
    Custom,
}

impl fmt::Display for BenchmarkMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Standard => {
                "Standard (Three-Pass: Current -> External mods disabled -> Safe Mode)"
            }
            Self::AdvancedDiagnostics => "Advanced Diagnostics (5-Pass Category Search)",
            Self::Custom => "Custom (Selected Passes)",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInPassId {
    CurrentProfile,
    ExternalModsDisabled,
    SafeMode,
    NoExternalOnline,
    NoHud,
    NoQol,
    NoUtility,
    WithoutHud,
    WithoutPolyPlus,
    WithoutSmartSearch,
}

impl BuiltInPassId {
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::CurrentProfile,
            Self::ExternalModsDisabled,
            Self::SafeMode,
            Self::NoExternalOnline,
            Self::NoHud,
            Self::NoQol,
            Self::NoUtility,
            Self::WithoutHud,
            Self::WithoutPolyPlus,
            Self::WithoutSmartSearch,
        ]
    }

    #[must_use]
    pub const fn default_custom_selection() -> &'static [Self] {
        &[
            Self::CurrentProfile,
            Self::ExternalModsDisabled,
            Self::SafeMode,
        ]
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CurrentProfile => "Current Profile",
            Self::ExternalModsDisabled => "External mods disabled",
            Self::SafeMode => "Safe Mode (Core Performance + deps)",
            Self::NoExternalOnline => "No External/Online Mods",
            Self::NoHud => "No HUD Mods",
            Self::NoQol => "No QOL Mods",
            Self::NoUtility => "No Utility Mods",
            Self::WithoutHud => "Without HUD mods",
            Self::WithoutPolyPlus => "Without PolyPlus",
            Self::WithoutSmartSearch => "Without SmartSearch",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::CurrentProfile => "All currently enabled mods.",
            Self::ExternalModsDisabled => "Disables external/user-added mods (online + local); keeps OneClient bundled mods & deps (auto-skipped if none).",
            Self::SafeMode => "Core Performance mods, OneClient core, Spark, and required dependencies only.",
            Self::NoExternalOnline => "Disables External/Online mods (Essential, Voice Chat, Discord, Replay, etc.).",
            Self::NoHud => "Disables External/Online + HUD overlay mods.",
            Self::NoQol => "Disables External/Online + HUD + QOL/shader mods.",
            Self::NoUtility => "Disables External/Online + HUD + QOL + Utility mods (keeps pinned core).",
            Self::WithoutHud => "Disables only HUD mods, so the difference to Current Profile is their cost.",
            Self::WithoutPolyPlus => "Disables only PolyPlus.",
            Self::WithoutSmartSearch => "Disables only SmartSearch.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CustomPassSpec {
    BuiltIn { pass: BuiltInPassId },
    /// Reserved for future user-created custom mod-set passes.
    CustomModSelection {
        id: String,
        label: String,
        enabled_mod_ids: Vec<String>,
    },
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
    Isolated { pass: BuiltInPassId },
    ApiComparison { base_pass_id: String },
    CustomModSet { name: String },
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
    #[serde(default)]
    pub custom_passes: Vec<CustomPassSpec>,
}

impl Default for BenchmarkRunConfig {
    fn default() -> Self {
        Self {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            api_scope: ApiComparisonScope::BaselineOnly,
            mc_version: None,
            sample_duration_secs: 30,
            warmup_secs: 15,
            custom_passes: Vec::new(),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_point_one_percent_low_fps: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_time_p95_ms: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_time_p99_ms: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stutter_count_33ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stutter_count_50ms: Option<u32>,
    pub mspt_avg: Option<f32>,
    pub gc_pause_ms_max: Option<f32>,
    pub peak_heap_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_process_rss_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_cpu_avg_pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_cpu_peak_pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_min_available_ram_mb: Option<u64>,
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
    #[serde(default)]
    pub skipped_pass_notes: Vec<String>,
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

        if !self.skipped_pass_notes.is_empty() {
            let _ = writeln!(out, "\nSkipped Passes:");
            for note in &self.skipped_pass_notes {
                let _ = writeln!(out, "  - {note}");
            }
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
    let vulkanmod_available = mods.iter().any(|m| m.enabled && is_vulkanmod_entry(m));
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
        BenchmarkMode::Custom => build_custom_passes(&active_mods, &config.custom_passes),
    };

    // Runs before VulkanMod is stripped, which would make an empty isolated pass look like it disables something.
    let mut skipped_pass_notes = Vec::new();
    base_passes.retain(|pass| {
        let redundant = matches!(pass.kind, BenchmarkPassKind::Isolated { .. })
            && pass.disabled_mods.is_empty();
        if redundant {
            skipped_pass_notes.push(format!(
                "Skipped {}: nothing to disable. The mod is not enabled, another mod requires it, or it bundles the only copy of Polydium.",
                pass.label
            ));
        }
        !redundant
    });

    if api_plan.toggle == GraphicsApiTestToggle::KeepDefault {
        for pass in &mut base_passes {
            pass.graphics_backend = GraphicsBackend::Default;
        }
    } else if api_plan.vulkan_enabled && api_plan.mechanism == VulkanToggleMechanism::VulkanModToggle {
        // On MC < 26.2, ensure OpenGL baseline passes disable VulkanMod so they actually render via OpenGL.
        for pass in &mut base_passes {
            strip_vulkanmod_from_opengl_pass(pass, &active_mods);
        }
    }

    let before_len = base_passes.len();
    base_passes.retain(|pass| {
        !(pass.kind == BenchmarkPassKind::StandardVanilla && pass.disabled_mods.is_empty())
    });
    if base_passes.len() < before_len {
        skipped_pass_notes.push(
            "Skipped External mods disabled pass: no external (user-added online or local) mods are currently enabled.".to_string(),
        );
    }

    if matches!(
        config.mode,
        BenchmarkMode::Standard | BenchmarkMode::AdvancedDiagnostics
    ) {
        let mut retained: Vec<BenchmarkPass> = Vec::with_capacity(base_passes.len());
        let mut seen_signatures: Vec<(GraphicsBackend, Vec<String>, String)> = Vec::new();
        for pass in base_passes {
            let mut sorted_enabled = pass.enabled_mods.clone();
            sorted_enabled.sort();
            if let Some((_, _, earlier_label)) = seen_signatures
                .iter()
                .find(|(backend, enabled, _)| *backend == pass.graphics_backend && *enabled == sorted_enabled)
            {
                skipped_pass_notes.push(format!(
                    "Skipped {}: active mod set is identical to {} (no additional mods in excluded categories were enabled).",
                    pass.label, earlier_label
                ));
                continue;
            }
            seen_signatures.push((pass.graphics_backend, sorted_enabled, pass.label.clone()));
            retained.push(pass);
        }
        base_passes = retained;
    }

    for (idx, pass) in base_passes.iter_mut().enumerate() {
        pass.index = idx + 1;
        pass.label = renumber_pass_label(pass.index, &pass.label);
    }

    if api_plan.vulkan_enabled {
        let mechanism = api_plan.mechanism;
        let extra = match config.api_scope {
            ApiComparisonScope::BaselineOnly => base_passes
                .first()
                .map(|first| vec![make_vulkan_mirror(first, &active_mods, mechanism)])
                .unwrap_or_default(),
            ApiComparisonScope::MirrorAllPasses => base_passes
                .iter()
                .map(|p| make_vulkan_mirror(p, &active_mods, mechanism))
                .collect(),
        };
        base_passes.extend(extra);
    }

    for (idx, pass) in base_passes.iter_mut().enumerate() {
        pass.index = idx + 1;
        pass.label = renumber_pass_label(pass.index, &pass.label);
    }

    BenchmarkPlan {
        mode: config.mode,
        api_plan,
        total_mods_considered: active_mods.len(),
        sample_duration_secs: config.sample_duration_secs,
        warmup_secs: config.warmup_secs,
        passes: base_passes,
        skipped_pass_notes,
    }
}

fn partition_mods_with_closure(
    active_mods: &[&ModEntry],
    seeds: &HashSet<String>,
) -> (Vec<String>, Vec<String>) {
    let kept = resolve_required_dependency_closure(active_mods, seeds);
    let mut enabled_mods = Vec::new();
    let mut disabled_mods = Vec::new();
    for m in active_mods {
        if kept.contains(&m.id) {
            enabled_mods.push(m.id.clone());
        } else {
            disabled_mods.push(m.id.clone());
        }
    }
    (enabled_mods, disabled_mods)
}

fn build_builtin_pass(active_mods: &[&ModEntry], pass_id: BuiltInPassId) -> BenchmarkPass {
    match pass_id {
        BuiltInPassId::CurrentProfile => {
            let all_ids: Vec<String> = active_mods.iter().map(|m| m.id.clone()).collect();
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
            }
        }
        BuiltInPassId::ExternalModsDisabled => {
            // Pass 2: External mods disabled — disable user-added online/local external mods only,
            // keeping all OneClient bundled mods and their recursive required dependencies active.
            let non_external_seeds: HashSet<String> = active_mods
                .iter()
                .filter(|m| !m.is_external || m.pinned_for_benchmark)
                .map(|m| m.id.clone())
                .collect();
            let (kept_enabled, external_disabled) =
                partition_mods_with_closure(active_mods, &non_external_seeds);
            BenchmarkPass {
                index: 2,
                id: "standard_pass_2_vanilla".to_string(),
                label: "Pass 2: External mods disabled".to_string(),
                kind: BenchmarkPassKind::StandardVanilla,
                graphics_backend: GraphicsBackend::OpenGl,
                excluded_categories: vec![ModCategory::ExternalOnline],
                enabled_mods: kept_enabled,
                disabled_mods: external_disabled,
                safe_mode_only: false,
            }
        }
        BuiltInPassId::SafeMode => {
            let safe_seeds: HashSet<String> = active_mods
                .iter()
                .filter(|m| m.category == ModCategory::CorePerformance || m.pinned_for_benchmark)
                .map(|m| m.id.clone())
                .collect();
            let (safe_enabled, safe_disabled) =
                partition_mods_with_closure(active_mods, &safe_seeds);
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
            }
        }
        BuiltInPassId::WithoutHud
        | BuiltInPassId::WithoutPolyPlus
        | BuiltInPassId::WithoutSmartSearch => {
            let provides = |m: &ModEntry, id: &str| m.provided_mod_ids.iter().any(|p| p == id);
            // Some PolyPlus releases bundle Polydium, removing both would blame PolyPlus for the difference.
            let only_polydium_source = |m: &ModEntry| {
                provides(m, "polydium")
                    && !active_mods.iter().any(|o| o.id != m.id && provides(o, "polydium"))
            };
            let is_target = |m: &ModEntry| match pass_id {
                BuiltInPassId::WithoutHud => m.category == ModCategory::Hud,
                BuiltInPassId::WithoutPolyPlus => provides(m, "polyplus") && !only_polydium_source(m),
                _ => provides(m, "smartsearch"),
            };
            let seeds: HashSet<String> = active_mods
                .iter()
                .filter(|m| m.pinned_for_benchmark || !is_target(m))
                .map(|m| m.id.clone())
                .collect();
            let (enabled_mods, disabled_mods) = partition_mods_with_closure(active_mods, &seeds);
            let kept_by_dependents = active_mods
                .iter()
                .any(|m| is_target(m) && enabled_mods.contains(&m.id));
            let label = if kept_by_dependents {
                let removed: Vec<_> = active_mods
                    .iter()
                    .filter(|m| disabled_mods.contains(&m.id))
                    .map(|m| m.name.as_str())
                    .collect();
                format!("{} (only {} removed)", pass_id.label(), removed.join(", "))
            } else {
                pass_id.label().to_string()
            };
            let id = match pass_id {
                BuiltInPassId::WithoutHud => "isolated_without_hud",
                BuiltInPassId::WithoutPolyPlus => "isolated_without_polyplus",
                _ => "isolated_without_smartsearch",
            };
            BenchmarkPass {
                index: 0,
                id: id.to_string(),
                label,
                kind: BenchmarkPassKind::Isolated { pass: pass_id },
                graphics_backend: GraphicsBackend::OpenGl,
                excluded_categories: if pass_id == BuiltInPassId::WithoutHud && !kept_by_dependents {
                    vec![ModCategory::Hud]
                } else {
                    Vec::new()
                },
                enabled_mods,
                disabled_mods,
                safe_mode_only: false,
            }
        }
        BuiltInPassId::NoExternalOnline
        | BuiltInPassId::NoHud
        | BuiltInPassId::NoQol
        | BuiltInPassId::NoUtility => {
            let (id, label, kind, excluded): (
                &str,
                &str,
                BenchmarkPassKind,
                &[ModCategory],
            ) = match pass_id {
                BuiltInPassId::NoExternalOnline => (
                    "adv_pass_2_no_external_online",
                    "Pass 2: No External/Online",
                    BenchmarkPassKind::AdvancedNoExternalOnline,
                    &[ModCategory::ExternalOnline],
                ),
                BuiltInPassId::NoHud => (
                    "adv_pass_3_no_hud",
                    "Pass 3: No HUD",
                    BenchmarkPassKind::AdvancedNoHud,
                    &[ModCategory::ExternalOnline, ModCategory::Hud],
                ),
                BuiltInPassId::NoQol => (
                    "adv_pass_4_no_qol",
                    "Pass 4: No QOL",
                    BenchmarkPassKind::AdvancedNoQol,
                    &[
                        ModCategory::ExternalOnline,
                        ModCategory::Hud,
                        ModCategory::Qol,
                    ],
                ),
                BuiltInPassId::NoUtility => (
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
                _ => unreachable!(),
            };
            let seeds: HashSet<String> = active_mods
                .iter()
                .filter(|m| m.pinned_for_benchmark || !excluded.contains(&m.category))
                .map(|m| m.id.clone())
                .collect();
            let (enabled_mods, disabled_mods) = partition_mods_with_closure(active_mods, &seeds);
            BenchmarkPass {
                index: 0,
                id: id.to_string(),
                label: label.to_string(),
                kind,
                graphics_backend: GraphicsBackend::OpenGl,
                excluded_categories: excluded.to_vec(),
                enabled_mods,
                disabled_mods,
                safe_mode_only: false,
            }
        }
    }
}

fn build_standard_passes(active_mods: &[&ModEntry]) -> Vec<BenchmarkPass> {
    vec![
        build_builtin_pass(active_mods, BuiltInPassId::CurrentProfile),
        build_builtin_pass(active_mods, BuiltInPassId::ExternalModsDisabled),
        build_builtin_pass(active_mods, BuiltInPassId::SafeMode),
    ]
}

fn build_advanced_passes(active_mods: &[&ModEntry]) -> Vec<BenchmarkPass> {
    let mut current = build_builtin_pass(active_mods, BuiltInPassId::CurrentProfile);
    current.id = "adv_pass_1_current".to_string();
    current.kind = BenchmarkPassKind::AdvancedCurrent;
    vec![
        current,
        build_builtin_pass(active_mods, BuiltInPassId::NoExternalOnline),
        build_builtin_pass(active_mods, BuiltInPassId::NoHud),
        build_builtin_pass(active_mods, BuiltInPassId::NoQol),
        build_builtin_pass(active_mods, BuiltInPassId::NoUtility),
    ]
}

fn build_custom_passes(active_mods: &[&ModEntry], specs: &[CustomPassSpec]) -> Vec<BenchmarkPass> {
    let mut passes = Vec::with_capacity(specs.len());
    let mut seen_ids = HashSet::new();

    for spec in specs {
        let mut pass = match spec {
            CustomPassSpec::BuiltIn { pass } => build_builtin_pass(active_mods, *pass),
            CustomPassSpec::CustomModSelection {
                id,
                label,
                enabled_mod_ids,
            } => {
                let wanted: HashSet<&str> = enabled_mod_ids.iter().map(String::as_str).collect();
                let seeds: HashSet<String> = active_mods
                    .iter()
                    .filter(|m| m.pinned_for_benchmark || wanted.contains(m.id.as_str()))
                    .map(|m| m.id.clone())
                    .collect();
                let (enabled_mods, disabled_mods) =
                    partition_mods_with_closure(active_mods, &seeds);
                BenchmarkPass {
                    index: 0,
                    id: id.clone(),
                    label: label.clone(),
                    kind: BenchmarkPassKind::CustomModSet {
                        name: label.clone(),
                    },
                    graphics_backend: GraphicsBackend::OpenGl,
                    excluded_categories: Vec::new(),
                    enabled_mods,
                    disabled_mods,
                    safe_mode_only: false,
                }
            }
        };

        if !seen_ids.insert(pass.id.clone()) {
            continue;
        }
        pass.index = passes.len() + 1;
        pass.label = renumber_pass_label(pass.index, &pass.label);
        passes.push(pass);
    }

    passes
}

fn renumber_pass_label(index: usize, raw_label: &str) -> String {
    if let Some(rest) = raw_label.strip_prefix("Pass ")
        && let Some((_, tail)) = rest.split_once(": ")
    {
        return format!("Pass {index}: {tail}");
    }
    format!("Pass {index}: {raw_label}")
}

fn strip_vulkanmod_from_opengl_pass(pass: &mut BenchmarkPass, active_mods: &[&ModEntry]) {
    let non_vk: Vec<&ModEntry> = active_mods
        .iter()
        .copied()
        .filter(|m| !is_vulkanmod_entry(m))
        .collect();
    if non_vk.len() == active_mods.len() {
        return;
    }
    let seeds: HashSet<String> = pass
        .enabled_mods
        .iter()
        .filter(|id| non_vk.iter().any(|m| &m.id == *id))
        .cloned()
        .collect();
    let kept: HashSet<String> = resolve_required_dependency_closure(&non_vk, &seeds);
    let mut enabled_mods = Vec::new();
    let mut disabled_mods = Vec::new();
    for m in active_mods {
        if kept.contains(&m.id) {
            enabled_mods.push(m.id.clone());
        } else {
            disabled_mods.push(m.id.clone());
        }
    }
    pass.enabled_mods = enabled_mods;
    pass.disabled_mods = disabled_mods;
}

fn make_vulkan_mirror(
    base: &BenchmarkPass,
    active_mods: &[&ModEntry],
    mechanism: VulkanToggleMechanism,
) -> BenchmarkPass {
    let (enabled_mods, disabled_mods) = if mechanism == VulkanToggleMechanism::VulkanModToggle {
        let vk_compatible: Vec<&ModEntry> = active_mods
            .iter()
            .copied()
            .filter(|m| !conflicts_with_vulkanmod(m))
            .collect();
        let mut seeds: HashSet<String> = base
            .enabled_mods
            .iter()
            .filter(|id| vk_compatible.iter().any(|m| &m.id == *id))
            .cloned()
            .collect();
        for m in active_mods {
            if is_vulkanmod_entry(m) {
                seeds.insert(m.id.clone());
            }
        }
        let kept = resolve_required_dependency_closure(&vk_compatible, &seeds);
        let mut enabled = Vec::new();
        let mut disabled = Vec::new();
        for m in active_mods {
            if kept.contains(&m.id) {
                enabled.push(m.id.clone());
            } else {
                disabled.push(m.id.clone());
            }
        }
        (enabled, disabled)
    } else {
        (base.enabled_mods.clone(), base.disabled_mods.clone())
    };

    BenchmarkPass {
        index: 0,
        id: format!("{}_vulkan", base.id),
        label: format!("{} [Vulkan API]", base.label),
        kind: BenchmarkPassKind::ApiComparison {
            base_pass_id: base.id.clone(),
        },
        graphics_backend: GraphicsBackend::Vulkan,
        excluded_categories: base.excluded_categories.clone(),
        enabled_mods,
        disabled_mods,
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
        assert!(pass2.enabled_mods.contains(&"sodium".to_string()));
        assert!(pass2.enabled_mods.contains(&"polydium".to_string()));
        assert!(pass2.disabled_mods.contains(&"essential".to_string()));
        assert!(pass2.disabled_mods.contains(&"voicechat".to_string()));
        assert!(plan.skipped_pass_notes.is_empty());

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
                is_external: false,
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
                is_external: false,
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
                is_external: false,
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
                is_external: false,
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
                is_external: false,
                provided_mod_ids: vec!["jade".to_string()],
                required_dependencies: Vec::new(),
            },
        ];

        // When zero external mods are enabled, Pass 2 (External mods disabled) is auto-skipped cleanly.
        let plan = build_benchmark_plan(&igpu, &mods, &BenchmarkRunConfig::default());
        assert_eq!(plan.passes.len(), 2);
        assert_eq!(plan.skipped_pass_notes.len(), 1);
        assert_eq!(plan.passes[0].kind, BenchmarkPassKind::StandardCurrent);

        let pass_safe = &plan.passes[1];
        assert_eq!(pass_safe.index, 2);
        assert_eq!(
            pass_safe.label,
            "Pass 2: Safe Mode (Core Performance + Dependencies)"
        );
        assert_eq!(pass_safe.kind, BenchmarkPassKind::StandardSafeMode);
        assert!(pass_safe.enabled_mods.contains(&"artifact:polydium".to_string()));
        assert!(pass_safe.enabled_mods.contains(&"artifact:oneconfig".to_string()));
        assert!(pass_safe.enabled_mods.contains(&"artifact:polycompose".to_string()));
        assert!(pass_safe.enabled_mods.contains(&"artifact:flk".to_string()));
        assert!(pass_safe.disabled_mods.contains(&"artifact:jade".to_string()));
    }

    #[test]
    fn custom_mode_builds_selected_builtin_passes_and_supports_future_custom_mod_selection() {
        let discrete = hardware(GpuTopology::DiscreteOnly);
        let mods = vec![
            ModEntry {
                id: "artifact:polydium".to_string(),
                name: "Polydium".to_string(),
                file_name: "polydium.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["polydium".to_string()],
                required_dependencies: vec!["fabric-language-kotlin".to_string()],
            },
            ModEntry {
                id: "artifact:flk".to_string(),
                name: "Fabric Language Kotlin".to_string(),
                file_name: "fabric-language-kotlin.jar".to_string(),
                enabled: true,
                category: ModCategory::Uncategorized,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["fabric-language-kotlin".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:spark".to_string(),
                name: "spark".to_string(),
                file_name: "spark.jar".to_string(),
                enabled: true,
                category: ModCategory::Utility,
                pinned_for_benchmark: true,
                is_external: false,
                provided_mod_ids: vec!["spark".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:jade".to_string(),
                name: "Jade".to_string(),
                file_name: "Jade.jar".to_string(),
                enabled: true,
                category: ModCategory::Hud,
                pinned_for_benchmark: false,
                is_external: true,
                provided_mod_ids: vec!["jade".to_string()],
                required_dependencies: Vec::new(),
            },
        ];

        let plan = build_benchmark_plan(
            &discrete,
            &mods,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Custom,
                api_toggle: GraphicsApiTestToggle::ForceOpenGlOnly,
                custom_passes: vec![
                    CustomPassSpec::BuiltIn {
                        pass: BuiltInPassId::ExternalModsDisabled,
                    },
                    CustomPassSpec::BuiltIn {
                        pass: BuiltInPassId::NoHud,
                    },
                    CustomPassSpec::CustomModSelection {
                        id: "custom_my_pack".to_string(),
                        label: "Only Polydium".to_string(),
                        enabled_mod_ids: vec!["artifact:polydium".to_string()],
                    },
                ],
                ..BenchmarkRunConfig::default()
            },
        );

        assert_eq!(plan.passes.len(), 3);
        assert_eq!(plan.passes[0].index, 1);
        assert_eq!(plan.passes[0].label, "Pass 1: External mods disabled");
        assert_eq!(plan.passes[1].index, 2);
        assert_eq!(plan.passes[1].label, "Pass 2: No HUD");
        assert_eq!(plan.passes[2].index, 3);
        assert_eq!(plan.passes[2].label, "Pass 3: Only Polydium");
        assert_eq!(
            plan.passes[2].kind,
            BenchmarkPassKind::CustomModSet {
                name: "Only Polydium".to_string()
            }
        );
        // CustomModSelection preserves pinned Spark and recursive Polydium deps (`flk`)
        assert!(plan.passes[2].enabled_mods.contains(&"artifact:polydium".to_string()));
        assert!(plan.passes[2].enabled_mods.contains(&"artifact:flk".to_string()));
        assert!(plan.passes[2].enabled_mods.contains(&"artifact:spark".to_string()));
        assert!(plan.passes[2].disabled_mods.contains(&"artifact:jade".to_string()));
    }

    #[test]
    fn isolated_passes_disable_only_their_target() {
        let entry = |id: &str, category, deps: &[&str]| ModEntry {
            id: format!("artifact:{id}"),
            name: id.to_string(),
            file_name: format!("{id}.jar"),
            enabled: true,
            category,
            pinned_for_benchmark: false,
            is_external: false,
            provided_mod_ids: vec![id.to_string()],
            required_dependencies: deps.iter().map(|d| (*d).to_string()).collect(),
        };
        let hud_category = classify_mod("EvergreenHUD", None);
        assert_eq!(hud_category, ModCategory::Hud);
        let mods = vec![
            entry("oneconfig", ModCategory::Uncategorized, &[]),
            entry("evergreenhud", hud_category, &["oneconfig"]),
            entry("polyplus", ModCategory::ExternalOnline, &["oneconfig"]),
        ];
        let plan = build_benchmark_plan(
            &hardware(GpuTopology::DiscreteOnly),
            &mods,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Custom,
                api_toggle: GraphicsApiTestToggle::ForceOpenGlOnly,
                custom_passes: [
                    BuiltInPassId::WithoutHud,
                    BuiltInPassId::WithoutPolyPlus,
                    BuiltInPassId::WithoutSmartSearch,
                ]
                .map(|pass| CustomPassSpec::BuiltIn { pass })
                .to_vec(),
                ..BenchmarkRunConfig::default()
            },
        );

        let disabled: Vec<_> = plan.passes.iter().map(|p| p.disabled_mods.clone()).collect();
        assert_eq!(disabled, [["artifact:evergreenhud"], ["artifact:polyplus"]]);
        assert_eq!(plan.skipped_pass_notes.len(), 1);

        let hud_needed_by_another_mod = vec![
            entry("rei", ModCategory::Hud, &[]),
            entry("appleskin", ModCategory::Hud, &[]),
            entry("rei-addon", ModCategory::Qol, &["rei"]),
        ];
        let hud_config = BenchmarkRunConfig {
            mode: BenchmarkMode::Custom,
            custom_passes: vec![CustomPassSpec::BuiltIn { pass: BuiltInPassId::WithoutHud }],
            ..BenchmarkRunConfig::default()
        };
        let plan = build_benchmark_plan(
            &hardware(GpuTopology::DiscreteOnly),
            &hud_needed_by_another_mod,
            &hud_config,
        );
        assert_eq!(plan.passes[0].disabled_mods, ["artifact:appleskin"]);
        assert!(plan.passes[0].excluded_categories.is_empty());
        assert!(plan.passes[0].label.ends_with("(only appleskin removed)"));

        let mut bundled = entry("polyplus", ModCategory::ExternalOnline, &[]);
        bundled.provided_mod_ids.push("polydium".to_string());
        let config = BenchmarkRunConfig {
            mode: BenchmarkMode::Custom,
            custom_passes: vec![CustomPassSpec::BuiltIn { pass: BuiltInPassId::WithoutPolyPlus }],
            ..BenchmarkRunConfig::default()
        };
        let hardware = hardware(GpuTopology::DiscreteOnly);
        let separate = entry("polydium", ModCategory::CorePerformance, &[]);
        assert!(build_benchmark_plan(&hardware, &[bundled.clone()], &config).passes.is_empty());
        assert!(!build_benchmark_plan(&hardware, &[bundled, separate], &config).passes.is_empty());
    }

    #[test]
    fn keep_default_preserves_default_backend_and_vulkanmod_toggle_partitions_renderers() {
        let discrete = hardware(GpuTopology::DiscreteOnly);
        let mods = vec![
            ModEntry {
                id: "artifact:aaaa1111".to_string(),
                name: "VulkanMod".to_string(),
                file_name: "VulkanMod-1.21.1-0.5.0.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                is_external: true,
                provided_mod_ids: vec!["vulkanmod".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:bbbb2222".to_string(),
                name: "Sodium".to_string(),
                file_name: "sodium-fabric-0.6.5.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["sodium".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:cccc3333".to_string(),
                name: "Iris Shaders".to_string(),
                file_name: "iris-fabric-1.8.0.jar".to_string(),
                enabled: true,
                category: ModCategory::Qol,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["iris".to_string()],
                required_dependencies: vec!["sodium".to_string()],
            },
            ModEntry {
                id: "artifact:dddd4444".to_string(),
                name: "Lithium".to_string(),
                file_name: "lithium-fabric-0.14.3.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["lithium".to_string()],
                required_dependencies: Vec::new(),
            },
        ];

        // 1. KeepDefault (Graphics API Testing = Off) keeps GraphicsBackend::Default and no Vulkan pass
        let keep_default_plan = build_benchmark_plan(
            &discrete,
            &mods,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Standard,
                api_toggle: GraphicsApiTestToggle::KeepDefault,
                mc_version: Some("26.3".to_string()),
                ..BenchmarkRunConfig::default()
            },
        );
        assert!(!keep_default_plan.api_plan.vulkan_enabled);
        assert!(
            keep_default_plan
                .passes
                .iter()
                .all(|p| p.graphics_backend == GraphicsBackend::Default)
        );

        // 2. VulkanModToggle on MC < 26.2 detects artifact:<sha1> VulkanMod, disables VulkanMod on
        //    OpenGL passes, and disables Sodium/Iris while enabling VulkanMod on the Vulkan mirror pass.
        let vk_plan = build_benchmark_plan(
            &discrete,
            &mods,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Custom,
                api_toggle: GraphicsApiTestToggle::ForceEnableVulkanComparison,
                api_scope: ApiComparisonScope::BaselineOnly,
                mc_version: Some("1.21.11".to_string()),
                custom_passes: vec![CustomPassSpec::BuiltIn {
                    pass: BuiltInPassId::CurrentProfile,
                }],
                ..BenchmarkRunConfig::default()
            },
        );
        assert!(vk_plan.api_plan.vulkan_enabled);
        assert_eq!(
            vk_plan.api_plan.mechanism,
            VulkanToggleMechanism::VulkanModToggle
        );
        assert_eq!(vk_plan.passes.len(), 2);

        let ogl_pass = &vk_plan.passes[0];
        assert_eq!(ogl_pass.graphics_backend, GraphicsBackend::OpenGl);
        assert!(!ogl_pass.enabled_mods.contains(&"artifact:aaaa1111".to_string()));
        assert!(ogl_pass.disabled_mods.contains(&"artifact:aaaa1111".to_string()));
        assert!(ogl_pass.enabled_mods.contains(&"artifact:bbbb2222".to_string()));
        assert!(ogl_pass.enabled_mods.contains(&"artifact:cccc3333".to_string()));

        let vk_pass = &vk_plan.passes[1];
        assert_eq!(vk_pass.graphics_backend, GraphicsBackend::Vulkan);
        assert!(vk_pass.enabled_mods.contains(&"artifact:aaaa1111".to_string()));
        assert!(vk_pass.enabled_mods.contains(&"artifact:dddd4444".to_string()));
        assert!(vk_pass.disabled_mods.contains(&"artifact:bbbb2222".to_string()));
        assert!(vk_pass.disabled_mods.contains(&"artifact:cccc3333".to_string()));
    }

    #[test]
    fn auto_skips_redundant_standard_and_advanced_passes_with_identical_mod_sets() {
        let igpu = hardware(GpuTopology::IntegratedOnly);
        let core_only = vec![
            ModEntry {
                id: "artifact:sodium".to_string(),
                name: "Sodium".to_string(),
                file_name: "sodium.jar".to_string(),
                enabled: true,
                category: ModCategory::CorePerformance,
                pinned_for_benchmark: false,
                is_external: false,
                provided_mod_ids: vec!["sodium".to_string()],
                required_dependencies: Vec::new(),
            },
            ModEntry {
                id: "artifact:spark".to_string(),
                name: "spark".to_string(),
                file_name: "spark.jar".to_string(),
                enabled: true,
                category: ModCategory::Utility,
                pinned_for_benchmark: true,
                is_external: false,
                provided_mod_ids: vec!["spark".to_string()],
                required_dependencies: Vec::new(),
            },
        ];

        let std_plan = build_benchmark_plan(
            &igpu,
            &core_only,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Standard,
                api_toggle: GraphicsApiTestToggle::KeepDefault,
                mc_version: Some("26.3".to_string()),
                ..BenchmarkRunConfig::default()
            },
        );
        assert_eq!(std_plan.passes.len(), 1);
        assert_eq!(std_plan.skipped_pass_notes.len(), 2);

        let adv_plan = build_benchmark_plan(
            &igpu,
            &core_only,
            &BenchmarkRunConfig {
                mode: BenchmarkMode::AdvancedDiagnostics,
                api_toggle: GraphicsApiTestToggle::KeepDefault,
                mc_version: Some("26.3".to_string()),
                ..BenchmarkRunConfig::default()
            },
        );
        assert_eq!(adv_plan.passes.len(), 1);
        assert_eq!(adv_plan.skipped_pass_notes.len(), 4);
    }
}
