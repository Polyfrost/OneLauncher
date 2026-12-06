use std::fmt;

use oneclient_common::default_mem_max_for_total;
use serde::{Deserialize, Serialize};

use super::gpu::GpuTopology;
use super::hardware::HardwareProfile;

const JVM_NATIVE_OVERHEAD_MB: u64 = 1024;
const STEP_SIZE_MB: u64 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RamAllocationStatus {
    Optimal,
    TooLow,
    SubOptimalHigh,
    Excessive,
    Unchecked,
}

impl fmt::Display for RamAllocationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Optimal => "Optimal",
            Self::TooLow => "Too Low",
            Self::SubOptimalHigh => "Sub-Optimal (High)",
            Self::Excessive => "Excessive",
            Self::Unchecked => "Unchecked",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamBudgetBreakdown {
    pub total_usable_mb: u64,
    pub os_headroom_mb: u64,
    pub jvm_native_overhead_mb: u64,
    pub igpu_shared_reserve_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamAllocationAdvice {
    pub configured_mb: Option<u32>,
    pub status: RamAllocationStatus,
    pub shared_gpu_memory_detected: bool,
    pub minimum_recommended_mb: u32,
    pub recommended_mb: u32,
    pub max_safe_mb: u32,
    pub budget: RamBudgetBreakdown,
    pub summary: String,
    pub recommendation: String,
    pub live_headroom_warning: Option<String>,
}

#[must_use]
pub fn evaluate_ram_allocation(
    hardware: &HardwareProfile,
    configured_mc_ram_mb: Option<u32>,
) -> RamAllocationAdvice {
    let usable_mb = hardware.memory.total_usable_mb;
    let shared_gpu_memory_detected = hardware.uses_shared_gpu_memory();

    let os_headroom_mb = match usable_mb {
        0..=8192 => 2560,
        8193..=16384 => 3584,
        _ => 4096,
    };

    let igpu_shared_reserve_mb = if shared_gpu_memory_detected {
        match usable_mb {
            0..=8192 => 1536,
            8193..=16384 => 2560,
            _ => 3072,
        }
    } else if hardware.gpu_topology == GpuTopology::Hybrid {
        512
    } else {
        0
    };

    let total_reserved_mb = os_headroom_mb + JVM_NATIVE_OVERHEAD_MB + igpu_shared_reserve_mb;
    let raw_ceiling_mb = usable_mb.saturating_sub(total_reserved_mb);
    let stepped_ceiling_mb = (raw_ceiling_mb / STEP_SIZE_MB) * STEP_SIZE_MB;

    let hard_cap_mb: u32 = if shared_gpu_memory_detected {
        if usable_mb <= 16384 { 6144 } else { 8192 }
    } else if usable_mb <= 16384 {
        8192
    } else {
        12288
    };

    let minimum_recommended_mb: u32 = if usable_mb < 6144 { 1536 } else { 2048 };
    let stepped_u32 = u32::try_from(stepped_ceiling_mb).unwrap_or(u32::MAX);
    let max_safe_mb = stepped_u32.min(hard_cap_mb).max(minimum_recommended_mb);

    let baseline_target = default_mem_max_for_total(u32::try_from(usable_mb).unwrap_or(u32::MAX));
    let recommended_mb = baseline_target.clamp(minimum_recommended_mb, max_safe_mb);

    let (status, summary, recommendation) = match configured_mc_ram_mb {
        None => {
            let summary = if shared_gpu_memory_detected {
                format!(
                    "Shared iGPU memory detected with {usable_mb} MiB usable RAM; no Minecraft -Xmx value was provided to audit."
                )
            } else {
                format!(
                    "System has {usable_mb} MiB usable RAM; no Minecraft -Xmx value was provided to audit."
                )
            };
            let recommendation = if shared_gpu_memory_detected {
                format!(
                    "Use {recommended_mb} MiB (-Xmx{recommended_mb}M) for normal play, and do not exceed {max_safe_mb} MiB so the iGPU and OS retain sufficient shared memory."
                )
            } else {
                format!(
                    "Use {recommended_mb} MiB (-Xmx{recommended_mb}M) for normal play, capped at {max_safe_mb} MiB."
                )
            };
            (RamAllocationStatus::Unchecked, summary, recommendation)
        }
        Some(configured) if configured < minimum_recommended_mb => (
            RamAllocationStatus::TooLow,
            format!(
                "Configured Minecraft allocation ({configured} MiB) is below the {minimum_recommended_mb} MiB minimum needed for smooth modded play."
            ),
            format!(
                "Raise Minecraft RAM allocation to {recommended_mb} MiB (-Xmx{recommended_mb}M; safe cap: {max_safe_mb} MiB)."
            ),
        ),
        Some(configured) if configured > max_safe_mb => {
            let summary = if shared_gpu_memory_detected {
                format!(
                    "Configured Minecraft allocation ({configured} MiB) exceeds the {max_safe_mb} MiB safe limit for an iGPU shared-memory system ({usable_mb} MiB usable RAM)."
                )
            } else {
                format!(
                    "Configured Minecraft allocation ({configured} MiB) exceeds the {max_safe_mb} MiB safe limit for {usable_mb} MiB usable RAM."
                )
            };
            let recommendation = if shared_gpu_memory_detected {
                format!(
                    "Cap Minecraft RAM at <= {max_safe_mb} MiB (recommended: {recommended_mb} MiB). Over-allocating starves the iGPU's shared VRAM pool, JVM native buffers, and the OS, causing paging stutters and GC pauses."
                )
            } else {
                format!(
                    "Lower Minecraft RAM to {recommended_mb} MiB (or <= {max_safe_mb} MiB for heavy modpacks) to prevent OS paging and long JVM GC pauses."
                )
            };
            (RamAllocationStatus::Excessive, summary, recommendation)
        }
        Some(configured) if configured > recommended_mb => {
            let summary = if shared_gpu_memory_detected {
                format!(
                    "Configured Minecraft allocation ({configured} MiB) is within the {max_safe_mb} MiB hard cap, but higher than the {recommended_mb} MiB sweet spot on a shared-memory iGPU."
                )
            } else {
                format!(
                    "Configured Minecraft allocation ({configured} MiB) is within the {max_safe_mb} MiB cap, though above the {recommended_mb} MiB sweet spot."
                )
            };
            let recommendation = format!(
                "Consider lowering to {recommended_mb} MiB for leaner GC pauses unless your modpack actively requires {configured} MiB."
            );
            (RamAllocationStatus::SubOptimalHigh, summary, recommendation)
        }
        Some(configured) => (
            RamAllocationStatus::Optimal,
            format!(
                "Configured Minecraft allocation ({configured} MiB) is well balanced (recommended: {recommended_mb} MiB, safe cap: {max_safe_mb} MiB)."
            ),
            format!(
                "Keep Minecraft RAM at {configured} MiB (safe limit: {max_safe_mb} MiB)."
            ),
        ),
    };

    let live_headroom_warning = configured_mc_ram_mb.and_then(|configured| {
        let estimated_footprint_mb = u64::from(configured) + JVM_NATIVE_OVERHEAD_MB;
        (hardware.memory.available_mb < estimated_footprint_mb).then(|| {
            format!(
                "Only {} MiB of RAM is currently available, while a {configured} MiB heap plus ~{JVM_NATIVE_OVERHEAD_MB} MiB JVM/LWJGL native overhead requires ~{estimated_footprint_mb} MiB. Close heavy background apps before launching.",
                hardware.memory.available_mb
            )
        })
    });

    RamAllocationAdvice {
        configured_mb: configured_mc_ram_mb,
        status,
        shared_gpu_memory_detected,
        minimum_recommended_mb,
        recommended_mb,
        max_safe_mb,
        budget: RamBudgetBreakdown {
            total_usable_mb: usable_mb,
            os_headroom_mb,
            jvm_native_overhead_mb: JVM_NATIVE_OVERHEAD_MB,
            igpu_shared_reserve_mb,
        },
        summary,
        recommendation,
        live_headroom_warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env_audit::gpu::{GpuInfo, GpuKind, GpuVendor};
    use crate::env_audit::hardware::{CpuInfo, MemoryInfo};

    fn ryzen_8600g_profile(available_mb: u64) -> HardwareProfile {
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
                available_bytes: available_mb * 1024 * 1024,
                available_mb,
                used_bytes: (13_705 - available_mb) * 1024 * 1024,
                used_mb: 13_705 - available_mb,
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
        }
    }

    fn discrete_profile(usable_mb: u64) -> HardwareProfile {
        HardwareProfile {
            os_version: Some("Windows 11".to_string()),
            cpu: CpuInfo {
                model: "AMD Ryzen 7 7800X3D".to_string(),
                vendor_id: "AuthenticAMD".to_string(),
                physical_cores: Some(8),
                logical_cores: 16,
                base_frequency_mhz: 4200,
                architecture: "x86_64".to_string(),
            },
            memory: MemoryInfo {
                total_usable_bytes: usable_mb * 1024 * 1024,
                total_usable_mb: usable_mb,
                available_bytes: (usable_mb / 2) * 1024 * 1024,
                available_mb: usable_mb / 2,
                used_bytes: (usable_mb / 2) * 1024 * 1024,
                used_mb: usable_mb / 2,
                installed_physical_bytes: Some(usable_mb * 1024 * 1024),
                installed_physical_mb: Some(usable_mb),
                hardware_reserved_mb: None,
            },
            gpus: vec![GpuInfo {
                name: "NVIDIA GeForce RTX 4070".to_string(),
                vendor: GpuVendor::Nvidia,
                kind: GpuKind::Discrete,
                vram_bytes: Some(12 * 1024 * 1024 * 1024),
                vram_mb: Some(12_288),
                shared_memory: false,
                pnp_device_id: None,
            }],
            gpu_topology: GpuTopology::DiscreteOnly,
        }
    }

    #[test]
    fn ryzen_8600g_caps_shared_igpu_ram_and_flags_8gb_allocation() {
        let hw = ryzen_8600g_profile(9500);

        let excessive = evaluate_ram_allocation(&hw, Some(8192));
        assert_eq!(excessive.status, RamAllocationStatus::Excessive);
        assert!(excessive.shared_gpu_memory_detected);
        assert_eq!(excessive.max_safe_mb, 6144);
        assert_eq!(excessive.recommended_mb, 4096);
        assert_eq!(excessive.minimum_recommended_mb, 2048);
        assert!(excessive.live_headroom_warning.is_none());

        let high = evaluate_ram_allocation(&hw, Some(6144));
        assert_eq!(high.status, RamAllocationStatus::SubOptimalHigh);

        let optimal = evaluate_ram_allocation(&hw, Some(4096));
        assert_eq!(optimal.status, RamAllocationStatus::Optimal);

        let low = evaluate_ram_allocation(&hw, Some(1024));
        assert_eq!(low.status, RamAllocationStatus::TooLow);

        let unchecked = evaluate_ram_allocation(&hw, None);
        assert_eq!(unchecked.status, RamAllocationStatus::Unchecked);
        assert_eq!(unchecked.max_safe_mb, 6144);
        assert_eq!(unchecked.recommended_mb, 4096);
    }

    #[test]
    fn eight_gb_igpu_laptop_caps_aggressively() {
        let mut hw = ryzen_8600g_profile(3000);
        hw.memory.total_usable_mb = 6656;
        hw.memory.total_usable_bytes = 6656 * 1024 * 1024;

        let advice = evaluate_ram_allocation(&hw, Some(4096));
        assert_eq!(advice.status, RamAllocationStatus::Excessive);
        assert_eq!(advice.max_safe_mb, 2048);
        assert_eq!(advice.recommended_mb, 2048);
        assert!(advice.live_headroom_warning.is_some());
    }

    #[test]
    fn discrete_gpu_16gb_and_32gb_profiles_allow_higher_caps() {
        let hw_16 = discrete_profile(16_384);
        let advice_8g = evaluate_ram_allocation(&hw_16, Some(8192));
        assert!(!advice_8g.shared_gpu_memory_detected);
        assert_eq!(advice_8g.max_safe_mb, 8192);
        assert_eq!(advice_8g.recommended_mb, 4096);
        assert_eq!(advice_8g.status, RamAllocationStatus::SubOptimalHigh);

        let advice_10g = evaluate_ram_allocation(&hw_16, Some(10_240));
        assert_eq!(advice_10g.status, RamAllocationStatus::Excessive);

        let hw_32 = discrete_profile(32_768);
        let advice_32 = evaluate_ram_allocation(&hw_32, Some(8192));
        assert_eq!(advice_32.max_safe_mb, 12_288);
        assert_eq!(advice_32.recommended_mb, 4096);
        assert_eq!(advice_32.status, RamAllocationStatus::SubOptimalHigh);
    }

    #[test]
    fn zero_usable_ram_never_panics() {
        let hw = discrete_profile(0);
        let advice = evaluate_ram_allocation(&hw, None);
        assert_eq!(advice.minimum_recommended_mb, 1536);
        assert_eq!(advice.max_safe_mb, 1536);
        assert_eq!(advice.recommended_mb, 1536);
    }
}
