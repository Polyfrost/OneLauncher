pub mod gpu;
pub mod hardware;
pub mod processes;
pub mod ram_advisor;

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

pub use gpu::{GpuInfo, GpuKind, GpuTopology, GpuVendor};
pub use hardware::{CpuInfo, HardwareProfile, MemoryInfo, refresh_hardware_memory};
pub use processes::{BackgroundProcessAlert, ProcessAlertReason, ProcessThresholds};
pub use ram_advisor::{
    RamAllocationAdvice, RamAllocationStatus, RamBudgetBreakdown, evaluate_ram_allocation,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AuditConfig {
    pub configured_mc_ram_mb: Option<u32>,
    pub process_thresholds: ProcessThresholds,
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
    pub background_processes: Vec<BackgroundProcessAlert>,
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

        let _ = writeln!(out, "\n--- Background Resource Consumers ---");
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
                let _ = writeln!(
                    out,
                    "  - {}{}: {:.1}% CPU, {} MiB RAM ({:.1}% of usable) [{:?}]",
                    proc_alert.name,
                    instances,
                    proc_alert.cpu_percent,
                    proc_alert.memory_mb,
                    proc_alert.memory_percent,
                    proc_alert.reasons
                );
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
pub fn run_environment_audit_with(config: &AuditConfig) -> EnvironmentAudit {
    let hardware = hardware::collect_hardware_profile();
    let background_processes = processes::collect_background_process_alerts(
        hardware.cpu.logical_cores,
        hardware.memory.total_usable_bytes,
        &config.process_thresholds,
    );
    let ram_advice = evaluate_ram_allocation(&hardware, config.configured_mc_ram_mb);
    let warnings = build_warnings(&hardware, &background_processes, &ram_advice);

    EnvironmentAudit {
        hardware,
        background_processes,
        ram_advice,
        warnings,
    }
}

/// Re-runs the live RAM and background-process audit using an already-collected
/// [`HardwareProfile`], avoiding redundant OS/WMI GPU adapter probes when launching from the UI.
#[must_use]
pub fn refresh_environment_audit(
    base_hardware: &HardwareProfile,
    configured_mc_ram_mb: Option<u32>,
) -> EnvironmentAudit {
    refresh_environment_audit_with(
        base_hardware,
        &AuditConfig {
            configured_mc_ram_mb,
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
    let background_processes = processes::collect_background_process_alerts(
        hardware.cpu.logical_cores,
        hardware.memory.total_usable_bytes,
        &config.process_thresholds,
    );
    let ram_advice = evaluate_ram_allocation(&hardware, config.configured_mc_ram_mb);
    let warnings = build_warnings(&hardware, &background_processes, &ram_advice);

    EnvironmentAudit {
        hardware,
        background_processes,
        ram_advice,
        warnings,
    }
}

fn build_warnings(
    hardware: &HardwareProfile,
    background_processes: &[BackgroundProcessAlert],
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

    if !background_processes.is_empty() {
        warnings.push(AuditWarning {
            code: "BACKGROUND_RESOURCE_HOGS".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Detected {} background application(s) consuming elevated CPU or RAM; consider closing them before benchmarking.",
                background_processes.len()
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

        let processes = vec![BackgroundProcessAlert {
            name: "chrome.exe".to_string(),
            pids: vec![101, 102],
            instance_count: 2,
            cpu_percent: 14.2,
            memory_bytes: 1500 * 1024 * 1024,
            memory_mb: 1500,
            memory_percent: 10.9,
            reasons: vec![ProcessAlertReason::HighCpu, ProcessAlertReason::HighMemory],
        }];

        let ram_advice = evaluate_ram_allocation(&hardware, Some(8192));
        let warnings = build_warnings(&hardware, &processes, &ram_advice);
        let audit = EnvironmentAudit {
            hardware,
            background_processes: processes,
            ram_advice,
            warnings,
        };

        let json = serde_json::to_string_pretty(&audit).expect("serialize audit");
        assert!(json.contains("AMD Ryzen 5 8600G"));
        assert!(json.contains("RAM_EXCESSIVE"));

        let summary = audit.format_summary();
        assert!(summary.contains("Safe Cap: 6144 MiB"));
        assert!(summary.contains("chrome.exe (2 processes)"));
    }
}
