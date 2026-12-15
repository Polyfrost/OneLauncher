use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Apple,
    Qualcomm,
    Virtual,
    Unknown,
}

impl fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Amd => "AMD",
            Self::Nvidia => "NVIDIA",
            Self::Intel => "Intel",
            Self::Apple => "Apple",
            Self::Qualcomm => "Qualcomm",
            Self::Virtual => "Virtual",
            Self::Unknown => "Unknown",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuKind {
    Integrated,
    Discrete,
    Virtual,
    Unknown,
}

impl fmt::Display for GpuKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Integrated => "Integrated",
            Self::Discrete => "Discrete",
            Self::Virtual => "Virtual",
            Self::Unknown => "Unknown",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuTopology {
    IntegratedOnly,
    Hybrid,
    DiscreteOnly,
    Unknown,
}

impl GpuTopology {
    /// Returns `true` when the active GPU relies on system RAM as shared/unified memory.
    #[must_use]
    pub const fn uses_shared_memory(self) -> bool {
        matches!(self, Self::IntegratedOnly)
    }
}

impl fmt::Display for GpuTopology {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IntegratedOnly => "Integrated GPU Only (Shared Memory)",
            Self::Hybrid => "Hybrid (Integrated + Discrete GPU)",
            Self::DiscreteOnly => "Discrete GPU Only",
            Self::Unknown => "Unknown",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub kind: GpuKind,
    pub vram_bytes: Option<u64>,
    pub vram_mb: Option<u64>,
    pub shared_memory: bool,
    pub pnp_device_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PlatformHardwareProbe {
    pub gpus: Vec<GpuInfo>,
    pub installed_physical_ram_bytes: Option<u64>,
}

fn normalize_gpu_text(raw: &str) -> String {
    let lowered = raw
        .trim()
        .to_ascii_lowercase()
        .replace("(tm)", " ")
        .replace("(r)", " ")
        .replace(['™', '®'], " ");
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[must_use]
pub fn classify_gpu(
    name: &str,
    vendor_hint: Option<&str>,
    cpu_model: &str,
) -> (GpuVendor, GpuKind) {
    let name_norm = normalize_gpu_text(name);
    let hint_norm = normalize_gpu_text(vendor_hint.unwrap_or_default());
    let cpu_norm = normalize_gpu_text(cpu_model);
    let combined = format!("{name_norm} {hint_norm}");

    const VIRTUAL_MARKERS: &[&str] = &[
        "microsoft basic",
        "parsec",
        "virtual desktop",
        "indirect display",
        "iddsample",
        "spacedesk",
        "citrix",
        "vmware",
        "virtualbox",
        "hyper-v",
        "qxl",
        "virtio",
        "basic render",
    ];

    if VIRTUAL_MARKERS.iter().any(|marker| combined.contains(marker)) {
        return (GpuVendor::Virtual, GpuKind::Virtual);
    }

    let vendor = if combined.contains("ven_10de") || combined.contains("0x10de") {
        GpuVendor::Nvidia
    } else if combined.contains("ven_1002") || combined.contains("0x1002") {
        GpuVendor::Amd
    } else if combined.contains("ven_8086") || combined.contains("0x8086") {
        GpuVendor::Intel
    } else if combined.contains("nvidia")
        || combined.contains("geforce")
        || combined.contains("quadro")
        || combined.contains(" rtx ")
        || combined.contains(" gtx ")
        || name_norm.starts_with("rtx ")
        || name_norm.starts_with("gtx ")
    {
        GpuVendor::Nvidia
    } else if combined.contains("intel")
        || combined.contains("uhd graphics")
        || combined.contains("hd graphics")
        || combined.contains("iris")
        || combined.contains("intel arc")
        || combined.contains("arc a")
        || combined.contains("arc b")
        || combined.contains("arc pro")
        || combined.contains("arc graphics")
    {
        GpuVendor::Intel
    } else if combined.contains("amd")
        || combined.contains("radeon")
        || combined.contains("advanced micro devices")
        || combined.contains("firepro")
        || combined.contains("ati technologies")
        || combined.contains("ati radeon")
        || combined.contains("[amd/ati]")
        || combined.contains("amd/ati")
    {
        GpuVendor::Amd
    } else if combined.contains("apple") {
        GpuVendor::Apple
    } else if combined.contains("qualcomm") || combined.contains("adreno") {
        GpuVendor::Qualcomm
    } else {
        GpuVendor::Unknown
    };

    let cpu_has_integrated_radeon = cpu_norm.contains("w/ radeon")
        || cpu_norm.contains("with radeon")
        || cpu_norm.contains("radeon graphics");

    let kind = match vendor {
        GpuVendor::Virtual => GpuKind::Virtual,
        GpuVendor::Nvidia => GpuKind::Discrete,
        GpuVendor::Apple => {
            let is_apple_silicon = name_norm.contains("apple m1")
                || name_norm.contains("apple m2")
                || name_norm.contains("apple m3")
                || name_norm.contains("apple m4")
                || name_norm.contains("apple m5")
                || name_norm.contains("apple gpu")
                || name_norm.contains("apple silicon");
            if is_apple_silicon {
                GpuKind::Integrated
            } else {
                GpuKind::Unknown
            }
        }
        GpuVendor::Qualcomm => GpuKind::Integrated,
        GpuVendor::Amd => {
            const AMD_DISCRETE_MARKERS: &[&str] = &[
                " rx ",
                "radeon rx",
                "radeon pro",
                "firepro",
                "instinct",
                "radeon vii",
                "radeon r9",
                "radeon r7",
                "radeon r5",
            ];
            const AMD_IGPU_MARKERS: &[&str] = &[
                "740m",
                "760m",
                "780m",
                "610m",
                "660m",
                "680m",
                "840m",
                "860m",
                "880m",
                "890m",
                "vega 3",
                "vega 6",
                "vega 7",
                "vega 8",
                "vega 9",
                "vega 10",
                "vega 11",
                "amd radeon graphics",
                "apu",
            ];

            if name_norm.starts_with("rx ")
                || AMD_DISCRETE_MARKERS
                    .iter()
                    .any(|marker| name_norm.contains(marker))
            {
                GpuKind::Discrete
            } else if name_norm == "radeon graphics"
                || AMD_IGPU_MARKERS
                    .iter()
                    .any(|marker| name_norm.contains(marker))
                || cpu_has_integrated_radeon
            {
                GpuKind::Integrated
            } else {
                GpuKind::Unknown
            }
        }
        GpuVendor::Intel => {
            const INTEL_DISCRETE_MARKERS: &[&str] =
                &["arc a", "arc b", "arc pro", "dg1", "iris xe max"];
            const INTEL_IGPU_MARKERS: &[&str] = &[
                "uhd",
                "hd graphics",
                "iris",
                "xe graphics",
                "arc graphics",
                "intel graphics",
            ];

            if INTEL_DISCRETE_MARKERS
                .iter()
                .any(|marker| name_norm.contains(marker))
            {
                GpuKind::Discrete
            } else if INTEL_IGPU_MARKERS
                .iter()
                .any(|marker| name_norm.contains(marker))
            {
                GpuKind::Integrated
            } else {
                GpuKind::Unknown
            }
        }
        GpuVendor::Unknown => GpuKind::Unknown,
    };

    (vendor, kind)
}

#[must_use]
pub fn infer_topology(gpus: &[GpuInfo], cpu_model: &str) -> GpuTopology {
    let mut has_integrated = false;
    let mut has_discrete = false;

    for gpu in gpus {
        match gpu.kind {
            GpuKind::Integrated => has_integrated = true,
            GpuKind::Discrete => has_discrete = true,
            GpuKind::Virtual | GpuKind::Unknown => {}
        }
    }

    match (has_integrated, has_discrete) {
        (true, true) => GpuTopology::Hybrid,
        (true, false) => GpuTopology::IntegratedOnly,
        (false, true) => GpuTopology::DiscreteOnly,
        (false, false) => {
            let cpu_lower = cpu_model.to_ascii_lowercase();
            if cpu_lower.contains("w/ radeon") || cpu_lower.contains("with radeon") {
                GpuTopology::IntegratedOnly
            } else {
                GpuTopology::Unknown
            }
        }
    }
}

pub(crate) fn probe_platform_hardware(cpu_model: &str) -> PlatformHardwareProbe {
    #[cfg(windows)]
    {
        probe_windows_hardware(cpu_model)
    }

    #[cfg(target_os = "linux")]
    {
        probe_linux_hardware(cpu_model)
    }

    #[cfg(target_os = "macos")]
    {
        probe_macos_hardware(cpu_model)
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = cpu_model;
        PlatformHardwareProbe::default()
    }
}

#[cfg(windows)]
#[derive(Debug, Clone)]
struct RawWindowsAdapter {
    name: String,
    pnp_id: String,
    vram_bytes: Option<u64>,
    is_software: bool,
}

#[cfg(windows)]
#[derive(Debug, Clone, Default)]
struct RawWindowsProbe {
    adapters: Vec<RawWindowsAdapter>,
    installed_ram_bytes: Option<u64>,
}

#[cfg(windows)]
mod win32_dxgi {
    use std::ffi::c_void;

    use super::RawWindowsAdapter;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: Luid,
        flags: u32,
    }

    const IID_IDXGI_FACTORY1: Guid = Guid {
        data1: 0x770aae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 0x2;

    #[link(name = "dxgi")]
    unsafe extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, pp_factory: *mut *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetPhysicallyInstalledSystemMemory(total_memory_in_kilobytes: *mut u64) -> i32;
    }

    unsafe fn vtable_entry<T: Copy>(obj: *mut c_void, slot: usize) -> T {
        unsafe {
            let vtable = *(obj as *const *const usize);
            std::ptr::read_unaligned(vtable.add(slot) as *const T)
        }
    }

    unsafe fn release_com(obj: *mut c_void) {
        if !obj.is_null() {
            type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
            let release: ReleaseFn = unsafe { vtable_entry(obj, 2) };
            let _ = unsafe { release(obj) };
        }
    }

    pub(super) fn query_installed_ram_bytes() -> Option<u64> {
        let mut total_kb: u64 = 0;
        let ok = unsafe { GetPhysicallyInstalledSystemMemory(&mut total_kb) };
        if ok != 0 && total_kb > 0 {
            Some(total_kb.saturating_mul(1024))
        } else {
            None
        }
    }

    pub(super) fn enum_dxgi_adapters() -> Vec<RawWindowsAdapter> {
        let mut factory: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { CreateDXGIFactory1(&IID_IDXGI_FACTORY1, &mut factory) };
        if hr < 0 || factory.is_null() {
            return Vec::new();
        }

        type EnumAdapters1Fn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
        type GetDesc1Fn = unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32;

        let enum_adapters1: EnumAdapters1Fn = unsafe { vtable_entry(factory, 12) };
        let mut all = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut idx: u32 = 0;

        loop {
            let mut adapter: *mut c_void = std::ptr::null_mut();
            let step_hr = unsafe { enum_adapters1(factory, idx, &mut adapter) };
            if step_hr < 0 || adapter.is_null() {
                break;
            }
            idx = idx.saturating_add(1);

            let get_desc1: GetDesc1Fn = unsafe { vtable_entry(adapter, 10) };
            let mut desc: DxgiAdapterDesc1 = unsafe { std::mem::zeroed() };
            let desc_hr = unsafe { get_desc1(adapter, &mut desc) };
            unsafe { release_com(adapter) };

            if desc_hr < 0 {
                continue;
            }

            let nul_pos = desc
                .description
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(desc.description.len());
            let name = String::from_utf16_lossy(&desc.description[..nul_pos])
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }

            let dedup_key = (
                name.clone(),
                desc.vendor_id,
                desc.device_id,
                desc.dedicated_video_memory,
            );
            if !seen.insert(dedup_key) {
                continue;
            }

            let pnp_id = format!(
                "PCI\\VEN_{:04X}&DEV_{:04X}&SUBSYS_{:08X}&REV_{:02X}",
                desc.vendor_id, desc.device_id, desc.sub_sys_id, desc.revision
            );
            let vram_bytes = (desc.dedicated_video_memory > 0)
                .then_some(desc.dedicated_video_memory as u64);
            let is_software = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;

            all.push(RawWindowsAdapter {
                name,
                pnp_id,
                vram_bytes,
                is_software,
            });
        }

        unsafe { release_com(factory) };

        if all.iter().any(|a| !a.is_software) {
            all.retain(|a| !a.is_software);
        }
        all
    }
}

