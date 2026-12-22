use std::fmt::Write as _;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::benchmark::{
    BenchmarkPassKind, BenchmarkPassResult, BenchmarkPlan, BenchmarkSessionReport,
};
use crate::config_scraper::ConfigScanReport;
use crate::env_audit::{EnvironmentAudit, EventLogCategory, WarningSeverity};

pub const DIAGNOSTIC_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BottleneckInsight {
    pub severity: WarningSeverity,
    pub code: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayloadFormat {
    #[default]
    Markdown,
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticPayload {
    pub schema_version: u32,
    pub generated_at_utc: String,
    pub launcher_version: String,
    pub environment: EnvironmentAudit,
    pub configs: ConfigScanReport,
    pub benchmark_plan: Option<BenchmarkPlan>,
    pub benchmark_results: Vec<BenchmarkPassResult>,
    pub spark_profile_urls: Vec<String>,
    #[serde(default)]
    pub isolated_log_urls: Vec<String>,
}

impl DiagnosticPayload {
    #[must_use]
    pub fn new(environment: EnvironmentAudit, configs: ConfigScanReport) -> Self {
        Self {
            schema_version: DIAGNOSTIC_SCHEMA_VERSION,
            generated_at_utc: Utc::now().to_rfc3339(),
            launcher_version: env!("CARGO_PKG_VERSION").to_string(),
            environment,
            configs,
            benchmark_plan: None,
            benchmark_results: Vec::new(),
            spark_profile_urls: Vec::new(),
            isolated_log_urls: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_benchmark_plan(mut self, plan: BenchmarkPlan) -> Self {
        self.benchmark_plan = Some(plan);
        self
    }

    #[must_use]
    pub fn with_benchmark_session(mut self, session: BenchmarkSessionReport) -> Self {
        self.benchmark_plan = Some(session.plan);
        for result in &session.results {
            if let Some(url) = &result.telemetry.spark_report_url {
                self.push_spark_url(url);
            }
            if let Some(log_url) = &result.isolated_log_url {
                self.push_isolated_log_url(log_url);
            }
        }
        self.benchmark_results = session.results;
        self
    }

    #[must_use]
    pub fn with_spark_url(mut self, url: impl Into<String>) -> Self {
        let url = url.into();
        self.push_spark_url(&url);
        self
    }

    fn push_spark_url(&mut self, url: &str) {
        let trimmed = url.trim();
        if !trimmed.is_empty() && !self.spark_profile_urls.iter().any(|u| u == trimmed) {
            self.spark_profile_urls.push(trimmed.to_string());
        }
    }

    fn push_isolated_log_url(&mut self, url: &str) {
        let trimmed = url.trim();
        if !trimmed.is_empty() && !self.isolated_log_urls.iter().any(|u| u == trimmed) {
            self.isolated_log_urls.push(trimmed.to_string());
        }
    }

    pub fn render(&self, format: PayloadFormat) -> Result<String, serde_json::Error> {
        match format {
            PayloadFormat::Markdown => Ok(self.render_markdown()),
            PayloadFormat::Json => self.render_json(),
        }
    }

    #[must_use]
    pub fn analyze_bottlenecks(&self) -> Vec<BottleneckInsight> {
        let mut insights = Vec::new();

        // 1. Failed / crashed passes
        for res in &self.benchmark_results {
            if !res.succeeded {
                let reason = res
                    .notes
                    .first()
                    .map_or("Pass did not complete telemetry capture.", String::as_str);
                let label = self.pass_label(&res.pass_id);
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Warning,
                    code: "PASS_EXECUTION_FAILED".to_string(),
                    summary: format!(
                        "{label} (`{}`) did not complete cleanly: {reason}",
                        res.pass_id
                    ),
                });
            }
        }

        // 2. Locate baseline Current Profile pass
        let baseline = self
            .benchmark_results
            .iter()
            .find(|r| r.pass_id == "standard_pass_1_current" || r.pass_id == "adv_pass_1_current")
            .or_else(|| self.benchmark_results.first());

        let external_disabled = self
            .benchmark_results
            .iter()
            .find(|r| r.pass_id == "standard_pass_2_vanilla" || r.pass_id == "adv_pass_2_no_external_online");
        let safe_mode = self
            .benchmark_results
            .iter()
            .find(|r| r.pass_id == "standard_pass_3_safe_mode" || r.pass_id == "adv_pass_5_no_utility");

        // 3. Mod overhead delta (Current Profile vs External-disabled / Safe Mode)
        if let (Some(base), Some(safe)) = (baseline, safe_mode)
            && base.pass_id != safe.pass_id
            && base.succeeded
            && safe.succeeded
            && let (Some(base_fps), Some(safe_fps)) = (base.telemetry.avg_fps, safe.telemetry.avg_fps)
            && base_fps > 0.0
        {
            let diff = safe_fps - base_fps;
            let pct = (diff / base_fps) * 100.0;
            if pct >= 25.0 && diff >= 15.0 {
                let attribution = if let Some(ext) = external_disabled
                    && ext.succeeded
                    && let Some(ext_fps) = ext.telemetry.avg_fps
                {
                    let ext_gain = ext_fps - base_fps;
                    if ext_gain >= diff * 0.55 {
                        format!(
                            " Most of this gain (+{ext_gain:.1} FPS) came from disabling external/user-added mods."
                        )
                    } else {
                        let bundled_gain = safe_fps - ext_fps;
                        format!(
                            " Most of this gain (+{bundled_gain:.1} FPS) came from disabling HUD/QOL/Utility mods beyond external mods."
                        )
                    }
                } else {
                    String::new()
                };
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Warning,
                    code: "MOD_OVERHEAD_SIGNIFICANT".to_string(),
                    summary: format!(
                        "Safe Mode improved Avg FPS from {base_fps:.1} to {safe_fps:.1} (+{diff:.1} FPS, +{pct:.0}%).{attribution}"
                    ),
                });
            } else if pct.abs() < 10.0 {
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Info,
                    code: "MOD_OVERHEAD_MINIMAL".to_string(),
                    summary: format!(
                        "Non-core mods add minimal average framerate overhead ({base_fps:.1} FPS baseline vs {safe_fps:.1} FPS Safe Mode, {pct:+.0}%)."
                    ),
                });
            }
        }

        // 3.5. Cost of each isolated mod group
        for res in &self.benchmark_results {
            if is_isolated_pass(&res.pass_id)
                && res.succeeded
                && let Some(base) = self.benchmark_results.iter().find(|r| {
                    is_current_profile_pass(&r.pass_id)
                        && r.succeeded
                        && r.graphics_backend == res.graphics_backend
                })
                && let (Some(base_fps), Some(fps)) = (base.telemetry.avg_fps, res.telemetry.avg_fps)
                && base_fps > 0.0
            {
                let diff = fps - base_fps;
                let pct = (diff / base_fps) * 100.0;
                let label = self.pass_label(&res.pass_id);
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Info,
                    code: "ISOLATED_MOD_COST".to_string(),
                    summary: format!(
                        "{label}: {fps:.1} FPS vs {base_fps:.1} FPS on Current Profile ({diff:+.1} FPS, {pct:+.0}%). One run each, so small differences can be noise."
                    ),
                });
            }
        }

        // 4. Frame-pacing, GC pause, MSPT & heap saturation analysis
        let mut stutter_reported = false;
        let mut gc_reported = false;
        let mut mspt_reported = false;
        if let Some(base) = baseline
            && base.succeeded
        {
            let t = &base.telemetry;
            if let (Some(avg), Some(low1)) = (t.avg_fps, t.one_percent_low_fps) {
                let ratio = if avg > 0.0 { low1 / avg } else { 1.0 };
                let severe_ratio = avg >= 30.0 && ratio < 0.55;
                let heavy_hitches = t.stutter_count_50ms.unwrap_or(0) >= 10;
                if severe_ratio || heavy_hitches {
                    let mut details = vec![format!("Avg {avg:.1} FPS"), format!("1% Low {low1:.1}")];
                    if let Some(low01) = t.zero_point_one_percent_low_fps {
                        details.push(format!("0.1% Low {low01:.1}"));
                    }
                    if let Some(p99) = t.frame_time_p99_ms {
                        details.push(format!("p99 {p99:.1} ms"));
                    }
                    if let Some(s50) = t.stutter_count_50ms {
                        details.push(format!("{s50} hitches >50 ms"));
                    }
                    let mut causes = Vec::new();
                    if let Some(gc) = t.gc_pause_ms_max
                        && gc >= 40.0
                    {
                        causes.push(format!("max GC pause {gc:.0} ms"));
                        gc_reported = true;
                    }
                    if let Some(mspt) = t.mspt_avg
                        && mspt >= 25.0
                    {
                        causes.push(format!("high server MSPT ({mspt:.1} ms)"));
                        mspt_reported = true;
                    }
                    if self
                        .environment
                        .warnings
                        .iter()
                        .any(|w| w.code == "ACTIVE_SCREEN_RECORDER_DETECTED")
                    {
                        causes.push("active screen recorder/replay buffer".to_string());
                    }
                    if self
                        .environment
                        .warnings
                        .iter()
                        .any(|w| w.code == "RAM_EXCESSIVE" || w.code == "RAM_LIVE_PRESSURE")
                    {
                        causes.push("RAM over-allocation/pressure".to_string());
                    }
                    if let Some(min_free_mb) = t.host_min_available_ram_mb
                        && min_free_mb < 512
                    {
                        causes.push(format!("host free RAM dropped to {min_free_mb} MiB"));
                    }
                    if self
                        .environment
                        .event_log_alerts
                        .iter()
                        .any(|e| e.category == EventLogCategory::GpuDriverTdr)
                    {
                        causes.push("recent GPU driver TDR reset".to_string());
                    }
                    let cause_note = if causes.is_empty() {
                        String::new()
                    } else {
                        format!(" Correlated factors: {}.", causes.join(", "))
                    };
                    insights.push(BottleneckInsight {
                        severity: WarningSeverity::Warning,
                        code: "SEVERE_FRAME_PACING_STUTTER".to_string(),
                        summary: format!(
                            "Significant frame-pacing variance detected on `{}` ({}).{cause_note}",
                            base.pass_id,
                            details.join(", ")
                        ),
                    });
                    stutter_reported = true;
                }
            }

            if !gc_reported
                && let Some(gc) = t.gc_pause_ms_max
                && gc >= 50.0
            {
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Warning,
                    code: "HIGH_GC_PAUSE".to_string(),
                    summary: format!(
                        "Peak JVM garbage-collection pause reached {gc:.0} ms on `{}`; consider tuning heap size or testing Generational ZGC.",
                        base.pass_id
                    ),
                });
            }

            if !mspt_reported
                && let Some(mspt) = t.mspt_avg
                && mspt >= 30.0
            {
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Warning,
                    code: "HIGH_SERVER_MSPT".to_string(),
                    summary: format!(
                        "Integrated server tick time averaged {mspt:.1} ms on `{}` (20 TPS budget is 50 ms).",
                        base.pass_id
                    ),
                });
            }

            if let (Some(peak_mb), Some(configured_mb)) =
                (t.peak_heap_mb, self.environment.ram_advice.configured_mb)
                && configured_mb > 0
                && f64::from(peak_mb) / f64::from(configured_mb) >= 0.88
            {
                let pct = (f64::from(peak_mb) / f64::from(configured_mb)) * 100.0;
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Warning,
                    code: "HEAP_NEAR_SATURATION".to_string(),
                    summary: format!(
                        "Peak heap usage ({peak_mb} MiB) reached {pct:.0}% of configured {configured_mb} MiB limit, increasing GC thrash risk."
                    ),
                });
            }
            let _ = stutter_reported;
        }

        // 5. Graphics API A/B verdict
        for res in &self.benchmark_results {
            if !res.succeeded {
                continue;
            }
            let base_pass_id = self
                .benchmark_plan
                .as_ref()
                .and_then(|plan| plan.passes.iter().find(|p| p.id == res.pass_id))
                .and_then(|pass| match &pass.kind {
                    BenchmarkPassKind::ApiComparison { base_pass_id } => Some(base_pass_id.as_str()),
                    _ => None,
                })
                .or_else(|| res.pass_id.strip_suffix("_vulkan"));

            if let Some(base_id) = base_pass_id
                && let Some(base_res) = self
                    .benchmark_results
                    .iter()
                    .find(|r| r.pass_id == base_id && r.succeeded)
                && let (Some(base_fps), Some(cmp_fps)) =
                    (base_res.telemetry.avg_fps, res.telemetry.avg_fps)
                && base_fps > 0.0
            {
                let diff = cmp_fps - base_fps;
                let pct = (diff / base_fps) * 100.0;
                let winner = if diff >= 0.0 {
                    res.graphics_backend
                } else {
                    base_res.graphics_backend
                };
                insights.push(BottleneckInsight {
                    severity: WarningSeverity::Info,
                    code: "GRAPHICS_API_COMPARISON".to_string(),
                    summary: format!(
                        "Graphics API A/B: {winner} led ({}: {base_fps:.1} FPS vs {}: {cmp_fps:.1} FPS, {pct:+.0}%).",
                        base_res.graphics_backend, res.graphics_backend
                    ),
                });
            }
        }

        // 6. Cross-client comparison verdict
        if let (Some(base), Some(cross)) = (
            baseline,
            self.benchmark_results
                .iter()
                .find(|r| r.pass_id == "cross_client_shadow" && r.succeeded),
        ) && base.pass_id != cross.pass_id
            && is_current_profile_pass(&base.pass_id)
            && base.succeeded
            && let (Some(base_fps), Some(cross_fps)) =
                (base.telemetry.avg_fps, cross.telemetry.avg_fps)
            && cross_fps > 0.0
        {
            let diff = base_fps - cross_fps;
            let pct = (diff / cross_fps) * 100.0;
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Info,
                code: "CROSS_CLIENT_COMPARISON".to_string(),
                summary: format!(
                    "Cross-client comparison: OneClient baseline {base_fps:.1} FPS vs external client {cross_fps:.1} FPS ({diff:+.1} FPS, {pct:+.0}%)."
                ),
            });
        }

        // 6.5. Host CPU / RAM saturation observed during benchmark passes (1 Hz sampler)
        if let Some((min_pass_id, min_free_mb)) = self
            .benchmark_results
            .iter()
            .filter(|r| r.succeeded)
            .filter_map(|r| {
                r.telemetry
                    .host_min_available_ram_mb
                    .map(|mb| (r.pass_id.as_str(), mb))
            })
            .min_by_key(|(_, mb)| *mb)
            && min_free_mb < 512
        {
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Critical,
                code: "HOST_RAM_EXHAUSTED_DURING_PASS".to_string(),
                summary: format!(
                    "Host available system RAM dropped to {min_free_mb} MiB during `{min_pass_id}`, risking OS page-file thrash and severe stutter. Lower Minecraft RAM or close background apps."
                ),
            });
        }
        if let Some((hot_pass_id, avg_cpu, peak_cpu)) = self
            .benchmark_results
            .iter()
            .filter(|r| r.succeeded)
            .filter_map(|r| {
                r.telemetry
                    .host_cpu_avg_pct
                    .filter(|avg| *avg >= 90.0)
                    .map(|avg| (r.pass_id.as_str(), avg, r.telemetry.host_cpu_peak_pct))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
        {
            let peak_note = peak_cpu.map_or_else(String::new, |p| format!(" (peak {p:.0}%)"));
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Warning,
                code: "HOST_CPU_SATURATED".to_string(),
                summary: format!(
                    "Host CPU averaged {avg_cpu:.0}%{peak_note} during `{hot_pass_id}` — check for background CPU contention or heavy chunk/entity load."
                ),
            });
        }

        // 7. Recent Windows Event Viewer system/GPU alerts (opt-in)
        let tdr_events = self
            .environment
            .event_log_alerts
            .iter()
            .filter(|e| e.category == EventLogCategory::GpuDriverTdr)
            .count();
        if tdr_events > 0 {
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Critical,
                code: "GPU_DRIVER_TDR_HISTORY".to_string(),
                summary: format!(
                    "Windows Event Viewer recorded {tdr_events} GPU driver TDR reset(s) (Event ID 4101) in the last 7 days — update/DDU GPU drivers before trusting benchmark results."
                ),
            });
        }
        let oom_events = self
            .environment
            .event_log_alerts
            .iter()
            .filter(|e| e.category == EventLogCategory::CommitLimitOom)
            .count();
        if oom_events > 0 {
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Critical,
                code: "WINDOWS_COMMIT_OOM_HISTORY".to_string(),
                summary: format!(
                    "Windows Event Viewer recorded {oom_events} commit-limit OOM event(s) (Event ID 2004) in the last 7 days — reduce Minecraft heap allocation."
                ),
            });
        }
        let whea_events = self
            .environment
            .event_log_alerts
            .iter()
            .filter(|e| e.category == EventLogCategory::WheaHardwareError)
            .count();
        if whea_events > 0 {
            insights.push(BottleneckInsight {
                severity: WarningSeverity::Warning,
                code: "WHEA_HARDWARE_ERROR_HISTORY".to_string(),
                summary: format!(
                    "Windows Event Viewer recorded {whea_events} WHEA hardware error(s) (Event ID 18/19) in the last 7 days — check CPU/RAM stability and temperatures."
                ),
            });
        }

        insights
    }

    fn pass_label<'a>(&'a self, pass_id: &'a str) -> &'a str {
        self.benchmark_plan
            .as_ref()
            .and_then(|plan| plan.passes.iter().find(|p| p.id == pass_id))
            .map_or(pass_id, |p| p.label.as_str())
    }

    #[must_use]
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "# OneLauncher Performance Diagnostic Report\n");
        let _ = writeln!(out, "- **Schema Version:** v{}", self.schema_version);
        let _ = writeln!(out, "- **Launcher Version:** {}", self.launcher_version);
        let _ = writeln!(out, "- **Generated (UTC):** {}", self.generated_at_utc);

        let _ = writeln!(out, "\n## Quick Links\n");
        if !self.benchmark_results.is_empty() {
            let _ = writeln!(out, "| Pass | Spark Profile | Isolated `latest.log` |");
            let _ = writeln!(out, "| --- | --- | --- |");
            for res in &self.benchmark_results {
                let pass_label = self
                    .benchmark_plan
                    .as_ref()
                    .and_then(|plan| plan.passes.iter().find(|p| p.id == res.pass_id))
                    .map_or(res.pass_id.as_str(), |p| p.label.as_str());
                let spark = res
                    .telemetry
                    .spark_report_url
                    .as_deref()
                    .unwrap_or("Not captured");
                let isolated_log = res.isolated_log_url.as_deref().unwrap_or("Not uploaded");
                let _ = writeln!(out, "| {pass_label} | {spark} | {isolated_log} |");
            }
        } else if !self.spark_profile_urls.is_empty() || !self.isolated_log_urls.is_empty() {
            for url in &self.spark_profile_urls {
                let _ = writeln!(out, "- **Spark Profile:** {url}");
            }
            for url in &self.isolated_log_urls {
                let _ = writeln!(out, "- **Isolated `latest.log`:** {url}");
            }
        } else {
            let _ = writeln!(
                out,
                "No Spark profiles or isolated `latest.log` URLs were generated in this session."
            );
        }

        let insights = self.analyze_bottlenecks();
        if !insights.is_empty() {
            let _ = writeln!(
                out,
                "\n## Executive Summary & Automated Bottleneck Analysis\n"
            );
            for insight in &insights {
                let _ = writeln!(
                    out,
                    "- **[{}]** `{}`: {}",
                    insight.severity, insight.code, insight.summary
                );
            }
        }

        let hw = &self.environment.hardware;
        let _ = writeln!(out, "\n## 1. Environment & Hardware Audit\n");
        if let Some(os) = &hw.os_version {
            let _ = writeln!(out, "- **OS:** {os}");
        }
        let cores = match hw.cpu.physical_cores {
            Some(phys) => format!("{phys} physical / {} logical", hw.cpu.logical_cores),
            None => format!("{} logical", hw.cpu.logical_cores),
        };
        let _ = writeln!(
            out,
            "- **CPU:** {} ({cores}, {} MHz, {})",
            hw.cpu.model, hw.cpu.base_frequency_mhz, hw.cpu.architecture
        );
        let mut ram_line = format!(
            "- **RAM:** {} MiB usable ({} MiB available, {} MiB used)",
            hw.memory.total_usable_mb, hw.memory.available_mb, hw.memory.used_mb
        );
        if let Some(installed) = hw.memory.installed_physical_mb {
            let _ = write!(ram_line, " | {installed} MiB installed");
        }
        if let Some(reserved) = hw.memory.hardware_reserved_mb {
            let _ = write!(ram_line, " ({reserved} MiB hardware-reserved)");
        }
        let _ = writeln!(out, "{ram_line}");
        let _ = writeln!(out, "- **GPU Topology:** {}", hw.gpu_topology);
        if hw.gpus.is_empty() {
            let _ = writeln!(out, "- **GPUs:** None detected via OS adapter probe");
        } else {
            for gpu in &hw.gpus {
                let vram = gpu
                    .vram_mb
                    .map_or_else(|| "Unknown VRAM".to_string(), |mb| format!("{mb} MiB VRAM"));
                let shared = if gpu.shared_memory {
                    ", shared system memory"
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "  - **{}** ({} / {}, {vram}{shared})",
                    gpu.name, gpu.vendor, gpu.kind
                );
            }
        }

        let ram = &self.environment.ram_advice;
        let _ = writeln!(out, "\n## 2. Minecraft RAM Allocation Audit\n");
        let configured = ram
            .configured_mb
            .map_or_else(|| "Not provided".to_string(), |mb| format!("{mb} MiB"));
        let _ = writeln!(
            out,
            "- **Status:** {} | **Configured:** {} | **Recommended:** {} MiB | **Safe Cap:** {} MiB",
            ram.status, configured, ram.recommended_mb, ram.max_safe_mb
        );
        let _ = writeln!(
            out,
            "- **Budget Breakdown ({} MiB usable):** OS headroom {} MiB, JVM/LWJGL native {} MiB, iGPU shared reserve {} MiB",
            ram.budget.total_usable_mb,
            ram.budget.os_headroom_mb,
            ram.budget.jvm_native_overhead_mb,
            ram.budget.igpu_shared_reserve_mb
        );
        let _ = writeln!(out, "- **Summary:** {}", ram.summary);
        let _ = writeln!(out, "- **Advice:** {}", ram.recommendation);
        if let Some(live) = &ram.live_headroom_warning {
            let _ = writeln!(out, "- **Live Headroom Warning:** {live}");
        }

        let _ = writeln!(
            out,
            "\n## 3. Background Resource Consumers & Startup Apps\n"
        );
        if !self.environment.processes_and_startup_audited {
            let _ = writeln!(
                out,
                "_Skipped (opt-in privacy toggle \"Audit background processes & startup apps\" was disabled)._"
            );
        } else {
            if self.environment.background_processes.is_empty() {
                let _ = writeln!(
                    out,
                    "No background applications exceeded CPU/RAM thresholds."
                );
            } else {
                let _ = writeln!(
                    out,
                    "| Application | Instances | CPU % | RAM (MiB) | % Usable | Flags |"
                );
                let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: | --- |");
                for proc_alert in &self.environment.background_processes {
                    let flags = match proc_alert.recorder_label.as_deref() {
                        Some(lbl) => format!("{:?} ({lbl})", proc_alert.reasons),
                        None => format!("{:?}", proc_alert.reasons),
                    };
                    let _ = writeln!(
                        out,
                        "| {} | {} | {:.1}% | {} | {:.1}% | {} |",
                        proc_alert.name,
                        proc_alert.instance_count,
                        proc_alert.cpu_percent,
                        proc_alert.memory_mb,
                        proc_alert.memory_percent,
                        flags
                    );
                }
            }

            let _ = writeln!(
                out,
                "\n### Windows Startup Applications (`HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run`)\n"
            );
            if self.environment.startup_apps.is_empty() {
                let _ = writeln!(out, "No `HKCU\\...\\Run` startup entries reported.");
            } else {
                let _ = writeln!(out, "| Startup Entry | Heavy | Command | Impact Note |");
                let _ = writeln!(out, "| --- | :---: | --- | --- |");
                for app in &self.environment.startup_apps {
                    let heavy = if app.is_known_heavy { "Yes" } else { "No" };
                    let note = app.impact_note.as_deref().unwrap_or("-");
                    let _ = writeln!(
                        out,
                        "| {} | {} | `{}` | {} |",
                        app.name,
                        heavy,
                        app.command.replace('`', "'"),
                        note
                    );
                }
            }

            let _ = writeln!(
                out,
                "\n### Windows Event Viewer Alerts (Last 7 Days)\n"
            );
            if self.environment.event_log_alerts.is_empty() {
                let _ = writeln!(
                    out,
                    "No Display TDR (4101), Windows commit-limit OOM (2004), WHEA (18/19), or GPU/JVM crash events recorded in the last 7 days."
                );
            } else {
                let _ = writeln!(
                    out,
                    "| Time (UTC) | Category | Channel / ID | Source | Summary |"
                );
                let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
                for ev in &self.environment.event_log_alerts {
                    let ts = ev.timestamp_utc.as_deref().unwrap_or("-");
                    let clean_summary = ev.summary.replace('|', "/");
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} #{} | {} | {} |",
                        ts, ev.category, ev.log_name, ev.event_id, ev.source, clean_summary
                    );
                }
            }
        }

        let _ = writeln!(out, "\n## 4. Diagnostic Warnings\n");
        if self.environment.warnings.is_empty() {
            let _ = writeln!(out, "No environment warnings recorded.");
        } else {
            for w in &self.environment.warnings {
                let _ = writeln!(out, "- **[{}]** `{}`: {}", w.severity, w.code, w.message);
            }
        }

        let _ = writeln!(out, "\n## 5. Scraped Instance Configurations\n");
        if self.configs.instances.is_empty() {
            let _ = writeln!(out, "No launcher instance configurations were scraped.");
        } else {
            if !self.configs.scanned_roots.is_empty() {
                let roots = self
                    .configs
                    .scanned_roots
                    .iter()
                    .map(|p| format!("`{}`", p.display()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "- **Scanned Roots:** {roots}\n");
            }

            for inst in &self.configs.instances {
                let mut tags = Vec::new();
                if let Some(ver) = &inst.mc_version {
                    tags.push(format!("MC {ver}"));
                }
                if let Some(loader) = &inst.loader {
                    match &inst.loader_version {
                        Some(lv) => tags.push(format!("{loader} {lv}")),
                        None => tags.push(loader.clone()),
                    }
                }
                if let Some(ram_mb) = inst.allocated_ram_mb {
                    tags.push(format!("{ram_mb} MiB override"));
                }
                if let Some(mods) = inst.enabled_mod_count {
                    tags.push(format!("{mods} mods"));
                }
                let meta = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", tags.join(", "))
                };

                let _ = writeln!(out, "### [{}] {}{}", inst.source, inst.instance_name, meta);
                let _ = writeln!(out, "- **Directory:** `{}`", inst.instance_dir.display());
                if inst.java_path.is_some()
                    || inst.jvm_args.is_some()
                    || inst.window_resolution.is_some()
                {
                    let res_str = inst
                        .window_resolution
                        .map_or_else(|| "Default".to_string(), |(w, h)| format!("{w}x{h}"));
                    let _ = writeln!(
                        out,
                        "- **Profile:** `java={:?}`, `jvmArgs={:?}`, `windowResolution={res_str}`",
                        inst.java_path, inst.jvm_args
                    );
                }
                let _ = writeln!(
                    out,
                    "- **Video:** `renderDistance={:?}`, `simulationDistance={:?}`, `maxFps={:?}`, `vsync={:?}`, `preferredBackend={:?}`",
                    inst.video.render_distance,
                    inst.video.simulation_distance,
                    inst.video.max_fps,
                    inst.video.vsync,
                    inst.video.preferred_graphics_backend
                );
                let _ = writeln!(
                    out,
                    "- **Perf / Culling:** `sodiumEntityCulling={:?}`, `blockFaceCulling={:?}`, `tickCulling={:?}`, `shaders={:?}`, `lunarEntityCulling={:?}`",
                    inst.mod_options.sodium_entity_culling,
                    inst.mod_options.sodium_block_face_culling,
                    inst.mod_options.entityculling_tick_culling,
                    inst.mod_options.shaders_enabled,
                    inst.mod_options.lunar_entity_culling
                );
                for finding in &inst.findings {
                    let _ = writeln!(
                        out,
                        "  - **[{}]** `{}`: {}",
                        finding.severity, finding.code, finding.message
                    );
                }
                let _ = writeln!(out);
            }
        }

        let _ = writeln!(out, "## 6. Benchmark Architecture & Telemetry\n");
        if let Some(plan) = &self.benchmark_plan {
            let _ = writeln!(out, "- **Mode:** {}", plan.mode);
            let _ = writeln!(
                out,
                "- **Timing:** {}s warmup + {}s capture | **Mods evaluated:** {}",
                plan.warmup_secs, plan.sample_duration_secs, plan.total_mods_considered
            );
            let _ = writeln!(
                out,
                "- **Graphics API Policy:** {:?} | **Backends:** {:?} | **Mechanism:** {:?}",
                plan.api_plan.toggle, plan.api_plan.backends_to_test, plan.api_plan.mechanism
            );
            let _ = writeln!(out, "- **API Rationale:** {}", plan.api_plan.reason);
            if let Some(advisory) = &plan.api_plan.advisory {
                let _ = writeln!(out, "- **API Advisory:** {advisory}");
            }

            if !plan.skipped_pass_notes.is_empty() {
                let _ = writeln!(out, "\n### Auto-Skipped Passes\n");
                for note in &plan.skipped_pass_notes {
                    let _ = writeln!(out, "- {note}");
                }
            }

            if !plan.passes.is_empty() {
                let _ = writeln!(
                    out,
                    "\n| # | Pass ID | Label | Backend | Excluded Categories | Enabled | Disabled |"
                );
                let _ = writeln!(out, "| ---: | --- | --- | --- | --- | ---: | ---: |");
                for pass in &plan.passes {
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
                        "| {} | `{}` | {} | {} | {} | {} | {} |",
                        pass.index,
                        pass.id,
                        pass.label,
                        pass.graphics_backend,
                        excluded,
                        pass.enabled_mods.len(),
                        pass.disabled_mods.len()
                    );
                }
            }
        } else {
            let _ = writeln!(out, "No benchmark plan attached.");
        }

        if self.benchmark_results.is_empty() {
            let _ = writeln!(
                out,
                "\n- **Recorded Pass Telemetry:** Pending in-game execution (no pass results recorded yet)."
            );
        } else {
            let _ = writeln!(
                out,
                "\n| Pass ID | Backend | Status | Avg FPS | 1% Low | 0.1% Low | p99 (ms) | Stutters (>33/>50ms) | Avg MSPT | Max GC (ms) | Peak Heap (MiB) | Peak RSS (MiB) | Host CPU (Avg/Peak) | Min Free RAM (MiB) | Spark | Isolated `latest.log` |"
            );
            let _ = writeln!(
                out,
                "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |"
            );
            for res in &self.benchmark_results {
                let status = if res.succeeded { "OK" } else { "FAILED" };
                let avg_fps = fmt_opt_f32(res.telemetry.avg_fps);
                let low_fps = fmt_opt_f32(res.telemetry.one_percent_low_fps);
                let low01_fps = fmt_opt_f32(res.telemetry.zero_point_one_percent_low_fps);
                let p99_ms = fmt_opt_f32(res.telemetry.frame_time_p99_ms);
                let stutters = match (res.telemetry.stutter_count_33ms, res.telemetry.stutter_count_50ms) {
                    (Some(s33), Some(s50)) => format!("{s33}/{s50}"),
                    (Some(s33), None) => format!("{s33}/-"),
                    (None, Some(s50)) => format!("-/{s50}"),
                    (None, None) => "-".to_string(),
                };
                let mspt = fmt_opt_f32(res.telemetry.mspt_avg);
                let gc = fmt_opt_f32(res.telemetry.gc_pause_ms_max);
                let heap = res
                    .telemetry
                    .peak_heap_mb
                    .map_or_else(|| "-".to_string(), |v| v.to_string());
                let rss = res
                    .telemetry
                    .peak_process_rss_mb
                    .map_or_else(|| "-".to_string(), |v| v.to_string());
                let host_cpu = match (res.telemetry.host_cpu_avg_pct, res.telemetry.host_cpu_peak_pct) {
                    (Some(avg), Some(peak)) => format!("{avg:.0}%/{peak:.0}%"),
                    (Some(avg), None) => format!("{avg:.0}%/-"),
                    (None, Some(peak)) => format!("-/{peak:.0}%"),
                    (None, None) => "-".to_string(),
                };
                let min_free_ram = res
                    .telemetry
                    .host_min_available_ram_mb
                    .map_or_else(|| "-".to_string(), |v| v.to_string());
                let spark = res
                    .telemetry
                    .spark_report_url
                    .as_deref()
                    .unwrap_or("-");
                let isolated_log = res.isolated_log_url.as_deref().unwrap_or("-");
                let _ = writeln!(
                    out,
                    "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    res.pass_id,
                    res.graphics_backend,
                    status,
                    avg_fps,
                    low_fps,
                    low01_fps,
                    p99_ms,
                    stutters,
                    mspt,
                    gc,
                    heap,
                    rss,
                    host_cpu,
                    min_free_ram,
                    spark,
                    isolated_log
                );
            }
        }

        let passes_with_notes: Vec<&BenchmarkPassResult> = self
            .benchmark_results
            .iter()
            .filter(|res| !res.notes.is_empty())
            .collect();
        if !passes_with_notes.is_empty() {
            let _ = writeln!(out, "\n### Pass Notes & Copied Runtime Config\n");
            for res in passes_with_notes {
                let _ = writeln!(out, "- **`{}`:**", res.pass_id);
                for note in &res.notes {
                    let _ = writeln!(out, "  - {note}");
                }
            }
        }

        let passes_with_f3: Vec<&BenchmarkPassResult> = self
            .benchmark_results
            .iter()
            .filter(|res| !res.f3_debug_lines.is_empty())
            .collect();
        if !passes_with_f3.is_empty() {
            let _ = writeln!(out, "\n### F3 Debug Screen Dump\n");
            for res in passes_with_f3 {
                let _ = writeln!(out, "#### `{}`\n", res.pass_id);
                let _ = writeln!(out, "```text");
                for line in &res.f3_debug_lines {
                    let _ = writeln!(out, "{line}");
                }
                let _ = writeln!(out, "```\n");
            }
        }

        if self.spark_profile_urls.is_empty() {
            let _ = writeln!(out, "- **Spark Telemetry Links:** None attached yet.");
        } else {
            let _ = writeln!(out, "\n### Spark Telemetry Links\n");
            for url in &self.spark_profile_urls {
                let _ = writeln!(out, "- {url}");
            }
        }

        redact_sensitive_paths(&out)
    }

    pub fn render_json(&self) -> Result<String, serde_json::Error> {
        let json = serde_json::to_string_pretty(self)?;
        Ok(redact_sensitive_paths(&json))
    }
}

