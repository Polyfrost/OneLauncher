use std::fmt::Write as _;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::benchmark::{BenchmarkPassResult, BenchmarkPlan, BenchmarkSessionReport};
use crate::config_scraper::ConfigScanReport;
use crate::env_audit::EnvironmentAudit;

pub const DIAGNOSTIC_SCHEMA_VERSION: u32 = 1;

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
                "\n| Pass ID | Backend | Status | Avg FPS | 1% Low | Avg MSPT | Max GC (ms) | Peak Heap (MiB) | Spark | Isolated `latest.log` |"
            );
            let _ = writeln!(
                out,
                "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | --- | --- |"
            );
            for res in &self.benchmark_results {
                let status = if res.succeeded { "OK" } else { "FAILED" };
                let avg_fps = fmt_opt_f32(res.telemetry.avg_fps);
                let low_fps = fmt_opt_f32(res.telemetry.one_percent_low_fps);
                let mspt = fmt_opt_f32(res.telemetry.mspt_avg);
                let gc = fmt_opt_f32(res.telemetry.gc_pause_ms_max);
                let heap = res
                    .telemetry
                    .peak_heap_mb
                    .map_or_else(|| "-".to_string(), |v| v.to_string());
                let spark = res
                    .telemetry
                    .spark_report_url
                    .as_deref()
                    .unwrap_or("-");
                let isolated_log = res.isolated_log_url.as_deref().unwrap_or("-");
                let _ = writeln!(
                    out,
                    "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    res.pass_id,
                    res.graphics_backend,
                    status,
                    avg_fps,
                    low_fps,
                    mspt,
                    gc,
                    heap,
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
                    mspt_avg: Some(6.8),
                    gc_pause_ms_max: Some(12.5),
                    peak_heap_mb: Some(2840),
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
}