#[cfg(windows)]
fn probe_windows_hardware(cpu_model: &str) -> PlatformHardwareProbe {
    static WINDOWS_RAW_PROBE: std::sync::OnceLock<RawWindowsProbe> = std::sync::OnceLock::new();

    let raw = WINDOWS_RAW_PROBE.get_or_init(|| {
        let adapters = win32_dxgi::enum_dxgi_adapters();
        let installed_ram_bytes = win32_dxgi::query_installed_ram_bytes();
        if !adapters.is_empty() {
            return RawWindowsProbe {
                adapters,
                installed_ram_bytes,
            };
        }

        // Fallback to PowerShell WMI/CIM only if DXGI adapter enumeration returns nothing.
        let ps = probe_windows_hardware_powershell(cpu_model);
        let fallback_adapters = ps
            .gpus
            .into_iter()
            .map(|gpu| RawWindowsAdapter {
                name: gpu.name,
                pnp_id: gpu.pnp_device_id.unwrap_or_default(),
                vram_bytes: gpu.vram_bytes,
                is_software: gpu.kind == GpuKind::Virtual,
            })
            .collect();
        RawWindowsProbe {
            adapters: fallback_adapters,
            installed_ram_bytes: installed_ram_bytes.or(ps.installed_physical_ram_bytes),
        }
    });

    let gpus = raw
        .adapters
        .iter()
        .map(|adapter| {
            let hint = (!adapter.pnp_id.is_empty()).then_some(adapter.pnp_id.as_str());
            let (vendor, kind) = classify_gpu(&adapter.name, hint, cpu_model);
            let vram_mb = adapter.vram_bytes.map(|bytes| bytes / (1024 * 1024));
            GpuInfo {
                name: adapter.name.clone(),
                vendor,
                kind,
                vram_bytes: adapter.vram_bytes,
                vram_mb,
                shared_memory: kind == GpuKind::Integrated,
                pnp_device_id: hint.map(str::to_string),
            }
        })
        .collect();

    PlatformHardwareProbe {
        gpus,
        installed_physical_ram_bytes: raw.installed_ram_bytes,
    }
}

