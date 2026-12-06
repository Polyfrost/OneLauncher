use serde::{Deserialize, Serialize};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

use super::gpu::{
    GpuInfo, GpuKind, GpuTopology, infer_topology, probe_platform_hardware,
};

const BYTES_PER_MIB: u64 = 1024 * 1024;
const MIN_HARDWARE_RESERVED_THRESHOLD_BYTES: u64 = 256 * BYTES_PER_MIB;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub model: String,
    pub vendor_id: String,
    pub physical_cores: Option<u32>,
    pub logical_cores: u32,
    pub base_frequency_mhz: u64,
    pub architecture: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total_usable_bytes: u64,
    pub total_usable_mb: u64,
    pub available_bytes: u64,
    pub available_mb: u64,
    pub used_bytes: u64,
    pub used_mb: u64,
    pub installed_physical_bytes: Option<u64>,
    pub installed_physical_mb: Option<u64>,
    pub hardware_reserved_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub os_version: Option<String>,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub gpus: Vec<GpuInfo>,
    pub gpu_topology: GpuTopology,
}

impl HardwareProfile {
    /// Returns `true` when the system relies on shared system RAM for GPU memory
    /// (integrated-only GPU or unified memory with no discrete GPU present).
    #[must_use]
    pub fn uses_shared_gpu_memory(&self) -> bool {
        self.gpu_topology.uses_shared_memory()
            || (self.gpus.iter().any(|gpu| gpu.shared_memory)
                && !self
                    .gpus
                    .iter()
                    .any(|gpu| gpu.kind == GpuKind::Discrete))
    }
}

#[must_use]
pub const fn bytes_to_mb(bytes: u64) -> u64 {
    bytes / BYTES_PER_MIB
}

#[must_use]
pub fn collect_hardware_profile() -> HardwareProfile {
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_memory(MemoryRefreshKind::nothing().with_ram())
            .with_cpu(CpuRefreshKind::nothing().with_frequency()),
    );

    let cpus = system.cpus();
    let model = cpus
        .first()
        .map(|cpu| cpu.brand().trim())
        .filter(|brand| !brand.is_empty())
        .unwrap_or("Unknown CPU")
        .to_string();
    let vendor_id = cpus
        .first()
        .map(|cpu| cpu.vendor_id().trim())
        .filter(|vendor| !vendor.is_empty())
        .unwrap_or("Unknown")
        .to_string();
    let base_frequency_mhz = cpus.first().map_or(0, |cpu| cpu.frequency());
    let logical_cores = u32::try_from(cpus.len()).unwrap_or(1).max(1);
    let physical_cores = System::physical_core_count().and_then(|count| u32::try_from(count).ok());
    let architecture = System::cpu_arch();
    let os_version = System::long_os_version();

    let total_usable_bytes = system.total_memory();
    let available_bytes = system.available_memory();
    let used_bytes = system.used_memory();

    let probe = probe_platform_hardware(&model);
    let installed_physical_bytes = probe
        .installed_physical_ram_bytes
        .filter(|&installed| installed >= total_usable_bytes);
    let installed_physical_mb = installed_physical_bytes.map(bytes_to_mb);

    let hardware_reserved_mb = installed_physical_bytes.and_then(|installed| {
        let reserved = installed.saturating_sub(total_usable_bytes);
        (reserved >= MIN_HARDWARE_RESERVED_THRESHOLD_BYTES).then_some(bytes_to_mb(reserved))
    });

    let gpu_topology = infer_topology(&probe.gpus, &model);

    HardwareProfile {
        os_version,
        cpu: CpuInfo {
            model,
            vendor_id,
            physical_cores,
            logical_cores,
            base_frequency_mhz,
            architecture,
        },
        memory: MemoryInfo {
            total_usable_bytes,
            total_usable_mb: bytes_to_mb(total_usable_bytes),
            available_bytes,
            available_mb: bytes_to_mb(available_bytes),
            used_bytes,
            used_mb: bytes_to_mb(used_bytes),
            installed_physical_bytes,
            installed_physical_mb,
            hardware_reserved_mb,
        },
        gpus: probe.gpus,
        gpu_topology,
    }
}

/// Refreshes live system RAM telemetry (`available_bytes` / `used_bytes`) on top of an
/// already-probed [`HardwareProfile`] without re-spawning external OS/WMI adapter probes.
#[must_use]
pub fn refresh_hardware_memory(base: &HardwareProfile) -> HardwareProfile {
    let system = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    let total_usable_bytes = system.total_memory().max(base.memory.total_usable_bytes);
    let available_bytes = system.available_memory();
    let used_bytes = system.used_memory();

    let mut updated = base.clone();
    updated.memory.total_usable_bytes = total_usable_bytes;
    updated.memory.total_usable_mb = bytes_to_mb(total_usable_bytes);
    updated.memory.available_bytes = available_bytes;
    updated.memory.available_mb = bytes_to_mb(available_bytes);
    updated.memory.used_bytes = used_bytes;
    updated.memory.used_mb = bytes_to_mb(used_bytes);
    updated
}
