pub mod event_log;
pub mod gpu;
pub mod hardware;
pub mod processes;
pub mod ram_advisor;
pub mod startup;

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

pub use event_log::{
    EventLogCategory, EventLogEntry, collect_windows_event_log_alerts, parse_wevtutil_xml_output,
};
pub use gpu::{GpuInfo, GpuKind, GpuTopology, GpuVendor};
pub use hardware::{CpuInfo, HardwareProfile, MemoryInfo, refresh_hardware_memory};
pub use processes::{
    BackgroundProcessAlert, ProcessAlertReason, ProcessThresholds, detect_screen_recorder_label,
};
pub use ram_advisor::{
    RamAllocationAdvice, RamAllocationStatus, RamBudgetBreakdown, evaluate_ram_allocation,
};
pub use startup::{
    StartupAppEntry, classify_startup_bloatware, collect_windows_startup_apps,
    parse_reg_query_run_output,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditConfig {
    pub configured_mc_ram_mb: Option<u32>,
    pub process_thresholds: ProcessThresholds,
    #[serde(default = "default_include_processes_and_startup")]
    pub include_processes_and_startup: bool,
}

const fn default_include_processes_and_startup() -> bool {
    true
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            configured_mc_ram_mb: None,
            process_thresholds: ProcessThresholds::default(),
            include_processes_and_startup: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningSeverity {
    Info,
    Warning,
    Critical,
}

impl fmt::Display for WarningSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Info => "INFO",
            Self::Warning => "WARN",
            Self::Critical => "CRITICAL",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditWarning {
    pub code: String,
    pub severity: WarningSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentAudit {
    pub hardware: HardwareProfile,
    #[serde(default)]
    pub processes_and_startup_audited: bool,
    pub background_processes: Vec<BackgroundProcessAlert>,
    #[serde(default)]
    pub startup_apps: Vec<StartupAppEntry>,
    #[serde(default)]
    pub event_log_alerts: Vec<EventLogEntry>,
    pub ram_advice: RamAllocationAdvice,
    pub warnings: Vec<AuditWarning>,
}

impl EnvironmentAudit {
    #[must_use]
    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "=== OneLauncher Pre-Launch Environment Audit ===");

        if let Some(os) = &self.hardware.os_version {
            let _ = writeln!(out, "OS: {os}");
        }

        let cores_label = match self.hardware.cpu.physical_cores {
            Some(phys) => format!("{phys} physical / {} logical", self.hardware.cpu.logical_cores),
            None => format!("{} logical", self.hardware.cpu.logical_cores),
        };
        let _ = writeln!(
            out,
            "CPU: {} ({}, {} MHz, {})",
            self.hardware.cpu.model,
            cores_label,
            self.hardware.cpu.base_frequency_mhz,
            self.hardware.cpu.architecture
        );

        let mut ram_line = format!(
            "RAM: {} MiB usable ({} MiB available, {} MiB used)",
            self.hardware.memory.total_usable_mb,
            self.hardware.memory.available_mb,
            self.hardware.memory.used_mb
        );
        if let Some(installed) = self.hardware.memory.installed_physical_mb {
            let _ = write!(ram_line, " | {installed} MiB installed");
        }
        if let Some(reserved) = self.hardware.memory.hardware_reserved_mb {
            let _ = write!(ram_line, " ({reserved} MiB hardware-reserved)");
        }
        let _ = writeln!(out, "{ram_line}");

        let _ = writeln!(out, "GPU Topology: {}", self.hardware.gpu_topology);
        if self.hardware.gpus.is_empty() {
            let _ = writeln!(out, "GPUs: None detected via OS adapter probe");
        } else {
            for gpu in &self.hardware.gpus {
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
                    "  - {} [{} / {}, {vram}{shared}]",
                    gpu.name, gpu.vendor, gpu.kind
                );
            }
        }

        let _ = writeln!(out, "\n--- Minecraft RAM Allocation Check ---");
        let configured_label = self
            .ram_advice
            .configured_mb
            .map_or_else(|| "Not provided".to_string(), |mb| format!("{mb} MiB"));
        let _ = writeln!(
            out,
            "Status: {} | Configured: {} | Recommended: {} MiB | Safe Cap: {} MiB",
            self.ram_advice.status,
            configured_label,
            self.ram_advice.recommended_mb,
            self.ram_advice.max_safe_mb
        );
        let _ = writeln!(out, "{}", self.ram_advice.summary);
        let _ = writeln!(out, "Advice: {}", self.ram_advice.recommendation);
        if let Some(headroom) = &self.ram_advice.live_headroom_warning {
            let _ = writeln!(out, "Live Headroom Warning: {headroom}");
        }

        let _ = writeln!(out, "\n--- Background Resource Consumers & Startup Apps ---");
        if !self.processes_and_startup_audited {
            let _ = writeln!(
                out,
                "Skipped (opt-in privacy toggle \"Audit background processes & startup apps\" is disabled)."
            );
        } else {
            if self.background_processes.is_empty() {
                let _ = writeln!(
                    out,
                    "No background applications exceeded CPU/RAM thresholds."
                );
            } else {
                for proc_alert in &self.background_processes {
                    let instances = if proc_alert.instance_count > 1 {
                        format!(" ({} processes)", proc_alert.instance_count)
                    } else {
                        String::new()
                    };
                    let recorder_note = proc_alert
                        .recorder_label
                        .as_deref()
                        .map_or_else(String::new, |lbl| format!(" — {lbl}"));
                    let _ = writeln!(
                        out,
                        "  - {}{}: {:.1}% CPU, {} MiB RAM ({:.1}% of usable) [{:?}]{}",
                        proc_alert.name,
                        instances,
                        proc_alert.cpu_percent,
                        proc_alert.memory_mb,
                        proc_alert.memory_percent,
                        proc_alert.reasons,
                        recorder_note
                    );
                }
            }

            if !self.startup_apps.is_empty() {
                let _ = writeln!(out, "Startup Apps (HKCU\\...\\Run): {}", self.startup_apps.len());
                for app in &self.startup_apps {
                    let tag = if app.is_known_heavy { "[HEAVY]" } else { "[OK]" };
                    let _ = writeln!(out, "  - {tag} {}: {}", app.name, app.command);
                }
            }

            if !self.event_log_alerts.is_empty() {
                let _ = writeln!(
                    out,
                    "Windows Event Viewer Alerts (last 7 days): {}",
                    self.event_log_alerts.len()
                );
                for event in &self.event_log_alerts {
                    let ts = event.timestamp_utc.as_deref().unwrap_or("unknown time");
                    let _ = writeln!(
                        out,
                        "  - [{}] {} #{} ({ts}): {}",
                        event.category, event.source, event.event_id, event.summary
                    );
                }
            }
        }

        if !self.warnings.is_empty() {
            let _ = writeln!(out, "\n--- Diagnostic Warnings ---");
            for warning in &self.warnings {
                let _ = writeln!(out, "[{}] {}: {}", warning.severity, warning.code, warning.message);
            }
        }

        out
    }
}