#[cfg(windows)]
fn probe_windows_hardware_powershell(cpu_model: &str) -> PlatformHardwareProbe {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const WINDOWS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
    const POLL_INTERVAL: Duration = Duration::from_millis(25);

    // Use single quotes throughout so Windows CreateProcess argument quoting never alters the script.
    const SCRIPT: &str = "$reg = @{}; Get-ItemProperty -Path 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}\\0*' -ErrorAction SilentlyContinue | ForEach-Object { if ($_.DriverDesc) { $q = $_.'HardwareInformation.qwMemorySize'; if ($q -is [int64] -or $q -is [uint64] -or $q -is [int32] -or $q -is [uint32]) { $reg[$_.DriverDesc] = [uint64]$q } } }; $gpus = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | ForEach-Object { $vram = if ($_.Name -and $reg.ContainsKey($_.Name)) { $reg[$_.Name] } elseif ($_.AdapterRAM) { [uint64]$_.AdapterRAM } else { $null }; [PSCustomObject]@{ name = $_.Name; vendor = $_.AdapterCompatibility; vram_bytes = $vram; pnp_device_id = $_.PNPDeviceID; video_processor = $_.VideoProcessor } }); $ram = (Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | Measure-Object -Property Capacity -Sum).Sum; [PSCustomObject]@{ gpus = $gpus; installed_ram_bytes = if ($ram) { [uint64]$ram } else { $null } } | ConvertTo-Json -Depth 4 -Compress";

    let mut command = std::process::Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    oneclient_common::process::no_window(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::debug!(error = %err, "failed to launch windows hardware probe");
            return PlatformHardwareProbe::default();
        }
    };

    let deadline = Instant::now() + WINDOWS_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(POLL_INTERVAL);
            }
            Ok(None) => {
                tracing::warn!("windows hardware probe timed out after 5s; killing probe child");
                let _ = child.kill();
                let _ = child.wait();
                return PlatformHardwareProbe::default();
            }
            Err(err) => {
                tracing::debug!(error = %err, "failed while waiting on windows hardware probe");
                let _ = child.kill();
                let _ = child.wait();
                return PlatformHardwareProbe::default();
            }
        }
    }

    let output = match child.wait_with_output() {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            tracing::debug!(
                status = ?output.status,
                stderr = %String::from_utf8_lossy(&output.stderr),
                "windows hardware probe returned non-zero status"
            );
            return PlatformHardwareProbe::default();
        }
        Err(err) => {
            tracing::debug!(error = %err, "failed to collect windows hardware probe output");
            return PlatformHardwareProbe::default();
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_windows_probe_json(stdout.trim(), cpu_model)
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Deserialize)]
struct WindowsProbePayload {
    #[serde(default)]
    gpus: serde_json::Value,
    #[serde(default)]
    installed_ram_bytes: Option<u64>,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Deserialize)]