fn fmt_opt_f32(value: Option<f32>) -> String {
    value.map_or_else(|| "-".to_string(), |v| format!("{v:.1}"))
}

/// Masks OS account usernames inside filesystem paths before uploading diagnostics publicly.
#[must_use]
pub fn redact_sensitive_paths(text: &str) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut last = 0;
    let mut i = 0;

    while i < len {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }

        // 1. Windows drive-letter user path: C:\Users\<name>, C:\\Users\\<name>, C:\/Users\/<name>, or C:/Users/<name>
        if i + 2 < len && bytes[i].is_ascii_alphabetic() && bytes[i + 1] == b':' {
            let rest = &text[i + 2..];
            let matched_sep_len = if starts_with_ignore_ascii_case(rest, "\\\\Users\\\\") {
                Some((9usize, "\\\\Users\\\\"))
            } else if starts_with_ignore_ascii_case(rest, "\\/Users\\/") {
                Some((9usize, "\\/Users\\/"))
            } else if starts_with_ignore_ascii_case(rest, "\\Users\\") {
                Some((7usize, "\\Users\\"))
            } else if starts_with_ignore_ascii_case(rest, "/Users/") {
                Some((7usize, "/Users/"))
            } else {
                None
            };

            if let Some((prefix_len, norm_sep)) = matched_sep_len {
                let user_start = i + 2 + prefix_len;
                let user_end = find_username_end(bytes, user_start);
                if user_end > user_start {
                    out.push_str(&text[last..i + 2]);
                    out.push_str(norm_sep);
                    out.push_str("<USER>");
                    last = user_end;
                    i = user_end;
                    continue;
                }
            }
        }

        // 2. macOS `/Users/<name>` (not preceded by a Windows drive colon)
        if (i == 0 || bytes[i - 1] != b':') && text[i..].starts_with("/Users/") {
            let user_start = i + "/Users/".len();
            let user_end = find_username_end(bytes, user_start);
            if user_end > user_start {
                out.push_str(&text[last..user_start]);
                out.push_str("<USER>");
                last = user_end;
                i = user_end;
                continue;
            }
        }

        // 3. Linux `/home/<name>`
        if (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) && text[i..].starts_with("/home/") {
            let user_start = i + "/home/".len();
            let user_end = find_username_end(bytes, user_start);
            if user_end > user_start {
                out.push_str(&text[last..user_start]);
                out.push_str("<USER>");
                last = user_end;
                i = user_end;
                continue;
            }
        }

        i += 1;
    }

    out.push_str(&text[last..]);
    out
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn find_username_end(bytes: &[u8], start: usize) -> usize {
    // Look ahead up to 64 bytes for a path separator so space-containing OS usernames
    // (e.g. `C:\Users\John Doe\AppData`, `/Users/Jane Smith/Library`) are redacted completely
    // without eating trailing prose or flags (`dir=C:\Users\alice status=ok`).
    let lookahead_limit = start.saturating_add(64).min(bytes.len());
    let mut pos = start;
    while pos < lookahead_limit {
        let b = bytes[pos];
        if b == b'\\' || b == b'/' {
            return if pos > start { pos } else { start };
        }
        if matches!(
            b,
            b'"' | b'\'' | b'\t' | b'\r' | b'\n' | b'|' | b',' | b')' | b']' | b':' | b';'
        ) {
            break;
        }
        if b == b' '
            && let Some(&next) = bytes.get(pos + 1)
            && matches!(next, b'-' | b'/' | b' ')
        {
            break;
        }
        pos += 1;
    }

    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        if matches!(
            b,
            b'\\' | b'/' | b'"' | b'\'' | b' ' | b'\t' | b'\r' | b'\n' | b'|' | b',' | b')' | b']'
        ) {
            break;
        }
        end += 1;
    }
    end
}