impl fmt::Display for EnvironmentAudit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_summary())
    }
}

#[must_use]
pub fn run_environment_audit(configured_mc_ram_mb: Option<u32>) -> EnvironmentAudit {
    run_environment_audit_with(&AuditConfig {
        configured_mc_ram_mb,
        ..AuditConfig::default()
    })
}

#[must_use]
pub fn run_environment_audit_opt_in(
    configured_mc_ram_mb: Option<u32>,
    include_processes_and_startup: bool,
) -> EnvironmentAudit {
    run_environment_audit_with(&AuditConfig {
        configured_mc_ram_mb,
        include_processes_and_startup,
        ..AuditConfig::default()
    })
}

#[must_use]
pub fn run_environment_audit_with(config: &AuditConfig) -> EnvironmentAudit {
    let hardware = hardware::collect_hardware_profile();
    let (background_processes, startup_apps, event_log_alerts) =
        if config.include_processes_and_startup {
            (
                processes::collect_background_process_alerts(
                    hardware.cpu.logical_cores,
                    hardware.memory.total_usable_bytes,
                    &config.process_thresholds,
                ),
                startup::collect_windows_startup_apps(),
                event_log::collect_windows_event_log_alerts(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
    let ram_advice = evaluate_ram_allocation(&hardware, config.configured_mc_ram_mb);
    let warnings = build_warnings(
        &hardware,
        &background_processes,
        &startup_apps,
        &event_log_alerts,
        &ram_advice,
    );

    EnvironmentAudit {
        hardware,
        processes_and_startup_audited: config.include_processes_and_startup,
        background_processes,
        startup_apps,
        event_log_alerts,
        ram_advice,
        warnings,
    }
}

#[must_use]
pub fn refresh_environment_audit_opt_in(
    base_hardware: &HardwareProfile,
    configured_mc_ram_mb: Option<u32>,
    include_processes_and_startup: bool,
) -> EnvironmentAudit {
    refresh_environment_audit_with(
        base_hardware,
        &AuditConfig {
            configured_mc_ram_mb,
            include_processes_and_startup,
            ..AuditConfig::default()
        },
    )
}

#[must_use]
pub fn refresh_environment_audit_with(
    base_hardware: &HardwareProfile,
    config: &AuditConfig,
) -> EnvironmentAudit {
    let hardware = hardware::refresh_hardware_memory(base_hardware);
    let (background_processes, startup_apps, event_log_alerts) =
        if config.include_processes_and_startup {
            (
                processes::collect_background_process_alerts(
                    hardware.cpu.logical_cores,
                    hardware.memory.total_usable_bytes,
                    &config.process_thresholds,
                ),
                startup::collect_windows_startup_apps(),
                event_log::collect_windows_event_log_alerts(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
    let ram_advice = evaluate_ram_allocation(&hardware, config.configured_mc_ram_mb);
    let warnings = build_warnings(
        &hardware,
        &background_processes,
        &startup_apps,
        &event_log_alerts,
        &ram_advice,
    );

    EnvironmentAudit {
        hardware,
        processes_and_startup_audited: config.include_processes_and_startup,
        background_processes,
        startup_apps,
        event_log_alerts,
        ram_advice,
        warnings,
    }
}

fn build_warnings(
    hardware: &HardwareProfile,
    background_processes: &[BackgroundProcessAlert],
    startup_apps: &[StartupAppEntry],
    event_log_alerts: &[EventLogEntry],
    ram_advice: &RamAllocationAdvice,
) -> Vec<AuditWarning> {
    let mut warnings = Vec::new();

    match ram_advice.status {
        RamAllocationStatus::Excessive => warnings.push(AuditWarning {
            code: "RAM_EXCESSIVE".to_string(),
            severity: WarningSeverity::Critical,
            message: format!("{} {}", ram_advice.summary, ram_advice.recommendation),
        }),
        RamAllocationStatus::TooLow => warnings.push(AuditWarning {
            code: "RAM_TOO_LOW".to_string(),
            severity: WarningSeverity::Warning,
            message: format!("{} {}", ram_advice.summary, ram_advice.recommendation),
        }),
        RamAllocationStatus::SubOptimalHigh => warnings.push(AuditWarning {
            code: "RAM_SUBOPTIMAL_HIGH".to_string(),
            severity: WarningSeverity::Info,
            message: format!("{} {}", ram_advice.summary, ram_advice.recommendation),
        }),
        RamAllocationStatus::Optimal | RamAllocationStatus::Unchecked => {}
    }

    if let Some(live_warning) = &ram_advice.live_headroom_warning {
        warnings.push(AuditWarning {
            code: "RAM_LIVE_PRESSURE".to_string(),
            severity: WarningSeverity::Warning,
            message: live_warning.clone(),
        });
    }

    if hardware.uses_shared_gpu_memory() {
        warnings.push(AuditWarning {
            code: "IGPU_SHARED_MEMORY".to_string(),
            severity: WarningSeverity::Info,
            message: format!(
                "Integrated GPU shares system RAM ({} MiB usable total). Keep Minecraft heap <= {} MiB (recommended {} MiB) and note that Vulkan/shader memory shares this pool.",
                hardware.memory.total_usable_mb,
                ram_advice.max_safe_mb,
                ram_advice.recommended_mb
            ),
        });
    } else if hardware.gpu_topology == GpuTopology::Hybrid {
        warnings.push(AuditWarning {
            code: "HYBRID_GPU_DETECTED".to_string(),
            severity: WarningSeverity::Info,
            message: "Both integrated and discrete GPUs were detected. Verify Minecraft is bound to the discrete GPU in launcher/OS graphics preferences.".to_string(),
        });
    }

    let resource_hogs_count = background_processes
        .iter()
        .filter(|p| {
            p.reasons.contains(&ProcessAlertReason::HighCpu)
                || p.reasons.contains(&ProcessAlertReason::HighMemory)
        })
        .count();
    if resource_hogs_count > 0 {
        warnings.push(AuditWarning {
            code: "BACKGROUND_RESOURCE_HOGS".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Detected {resource_hogs_count} background application(s) consuming elevated CPU or RAM; consider closing them before benchmarking."
            ),
        });
    }

    let active_recorders: Vec<String> = background_processes
        .iter()
        .filter(|p| p.reasons.contains(&ProcessAlertReason::ScreenRecorderOrClipping))
        .map(|p| match p.recorder_label.as_deref() {
            Some(lbl) => format!("{} ({lbl})", p.name),
            None => p.name.clone(),
        })
        .collect();
    if !active_recorders.is_empty() {
        warnings.push(AuditWarning {
            code: "ACTIVE_SCREEN_RECORDER_DETECTED".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Detected active screen-recording / replay-buffer software: {}. Even at low CPU/RAM settings, swapchain capture hooks and continuous hardware encoding can degrade 1% low FPS and reserve VRAM/shared memory.",
                active_recorders.join(", ")
            ),
        });
    }

    let heavy_startup: Vec<&str> = startup_apps
        .iter()
        .filter(|app| app.is_known_heavy)
        .map(|app| app.name.as_str())
        .collect();
    if !heavy_startup.is_empty() {
        let severity = if hardware.memory.total_usable_mb <= 16_384 {
            WarningSeverity::Warning
        } else {
            WarningSeverity::Info
        };
        warnings.push(AuditWarning {
            code: "STARTUP_BLOATWARE_DETECTED".to_string(),
            severity,
            message: format!(
                "Detected {} heavy Windows startup entry/entries in HKCU\\...\\Run ({}). Disabling unnecessary startup apps frees headroom for Minecraft & iGPU shared memory.",
                heavy_startup.len(),
                heavy_startup.join(", ")
            ),
        });
    }

    let tdr_count = event_log_alerts
        .iter()
        .filter(|e| e.category == EventLogCategory::GpuDriverTdr)
        .count();
    if tdr_count > 0 {
        warnings.push(AuditWarning {
            code: "GPU_DRIVER_TDR_DETECTED".to_string(),
            severity: WarningSeverity::Critical,
            message: format!(
                "Windows Event Viewer recorded {tdr_count} GPU driver TDR reset(s) (Display Event ID 4101) in the last 7 days. Update or clean-reinstall GPU drivers and avoid unstable overclocks."
            ),
        });
    }

    let oom_count = event_log_alerts
        .iter()
        .filter(|e| e.category == EventLogCategory::CommitLimitOom)
        .count();
    if oom_count > 0 {
        warnings.push(AuditWarning {
            code: "WINDOWS_OOM_COMMIT_EXHAUSTION".to_string(),
            severity: WarningSeverity::Critical,
            message: format!(
                "Windows Event Viewer recorded {oom_count} low virtual memory / commit-limit exhaustion event(s) (Event ID 2004) in the last 7 days. Lower Minecraft RAM allocation or close background apps."
            ),
        });
    }

    let whea_count = event_log_alerts
        .iter()
        .filter(|e| e.category == EventLogCategory::WheaHardwareError)
        .count();
    if whea_count > 0 {
        warnings.push(AuditWarning {
            code: "WHEA_HARDWARE_ERROR_DETECTED".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Windows Event Viewer recorded {whea_count} WHEA hardware error(s) (Event ID 18/19) in the last 7 days, indicating possible CPU/RAM/PCIe instability or overheating."
            ),
        });
    }

    let native_crash_count = event_log_alerts
        .iter()
        .filter(|e| e.category == EventLogCategory::GraphicsOrJvmCrash)
        .count();
    if native_crash_count > 0 {
        warnings.push(AuditWarning {
            code: "NATIVE_GRAPHICS_CRASH_DETECTED".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Windows Event Viewer recorded {native_crash_count} native JVM/OpenGL/Vulkan crash(es) (Application Error 1000) in the last 7 days."
            ),
        });
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env_audit::gpu::{GpuInfo, GpuKind, GpuVendor};
    use crate::env_audit::hardware::{CpuInfo, MemoryInfo};

    #[test]
    fn audit_serializes_and_formats_summary() {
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

        let processes = vec![
            BackgroundProcessAlert {
                name: "chrome.exe".to_string(),
                pids: vec![101, 102],
                instance_count: 2,
                cpu_percent: 14.2,
                memory_bytes: 1500 * 1024 * 1024,
                memory_mb: 1500,
                memory_percent: 10.9,
                reasons: vec![ProcessAlertReason::HighCpu, ProcessAlertReason::HighMemory],
                recorder_label: None,
            },
            BackgroundProcessAlert {
                name: "obs64.exe".to_string(),
                pids: vec![305],
                instance_count: 1,
                cpu_percent: 1.8,
                memory_bytes: 220 * 1024 * 1024,
                memory_mb: 220,
                memory_percent: 1.6,
                reasons: vec![ProcessAlertReason::ScreenRecorderOrClipping],
                recorder_label: Some("OBS Studio (Recording / Replay Buffer)".to_string()),
            },
        ];

        let ram_advice = evaluate_ram_allocation(&hardware, Some(8192));
        let startup_apps = Vec::new();
        let event_log_alerts = vec![EventLogEntry {
            category: EventLogCategory::GpuDriverTdr,
            log_name: "System".to_string(),
            event_id: 4101,
            source: "Display".to_string(),
            timestamp_utc: Some("2026-12-20T12:00:00Z".to_string()),
            summary: "Display driver amdwddmg stopped responding and has successfully recovered."
                .to_string(),
        }];
        let warnings = build_warnings(
            &hardware,
            &processes,
            &startup_apps,
            &event_log_alerts,
            &ram_advice,
        );
        let audit = EnvironmentAudit {
            hardware: hardware.clone(),
            processes_and_startup_audited: true,
            background_processes: processes,
            startup_apps,
            event_log_alerts,
            ram_advice,
            warnings,
        };

        let opt_out = refresh_environment_audit_opt_in(&hardware, Some(4096), false);
        assert!(!opt_out.processes_and_startup_audited);
        assert!(opt_out.background_processes.is_empty());
        assert!(opt_out.startup_apps.is_empty());
        assert!(opt_out.event_log_alerts.is_empty());
        assert!(opt_out.format_summary().contains("opt-in privacy toggle"));

        let json = serde_json::to_string_pretty(&audit).expect("serialize audit");
        assert!(json.contains("AMD Ryzen 5 8600G"));
        assert!(json.contains("RAM_EXCESSIVE"));
        assert!(json.contains("ACTIVE_SCREEN_RECORDER_DETECTED"));
        assert!(json.contains("GPU_DRIVER_TDR_DETECTED"));

        let summary = audit.format_summary();
        assert!(summary.contains("Safe Cap: 6144 MiB"));
        assert!(summary.contains("chrome.exe (2 processes)"));
        assert!(summary.contains("OBS Studio (Recording / Replay Buffer)"));
        assert!(summary.contains("Windows Event Viewer Alerts (last 7 days): 1"));
    }
}