struct WindowsGpuRecord {
    name: Option<String>,
    vendor: Option<String>,
    vram_bytes: Option<u64>,
    pnp_device_id: Option<String>,
    video_processor: Option<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_windows_probe_json(json: &str, cpu_model: &str) -> PlatformHardwareProbe {
    if json.is_empty() {
        return PlatformHardwareProbe::default();
    }

    let Ok(payload) = serde_json::from_str::<WindowsProbePayload>(json) else {
        tracing::debug!("failed to parse windows hardware probe JSON");
        return PlatformHardwareProbe::default();
    };

    let raw_records: Vec<WindowsGpuRecord> = match payload.gpus {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<WindowsGpuRecord>(item).ok())
            .collect(),
        obj @ serde_json::Value::Object(_) => serde_json::from_value::<WindowsGpuRecord>(obj)
            .ok()
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };

    let gpus = raw_records
        .into_iter()
        .filter_map(|record| {
            let name = record.name?.trim().to_string();
            if name.is_empty() {
                return None;
            }

            let hint = [
                record.vendor.as_deref(),
                record.pnp_device_id.as_deref(),
                record.video_processor.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");

            let (vendor, kind) = classify_gpu(
                &name,
                (!hint.is_empty()).then_some(hint.as_str()),
                cpu_model,
            );
            let vram_mb = record.vram_bytes.map(|bytes| bytes / (1024 * 1024));

            Some(GpuInfo {
                name,
                vendor,
                kind,
                vram_bytes: record.vram_bytes,
                vram_mb,
                shared_memory: kind == GpuKind::Integrated,
                pnp_device_id: record
                    .pnp_device_id
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty()),
            })
        })
        .collect();