fn is_current_profile_pass(pass_id: &str) -> bool {
    pass_id.starts_with("standard_pass_1_current") || pass_id.starts_with("adv_pass_1_current")
}

fn is_isolated_pass(pass_id: &str) -> bool {
    pass_id.starts_with("isolated_")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use oneclient_common::domain::GraphicsBackend;

    use super::*;
    use crate::benchmark::{
        BenchmarkMode, BenchmarkRunConfig, BenchmarkSequencer, SparkTelemetrySummary,
        build_benchmark_plan, sample_diagnostic_mod_set,
    };
    use crate::config_scraper::{
        LauncherSource, PerformanceModOptions, ScrapedInstanceConfig, VideoOptions,
        evaluate_config_findings,
    };
    use crate::env_audit::{
        CpuInfo, GpuInfo, GpuKind, GpuTopology, GpuVendor, HardwareProfile, MemoryInfo,
        evaluate_ram_allocation,
    };

    fn sample_payload() -> DiagnosticPayload {
        let hardware = HardwareProfile {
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
                available_bytes: 9_000 * 1024 * 1024,
                available_mb: 9_000,
                used_bytes: 4_705 * 1024 * 1024,
                used_mb: 4_705,
                installed_physical_bytes: Some(16_384 * 1024 * 1024),
                installed_physical_mb: Some(16_384),
                hardware_reserved_mb: Some(2_679),
            },
            gpus: vec![GpuInfo {
                name: "AMD Radeon 760M Graphics".to_string(),
                vendor: GpuVendor::Amd,
                kind: GpuKind::Integrated,
                vram_bytes: Some(2_147_483_648),
                vram_mb: Some(2048),
                shared_memory: true,
                pnp_device_id: None,
            }],
            gpu_topology: GpuTopology::IntegratedOnly,
        };

        let ram_advice = evaluate_ram_allocation(&hardware, Some(8192));
        let audit = EnvironmentAudit {
            hardware: hardware.clone(),
            processes_and_startup_audited: false,
            background_processes: Vec::new(),
            startup_apps: Vec::new(),
            event_log_alerts: Vec::new(),
            ram_advice,
            warnings: Vec::new(),
        };

        let video = VideoOptions {
            render_distance: Some(16),
            simulation_distance: Some(12),
            max_fps: Some(260),
            vsync: Some(false),
            preferred_graphics_backend: Some(GraphicsBackend::OpenGl),
            ..VideoOptions::default()
        };
        let perf = PerformanceModOptions {
            sodium_entity_culling: Some(true),
            ..PerformanceModOptions::default()
        };
        let findings = evaluate_config_findings(&video, &perf);
        let configs = ConfigScanReport {
            scanned_roots: vec![PathBuf::from(r"C:\Users\alice\AppData\Roaming\PrismLauncher")],
            instances: vec![ScrapedInstanceConfig {
                source: LauncherSource::Prism,
                instance_name: "OneClient 26.2".to_string(),
                instance_dir: PathBuf::from(
                    r"C:\Users\alice\AppData\Roaming\PrismLauncher\instances\OneClient\minecraft",
                ),
                mc_version: Some("26.2".to_string()),
                loader: Some("Fabric".to_string()),
                loader_version: Some("0.19.5".to_string()),
                allocated_ram_mb: Some(6144),
                java_path: Some(r"C:\Users\<USER>\jdk-25\bin\javaw.exe".to_string()),
                jvm_args: Some("-XX:+UseZGC".to_string()),
                window_resolution: Some((1920, 1080)),
                enabled_mod_count: Some(14),
                video,
                mod_options: perf,
                scraped_files: vec![],
                findings,
            }],
        };

        let plan = build_benchmark_plan(
            &hardware,
            &sample_diagnostic_mod_set(),
            &BenchmarkRunConfig {
                mode: BenchmarkMode::Standard,
                mc_version: Some("26.2".to_string()),
                ..BenchmarkRunConfig::default()
            },
        );
        let mut seq = BenchmarkSequencer::new(plan);
        while let Some(pass) = seq.current_pass().cloned() {
            seq.record_result(BenchmarkPassResult {
                pass_id: pass.id.clone(),
                graphics_backend: pass.graphics_backend,
                succeeded: true,
                telemetry: SparkTelemetrySummary {
                    spark_report_url: Some(format!("https://spark.lucko.me/{}", pass.id)),
                    avg_fps: Some(215.4),
                    one_percent_low_fps: Some(142.0),
                    zero_point_one_percent_low_fps: Some(98.5),
                    frame_time_p95_ms: Some(6.9),
                    frame_time_p99_ms: Some(10.2),
                    stutter_count_33ms: Some(2),
                    stutter_count_50ms: Some(0),
                    mspt_avg: Some(6.8),
                    gc_pause_ms_max: Some(12.5),
                    peak_heap_mb: Some(2840),
                    host_cpu_avg_pct: Some(42.5),
                    host_cpu_peak_pct: Some(68.0),
                    host_min_available_ram_mb: Some(4120),
                    peak_process_rss_mb: None,
                },
                notes: Vec::new(),
                isolated_log_url: Some(format!("https://mclo.gs/log-{}", pass.id)),
                f3_debug_lines: vec![
                    "Minecraft 26.2 (26.2/fabric)".to_string(),
                    "215 fps T: inf vsyncfast".to_string(),
                ],
            })
            .expect("record pass");
        }
        let session = seq.into_report().expect("session report");

        DiagnosticPayload::new(audit, configs).with_benchmark_session(session)
    }

    #[test]
    fn redacts_windows_macos_and_linux_usernames() {
        let input = r#"win=C:\Users\alice\AppData json="C:\\Users\\alice\\AppData" fwd=D:/Users/bob/Desktop json_fwd="D:\/Users\/bob\/Desktop" mac=/Users/carol/Library linux=/home/dave/.lunarclient"#;
        let redacted = redact_sensitive_paths(input);

        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("bob"));
        assert!(!redacted.contains("carol"));
        assert!(!redacted.contains("dave"));
        assert!(redacted.contains(r"C:\Users\<USER>\AppData"));
        assert!(redacted.contains(r"C:\\Users\\<USER>\\AppData"));
        assert!(redacted.contains("D:/Users/<USER>/Desktop"));
        assert!(redacted.contains(r"D:\/Users\/<USER>\/Desktop"));
        assert!(redacted.contains("/Users/<USER>/Library"));
        assert!(redacted.contains("/home/<USER>/.lunarclient"));
    }

    #[test]
    fn renders_markdown_with_all_sections_and_spark_telemetry() {
        let payload = sample_payload();
        let md = payload.render_markdown();

        assert!(md.contains("# OneLauncher Performance Diagnostic Report"));
        let quick_pos = md.find("## Quick Links").expect("Quick Links header");
        let env_pos = md
            .find("## 1. Environment & Hardware Audit")
            .expect("Section 1 header");
        assert!(quick_pos < env_pos, "Quick Links must appear before Section 1");
        assert!(md.contains("https://mclo.gs/log-standard_pass_1_current"));
        assert!(md.contains("opt-in privacy toggle"));
        assert!(md.contains("AMD Ryzen 5 8600G"));
        assert!(md.contains("## 2. Minecraft RAM Allocation Audit"));
        assert!(md.contains("Safe Cap:** 6144 MiB"));
        assert!(md.contains("## 5. Scraped Instance Configurations"));
        assert!(md.contains(r"C:\Users\<USER>\AppData\Roaming\PrismLauncher"));
        assert!(!md.contains("alice"));
        assert!(md.contains("## 6. Benchmark Architecture & Telemetry"));
        assert!(md.contains("### F3 Debug Screen Dump"));
        assert!(md.contains("215 fps T: inf vsyncfast"));
        assert!(md.contains("https://spark.lucko.me/standard_pass_1_current"));
        assert!(md.contains("215.4"));
    }

    #[test]
    fn renders_sanitized_json_round_trip() {
        let payload = sample_payload();
        let json = payload.render_json().expect("render json");

        assert!(!json.contains("alice"));
        assert!(json.contains("<USER>"));

        let parsed: DiagnosticPayload =
            serde_json::from_str(&json).expect("round-trip DiagnosticPayload");
        assert_eq!(parsed.schema_version, DIAGNOSTIC_SCHEMA_VERSION);
        assert_eq!(parsed.benchmark_results.len(), 3);
        assert_eq!(parsed.spark_profile_urls.len(), 3);
        assert_eq!(parsed.isolated_log_urls.len(), 3);
    }

    #[test]
    fn redacts_space_containing_usernames_without_over_redacting_trailing_tokens() {
        let input = concat!(
            r#"win=C:\Users\John Doe\AppData\Roaming "#,
            r#"json="C:\\Users\\John Doe\\AppData" "#,
            r#"fwd="C:\/Users\/Jane Smith\/Desktop" "#,
            r#"mac=/Users/Jane Smith/Library/Logs "#,
            r#"trail=C:\Users\alice status=ok "#,
            r#"flag=C:\Users\bob --fullscreen"#
        );
        let redacted = redact_sensitive_paths(input);

        assert!(!redacted.contains("John"), "leaked first name: {redacted}");
        assert!(!redacted.contains("Doe"), "leaked surname: {redacted}");
        assert!(!redacted.contains("Jane"), "leaked first name: {redacted}");
        assert!(!redacted.contains("Smith"), "leaked surname: {redacted}");
        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("bob"));
        assert!(redacted.contains(r"C:\Users\<USER>\AppData\Roaming"));
        assert!(redacted.contains(r"C:\\Users\\<USER>\\AppData"));
        assert!(redacted.contains(r"C:\/Users\/<USER>\/Desktop"));
        assert!(redacted.contains("/Users/<USER>/Library/Logs"));
        assert!(redacted.contains(r"C:\Users\<USER> status=ok"));
        assert!(redacted.contains(r"C:\Users\<USER> --fullscreen"));
    }

    #[test]
    fn isolated_pass_is_compared_with_current_profile_only() {
        let mut payload = sample_payload();
        payload.benchmark_results[1].pass_id = "isolated_without_polyplus".to_string();
        payload.benchmark_results[1].graphics_backend = payload.benchmark_results[0].graphics_backend;
        payload.benchmark_results[2].pass_id = "cross_client_shadow".to_string();
        let has = |payload: &DiagnosticPayload, code: &str| {
            payload.analyze_bottlenecks().iter().any(|i| i.code == code)
        };
        assert!(has(&payload, "ISOLATED_MOD_COST"));
        assert!(has(&payload, "CROSS_CLIENT_COMPARISON"));

        payload.benchmark_results.remove(0);
        assert!(!has(&payload, "ISOLATED_MOD_COST"));
        assert!(!has(&payload, "CROSS_CLIENT_COMPARISON"));
    }

    #[test]
    fn analyzes_mod_overhead_frame_pacing_and_renders_executive_summary() {
        let mut payload = sample_payload();
        // Simulate heavy external-mod overhead + frame-pacing hitching on Pass 1
        payload.benchmark_results[0].telemetry = SparkTelemetrySummary {
            spark_report_url: Some("https://spark.lucko.me/p1".to_string()),
            avg_fps: Some(100.0),
            one_percent_low_fps: Some(42.0),
            zero_point_one_percent_low_fps: Some(25.0),
            frame_time_p95_ms: Some(14.5),
            frame_time_p99_ms: Some(28.0),
            stutter_count_33ms: Some(24),
            stutter_count_50ms: Some(12),
            mspt_avg: Some(29.0),
            gc_pause_ms_max: Some(64.0),
            peak_heap_mb: Some(7400),
            host_cpu_avg_pct: Some(94.2),
            host_cpu_peak_pct: Some(99.5),
            host_min_available_ram_mb: Some(320),
            peak_process_rss_mb: None,
        };
        payload.environment.processes_and_startup_audited = true;
        payload
            .environment
            .event_log_alerts
            .push(crate::env_audit::EventLogEntry {
                category: EventLogCategory::GpuDriverTdr,
                log_name: "System".to_string(),
                event_id: 4101,
                source: "Display".to_string(),
                timestamp_utc: Some("2026-12-20T12:00:00Z".to_string()),
                summary: "Display driver amdwddmg stopped responding.".to_string(),
            });
        payload.benchmark_results[1].telemetry.avg_fps = Some(155.0);
        payload.benchmark_results[2].telemetry.avg_fps = Some(165.0);

        let insights = payload.analyze_bottlenecks();
        let codes: Vec<&str> = insights.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"MOD_OVERHEAD_SIGNIFICANT"), "codes: {codes:?}");
        assert!(codes.contains(&"SEVERE_FRAME_PACING_STUTTER"), "codes: {codes:?}");
        assert!(codes.contains(&"HEAP_NEAR_SATURATION"), "codes: {codes:?}");
        assert!(codes.contains(&"HOST_RAM_EXHAUSTED_DURING_PASS"), "codes: {codes:?}");
        assert!(codes.contains(&"HOST_CPU_SATURATED"), "codes: {codes:?}");
        assert!(codes.contains(&"GPU_DRIVER_TDR_HISTORY"), "codes: {codes:?}");

        let md = payload.render_markdown();
        assert!(md.contains("## Executive Summary & Automated Bottleneck Analysis"));
        assert!(md.contains("### Windows Event Viewer Alerts (Last 7 Days)"));
        assert!(md.contains("0.1% Low"));
        assert!(md.contains("p99 (ms)"));
        assert!(md.contains("24/12"));
        assert!(md.contains("94%/100%"));
        assert!(md.contains("320"));
        assert!(md.contains("external/user-added mods"));
    }
}
