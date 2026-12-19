use oneclient_common::domain::GraphicsBackend;
use serde::{Deserialize, Serialize};

use crate::env_audit::HardwareProfile;

const GRAPHICS_BACKEND_KEY: &str = "preferredGraphicsBackend:";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsApiTestToggle {
    /// Automatically enables OpenGL vs. Vulkan testing on discrete/hybrid GPUs,
    /// while disabling Vulkan by default on integrated-only GPUs (shared RAM).
    #[default]
    Auto,
    /// Restricts benchmark passes to OpenGL only.
    ForceOpenGlOnly,
    /// Preserves the instance's existing graphics API (`options.txt` default) without overriding
    /// `preferredGraphicsBackend` or adding Vulkan comparison passes.
    KeepDefault,
    /// Explicitly opts into Vulkan vs. OpenGL testing even on integrated GPUs.
    ForceEnableVulkanComparison,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VulkanToggleMechanism {
    NativeOptionsTxt,
    VulkanModToggle,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiComparisonScope {
    /// Runs the Vulkan comparison pass on the baseline Current Profile only.
    #[default]
    BaselineOnly,
    /// Mirrors every mod pass under both OpenGL and Vulkan.
    MirrorAllPasses,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicsApiPlan {
    pub toggle: GraphicsApiTestToggle,
    pub backends_to_test: Vec<GraphicsBackend>,
    pub vulkan_enabled: bool,
    pub vulkan_disabled_by_igpu_default: bool,
    pub mechanism: VulkanToggleMechanism,
    pub reason: String,
    pub advisory: Option<String>,
}

#[must_use]
pub fn resolve_graphics_api_plan(
    hardware: &HardwareProfile,
    mc_version: Option<&str>,
    vulkanmod_available: bool,
    toggle: GraphicsApiTestToggle,
) -> GraphicsApiPlan {
    let native_supported = mc_version.is_some_and(GraphicsBackend::supported_on);
    let mechanism = if native_supported {
        VulkanToggleMechanism::NativeOptionsTxt
    } else if vulkanmod_available {
        VulkanToggleMechanism::VulkanModToggle
    } else {
        VulkanToggleMechanism::Unsupported
    };

    let igpu_shared = hardware.uses_shared_gpu_memory();

    match toggle {
        GraphicsApiTestToggle::ForceOpenGlOnly => GraphicsApiPlan {
            toggle,
            backends_to_test: vec![GraphicsBackend::OpenGl],
            vulkan_enabled: false,
            vulkan_disabled_by_igpu_default: false,
            mechanism,
            reason: "OpenGL-only benchmark requested by caller.".to_string(),
            advisory: None,
        },
        GraphicsApiTestToggle::KeepDefault => GraphicsApiPlan {
            toggle,
            backends_to_test: vec![GraphicsBackend::Default],
            vulkan_enabled: false,
            vulkan_disabled_by_igpu_default: false,
            mechanism,
            reason: "Graphics API testing is Off — keeping the instance's configured default graphics backend.".to_string(),
            advisory: None,
        },
        GraphicsApiTestToggle::Auto => {
            if igpu_shared {
                GraphicsApiPlan {
                    toggle,
                    backends_to_test: vec![GraphicsBackend::OpenGl],
                    vulkan_enabled: false,
                    vulkan_disabled_by_igpu_default: true,
                    mechanism,
                    reason: format!(
                        "Vulkan testing is disabled by default on integrated graphics ({}) because unified/shared system RAM increases driver memory pressure. Testing OpenGL baseline only unless opted in.",
                        hardware.gpu_topology
                    ),
                    advisory: Some(
                        "Pass ForceEnableVulkanComparison (--api vulkan) if you want to test Vulkan on this integrated GPU."
                            .to_string(),
                    ),
                }
            } else if mechanism == VulkanToggleMechanism::Unsupported {
                GraphicsApiPlan {
                    toggle,
                    backends_to_test: vec![GraphicsBackend::OpenGl],
                    vulkan_enabled: false,
                    vulkan_disabled_by_igpu_default: false,
                    mechanism,
                    reason: "Native preferredGraphicsBackend requires Minecraft 26.2+ (or VulkanMod on older versions); running OpenGL only.".to_string(),
                    advisory: None,
                }
            } else {
                GraphicsApiPlan {
                    toggle,
                    backends_to_test: vec![GraphicsBackend::OpenGl, GraphicsBackend::Vulkan],
                    vulkan_enabled: true,
                    vulkan_disabled_by_igpu_default: false,
                    mechanism,
                    reason: format!(
                        "Discrete/hybrid GPU detected ({}); enabling OpenGL vs. Vulkan A/B comparison via {mechanism:?}.",
                        hardware.gpu_topology
                    ),
                    advisory: None,
                }
            }
        }
        GraphicsApiTestToggle::ForceEnableVulkanComparison => {
            if mechanism == VulkanToggleMechanism::Unsupported {
                GraphicsApiPlan {
                    toggle,
                    backends_to_test: vec![GraphicsBackend::OpenGl],
                    vulkan_enabled: false,
                    vulkan_disabled_by_igpu_default: false,
                    mechanism,
                    reason: "Vulkan comparison was requested, but neither Minecraft 26.2+ native backend nor VulkanMod is available.".to_string(),
                    advisory: Some(
                        "Upgrade to Minecraft 26.2+ or install VulkanMod to benchmark Vulkan."
                            .to_string(),
                    ),
                }
            } else {
                let advisory = igpu_shared.then(|| {
                    "Vulkan comparison was explicitly enabled on an integrated GPU; monitor shared RAM usage and driver stability."
                        .to_string()
                });
                GraphicsApiPlan {
                    toggle,
                    backends_to_test: vec![GraphicsBackend::OpenGl, GraphicsBackend::Vulkan],
                    vulkan_enabled: true,
                    vulkan_disabled_by_igpu_default: false,
                    mechanism,
                    reason: format!(
                        "OpenGL vs. Vulkan A/B comparison explicitly enabled via {mechanism:?}."
                    ),
                    advisory,
                }
            }
        }
    }
}

/// Updates `preferredGraphicsBackend:` in `options.txt` contents while preserving line endings.
/// Returns `None` if `preferredGraphicsBackend:` is absent (older Minecraft versions).
#[must_use]
pub fn apply_graphics_backend_to_options(
    options_txt: &str,
    backend: GraphicsBackend,
) -> Option<String> {
    let serialized = serde_json::to_string(&backend).ok()?;
    let mut found = false;
    let mut updated = String::with_capacity(options_txt.len());

    for chunk in options_txt.split_inclusive('\n') {
        let line = chunk.trim_end_matches(['\r', '\n']);
        let ending = &chunk[line.len()..];
        if line.starts_with(GRAPHICS_BACKEND_KEY) {
            found = true;
            updated.push_str(GRAPHICS_BACKEND_KEY);
            updated.push_str(&serialized);
            updated.push_str(ending);
        } else {
            updated.push_str(chunk);
        }
    }

    found.then_some(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env_audit::{CpuInfo, GpuInfo, GpuKind, GpuTopology, GpuVendor, MemoryInfo};

    fn hardware_with_topology(topology: GpuTopology) -> HardwareProfile {
        let (kind, shared) = match topology {
            GpuTopology::IntegratedOnly => (GpuKind::Integrated, true),
            GpuTopology::DiscreteOnly => (GpuKind::Discrete, false),
            GpuTopology::Hybrid => (GpuKind::Discrete, false),
            GpuTopology::Unknown => (GpuKind::Unknown, false),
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
    fn disables_vulkan_by_default_on_integrated_graphics_unless_opted_in() {
        let igpu = hardware_with_topology(GpuTopology::IntegratedOnly);

        let auto_plan = resolve_graphics_api_plan(
            &igpu,
            Some("26.2"),
            false,
            GraphicsApiTestToggle::Auto,
        );
        assert!(!auto_plan.vulkan_enabled);
        assert!(auto_plan.vulkan_disabled_by_igpu_default);
        assert_eq!(auto_plan.backends_to_test, vec![GraphicsBackend::OpenGl]);
        assert_eq!(auto_plan.mechanism, VulkanToggleMechanism::NativeOptionsTxt);

        let opt_in = resolve_graphics_api_plan(
            &igpu,
            Some("26.2"),
            false,
            GraphicsApiTestToggle::ForceEnableVulkanComparison,
        );
        assert!(opt_in.vulkan_enabled);
        assert!(!opt_in.vulkan_disabled_by_igpu_default);
        assert_eq!(
            opt_in.backends_to_test,
            vec![GraphicsBackend::OpenGl, GraphicsBackend::Vulkan]
        );
        assert!(opt_in.advisory.is_some());
    }

    #[test]
    fn enables_vulkan_automatically_on_discrete_gpu_when_supported() {
        let discrete = hardware_with_topology(GpuTopology::DiscreteOnly);

        let native = resolve_graphics_api_plan(
            &discrete,
            Some("26.2"),
            false,
            GraphicsApiTestToggle::Auto,
        );
        assert!(native.vulkan_enabled);
        assert_eq!(native.mechanism, VulkanToggleMechanism::NativeOptionsTxt);

        let pre_26_no_mod = resolve_graphics_api_plan(
            &discrete,
            Some("1.21.4"),
            false,
            GraphicsApiTestToggle::Auto,
        );
        assert!(!pre_26_no_mod.vulkan_enabled);
        assert_eq!(pre_26_no_mod.mechanism, VulkanToggleMechanism::Unsupported);

        let pre_26_vulkanmod = resolve_graphics_api_plan(
            &discrete,
            Some("1.21.4"),
            true,
            GraphicsApiTestToggle::Auto,
        );
        assert!(pre_26_vulkanmod.vulkan_enabled);
        assert_eq!(
            pre_26_vulkanmod.mechanism,
            VulkanToggleMechanism::VulkanModToggle
        );
    }

    #[test]
    fn rewrites_preferred_graphics_backend_preserving_crlf() {
        let input = "fov:0.0\r\npreferredGraphicsBackend:\"default\"\r\nrenderDistance:12\r\n";
        let updated = apply_graphics_backend_to_options(input, GraphicsBackend::Vulkan)
            .expect("key exists");
        assert_eq!(
            updated,
            "fov:0.0\r\npreferredGraphicsBackend:\"vulkan\"\r\nrenderDistance:12\r\n"
        );
        assert_eq!(
            apply_graphics_backend_to_options("fov:0.0\nrenderDistance:12\n", GraphicsBackend::OpenGl),
            None
        );
    }
}