    PlatformHardwareProbe {
        gpus,
        installed_physical_ram_bytes: payload.installed_ram_bytes,
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_hardware(cpu_model: &str) -> PlatformHardwareProbe {
    use std::path::Path;

    let pci_ids = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ]
    .iter()
    .find_map(|path| std::fs::read_to_string(path).ok())
    .unwrap_or_default();

    let Ok(entries) = std::fs::read_dir(Path::new("/sys/bus/pci/devices")) else {
        return PlatformHardwareProbe::default();
    };

    let mut gpus = Vec::new();
    for entry in entries.flatten() {
        let device = entry.path();
        let Some(class) = read_sysfs_hex(&device.join("class")) else {
            continue;
        };
        if class >> 16 != 0x03 {
            continue;
        }

        let Some(vendor_id) = read_sysfs_hex(&device.join("vendor")) else {
            continue;
        };
        let Some(device_id) = read_sysfs_hex(&device.join("device")) else {
            continue;
        };

        let vendor_name = match vendor_id {
            0x1002 => "AMD",
            0x10de => "NVIDIA",
            0x8086 => "Intel",
            _ => "",
        };

        let pci_address = entry.file_name().to_string_lossy().into_owned();
        let model = pci_ids_model(&pci_ids, vendor_id, device_id).map_or_else(
            || format!("PCI {vendor_id:04x}:{device_id:04x}"),
            |raw| {
                raw.rsplit_once('[')
                    .and_then(|(_, marketing)| marketing.strip_suffix(']'))
                    .unwrap_or(raw)
                    .to_string()
            },
        );

        let name = if vendor_name.is_empty() || model.starts_with(vendor_name) {
            model
        } else {
            format!("{vendor_name} {model}")
        };

        let vram_bytes = std::fs::read_to_string(device.join("mem_info_vram_total"))
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok());

        let vendor_hint = format!("ven_{vendor_id:04x} {vendor_name}");
        let (vendor, kind) = classify_gpu(&name, Some(&vendor_hint), cpu_model);

        gpus.push(GpuInfo {
            name,
            vendor,
            kind,
            vram_bytes,
            vram_mb: vram_bytes.map(|bytes| bytes / (1024 * 1024)),
            shared_memory: kind == GpuKind::Integrated,
            pnp_device_id: Some(pci_address),
        });
    }

    PlatformHardwareProbe {
        gpus,
        installed_physical_ram_bytes: None,
    }
}

#[cfg(target_os = "linux")]
fn read_sysfs_hex(path: &std::path::Path) -> Option<u32> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim().strip_prefix("0x").unwrap_or_else(|| raw.trim());
    u32::from_str_radix(trimmed, 16).ok()
}

#[cfg(target_os = "linux")]
fn pci_ids_model(ids: &str, vendor: u32, model: u32) -> Option<&str> {
    let vendor_prefix = format!("{vendor:04x}  ");
    let model_prefix = format!("\t{model:04x}  ");

    ids.lines()
        .skip_while(|line| !line.starts_with(&vendor_prefix))
        .skip(1)
        .take_while(|line| line.starts_with('\t') || line.starts_with('#'))
        .find_map(|line| line.strip_prefix(&model_prefix))
}

#[cfg(target_os = "macos")]
fn probe_macos_hardware(cpu_model: &str) -> PlatformHardwareProbe {
    let output = match std::process::Command::new("system_profiler")
        .args(["SPDisplaysDataType", "-json"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return PlatformHardwareProbe::default(),
    };

    let Ok(root) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return PlatformHardwareProbe::default();
    };

    let Some(items) = root.get("SPDisplaysDataType").and_then(|v| v.as_array()) else {
        return PlatformHardwareProbe::default();
    };

    let gpus = items
        .iter()
        .filter_map(|item| {
            let name = item
                .get("sppci_model")
                .or_else(|| item.get("_name"))
                .and_then(|v| v.as_str())?
                .trim()
                .to_string();
            if name.is_empty() {
                return None;
            }
            let vendor_hint = item.get("spdisplays_vendor").and_then(|v| v.as_str());
            let (vendor, kind) = classify_gpu(&name, vendor_hint, cpu_model);

            let vram_str = item
                .get("spdisplays_vram")
                .or_else(|| item.get("spdisplays_vram_shared"))
                .and_then(|v| v.as_str());
            let vram_mb = vram_str.and_then(parse_macos_vram_mb);
            let vram_bytes = vram_mb.map(|mb| mb * 1024 * 1024);

            Some(GpuInfo {
                name,
                vendor,
                kind,
                vram_bytes,
                vram_mb,
                shared_memory: kind == GpuKind::Integrated,
                pnp_device_id: None,
            })
        })
        .collect();

    PlatformHardwareProbe {
        gpus,
        installed_physical_ram_bytes: None,
    }
}

#[cfg(target_os = "macos")]
fn parse_macos_vram_mb(raw: &str) -> Option<u64> {
    let mut parts = raw.split_whitespace();
    let num: u64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("MB").to_ascii_uppercase();
    if unit.starts_with("GB") {
        Some(num * 1024)
    } else {
        Some(num)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_ryzen_8600g_radeon_760m_as_integrated_amd() {
        let (vendor, kind) = classify_gpu(
            "AMD Radeon 760M Graphics",
            Some("Advanced Micro Devices, Inc."),
            "AMD Ryzen 5 8600G w/ Radeon 760M Graphics",
        );

        assert_eq!(vendor, GpuVendor::Amd);
        assert_eq!(kind, GpuKind::Integrated);
    }

    #[test]
    fn parses_windows_probe_payload_for_8600g() {
        let json = r#"{
            "gpus": [
                {
                    "name": "AMD Radeon 760M Graphics",
                    "vendor": "Advanced Micro Devices, Inc.",
                    "vram_bytes": 2147483648,
                    "pnp_device_id": "PCI\\VEN_1002&DEV_15BF&SUBSYS_7E281462&REV_05\\4&168190D4&0&0041",
                    "video_processor": "AMD Radeon Graphics Processor (0x15BF)"
                }
            ],
            "installed_ram_bytes": 17179869184
        }"#;

        let probe =
            parse_windows_probe_json(json, "AMD Ryzen 5 8600G w/ Radeon 760M Graphics");

        assert_eq!(probe.installed_physical_ram_bytes, Some(17_179_869_184));
        assert_eq!(probe.gpus.len(), 1);
        let gpu = &probe.gpus[0];
        assert_eq!(gpu.name, "AMD Radeon 760M Graphics");
        assert_eq!(gpu.vendor, GpuVendor::Amd);
        assert_eq!(gpu.kind, GpuKind::Integrated);
        assert_eq!(gpu.vram_mb, Some(2048));
        assert!(gpu.shared_memory);
        assert_eq!(
            infer_topology(&probe.gpus, "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"),
            GpuTopology::IntegratedOnly
        );
        assert!(GpuTopology::IntegratedOnly.uses_shared_memory());
    }

    #[test]
    fn parses_single_gpu_object_and_large_64bit_vram() {
        let json = r#"{
            "gpus": {
                "name": "NVIDIA GeForce RTX 4080",
                "vendor": "NVIDIA",
                "vram_bytes": 17179869184,
                "pnp_device_id": "PCI\\VEN_10DE&DEV_2704",
                "video_processor": "NVIDIA GeForce RTX 4080"
            },
            "installed_ram_bytes": 34359738368
        }"#;

        let probe = parse_windows_probe_json(json, "AMD Ryzen 7 7800X3D");
        assert_eq!(probe.gpus.len(), 1);
        assert_eq!(probe.gpus[0].vendor, GpuVendor::Nvidia);
        assert_eq!(probe.gpus[0].kind, GpuKind::Discrete);
        assert_eq!(probe.gpus[0].vram_mb, Some(16384));
        assert!(!probe.gpus[0].shared_memory);
        assert_eq!(
            infer_topology(&probe.gpus, "AMD Ryzen 7 7800X3D"),
            GpuTopology::DiscreteOnly
        );
    }

    #[test]
    fn classifies_discrete_and_hybrid_gpus_correctly() {
        assert_eq!(
            classify_gpu(
                "AMD Radeon RX 7800 XT",
                Some("Advanced Micro Devices, Inc."),
                "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"
            ),
            (GpuVendor::Amd, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu(
                "Intel(R) Arc(TM) A770 Graphics",
                Some("Intel Corporation"),
                "Intel(R) Core(TM) i5-13600K"
            ),
            (GpuVendor::Intel, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu(
                "Intel(R) UHD Graphics 770",
                Some("Intel Corporation"),
                "Intel(R) Core(TM) i5-13600K"
            ),
            (GpuVendor::Intel, GpuKind::Integrated)
        );

        let hybrid = vec![
            GpuInfo {
                name: "AMD Radeon 780M Graphics".to_string(),
                vendor: GpuVendor::Amd,
                kind: GpuKind::Integrated,
                vram_bytes: Some(536_870_912),
                vram_mb: Some(512),
                shared_memory: true,
                pnp_device_id: None,
            },
            GpuInfo {
                name: "NVIDIA GeForce RTX 4060 Laptop GPU".to_string(),
                vendor: GpuVendor::Nvidia,
                kind: GpuKind::Discrete,
                vram_bytes: Some(8_589_934_592),
                vram_mb: Some(8192),
                shared_memory: false,
                pnp_device_id: None,
            },
        ];

        assert_eq!(
            infer_topology(&hybrid, "AMD Ryzen 7 7840HS w/ Radeon 780M Graphics"),
            GpuTopology::Hybrid
        );
        assert!(!GpuTopology::Hybrid.uses_shared_memory());
    }

    #[test]
    fn virtual_adapters_do_not_mask_igpu_topology() {
        let gpus = vec![
            GpuInfo {
                name: "AMD Radeon 760M Graphics".to_string(),
                vendor: GpuVendor::Amd,
                kind: GpuKind::Integrated,
                vram_bytes: Some(2_147_483_648),
                vram_mb: Some(2048),
                shared_memory: true,
                pnp_device_id: None,
            },
            GpuInfo {
                name: "Parsec Virtual Display Adapter".to_string(),
                vendor: GpuVendor::Virtual,
                kind: GpuKind::Virtual,
                vram_bytes: None,
                vram_mb: None,
                shared_memory: false,
                pnp_device_id: None,
            },
        ];

        assert_eq!(
            classify_gpu("Microsoft Basic Display Adapter", None, ""),
            (GpuVendor::Virtual, GpuKind::Virtual)
        );
        assert_eq!(
            infer_topology(&gpus, "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"),
            GpuTopology::IntegratedOnly
        );
    }

    #[test]
    fn classifies_apple_silicon_as_integrated_unified_memory() {
        let (vendor, kind) = classify_gpu("Apple M3 Pro", Some("Apple"), "Apple M3 Pro");
        assert_eq!(vendor, GpuVendor::Apple);
        assert_eq!(kind, GpuKind::Integrated);
    }

    #[test]
    fn classifies_intel_arc_and_legacy_ati_regressions() {
        assert_eq!(
            classify_gpu(
                "Intel(R) Arc(TM) B580 Graphics",
                Some("Intel Corporation"),
                "Intel(R) Core(TM) Ultra 7 265K"
            ),
            (GpuVendor::Intel, GpuKind::Discrete)
        );
        assert_eq!(
            classify_gpu(
                "Intel(R) Arc(TM) Graphics",
                Some("Intel Corporation"),
                "Intel(R) Core(TM) Ultra 7 155H"
            ),
            (GpuVendor::Intel, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu(
                "AMD Radeon(TM) Graphics",
                Some("Advanced Micro Devices, Inc."),
                "AMD Ryzen 5 5600G with Radeon Graphics"
            ),
            (GpuVendor::Amd, GpuKind::Integrated)
        );
        assert_eq!(
            classify_gpu(
                "ATI Radeon HD 5870",
                Some("ATI Technologies Inc."),
                "Intel(R) Core(TM) i7-920"
            ),
            (GpuVendor::Amd, GpuKind::Unknown)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_native_dxgi_probe_is_fast_and_finds_gpu_and_ram() {
        let cold_start = std::time::Instant::now();
        let cold = probe_platform_hardware("AMD Ryzen 5 8600G w/ Radeon 760M Graphics");
        let cold_ms = cold_start.elapsed();

        assert!(
            !cold.gpus.is_empty(),
            "native DXGI probe should detect at least one display adapter"
        );
        assert!(
            cold.installed_physical_ram_bytes.is_some(),
            "GetPhysicallyInstalledSystemMemory should report installed physical RAM"
        );
        assert!(
            cold_ms < std::time::Duration::from_millis(250),
            "cold native DXGI probe took too long: {cold_ms:?}"
        );

        let warm_start = std::time::Instant::now();
        let warm = probe_platform_hardware("AMD Ryzen 5 8600G w/ Radeon 760M Graphics");
        let warm_ms = warm_start.elapsed();
        assert_eq!(cold, warm);
        assert!(
            warm_ms < std::time::Duration::from_millis(5),
            "warm cached probe should be instantaneous, took {warm_ms:?}"
        );
    }
}
