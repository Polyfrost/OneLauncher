pub mod launchers;
pub mod mod_configs;
pub mod options;

use std::fmt::{self, Write as _};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::env_audit::WarningSeverity;

pub use launchers::{
    LauncherSource, default_lunar_roots, default_modrinth_roots, default_oneclient_roots,
    default_pandora_roots, default_prism_roots, scan_lunar_root, scan_modrinth_root,
    scan_oneclient_root, scan_pandora_root, scan_prism_root, scrape_instance_dir,
};
pub use mod_configs::PerformanceModOptions;
pub use options::VideoOptions;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigFinding {
    pub code: String,
    pub severity: WarningSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrapedInstanceConfig {
    pub source: LauncherSource,
    pub instance_name: String,
    pub instance_dir: PathBuf,
    pub mc_version: Option<String>,
    pub loader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    pub allocated_ram_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jvm_args: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_resolution: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_mod_count: Option<usize>,
    pub video: VideoOptions,
    pub mod_options: PerformanceModOptions,
    pub scraped_files: Vec<PathBuf>,
    pub findings: Vec<ConfigFinding>,
}

/// Redacts user home paths and censors sensitive `-D...token...` / `--accessToken` arguments
/// inside scraped launcher JVM or launch argument strings before storing or publishing.
#[must_use]
pub fn sanitize_profile_jvm_args(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_redacted = crate::report::redact_sensitive_paths(trimmed);
    let mut sanitized_tokens = Vec::new();
    let mut redact_next = false;

    for tok in path_redacted.split_whitespace() {
        if redact_next {
            sanitized_tokens.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "--accesstoken" | "--clientid" | "--xuid" | "--uuid"
        ) {
            sanitized_tokens.push(tok.to_string());
            redact_next = true;
            continue;
        }
        if let Some((k, _)) = tok.split_once('=') {
            let k_lower = k.to_ascii_lowercase();
            if k_lower.contains("token")
                || k_lower.contains("secret")
                || k_lower.contains("password")
                || k_lower.contains("apikey")
                || k_lower.contains("api_key")
                || k_lower.contains("authkey")
                || k_lower.contains("session")
            {
                sanitized_tokens.push(format!("{k}=[REDACTED]"));
                continue;
            }
        }
        sanitized_tokens.push(tok.to_string());
    }

    Some(sanitized_tokens.join(" "))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigScanReport {
    pub scanned_roots: Vec<PathBuf>,
    pub instances: Vec<ScrapedInstanceConfig>,
}

impl ConfigScanReport {
    #[must_use]
    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "=== Scraped Launcher & Instance Configurations ===");

        if self.scanned_roots.is_empty() {
            let _ = writeln!(out, "Launcher roots: None found on disk");
        } else {
            let _ = writeln!(out, "Scanned roots ({}):", self.scanned_roots.len());
            for root in &self.scanned_roots {
                let _ = writeln!(out, "  - {}", root.display());
            }
        }

        if self.instances.is_empty() {
            let _ = writeln!(out, "No instance configuration files found.");
            return out;
        }

        for inst in &self.instances {
            let mut meta_parts = Vec::new();
            if let Some(ver) = &inst.mc_version {
                meta_parts.push(format!("MC {ver}"));
            }
            if let Some(loader) = &inst.loader {
                match &inst.loader_version {
                    Some(lv) => meta_parts.push(format!("{loader} {lv}")),
                    None => meta_parts.push(loader.clone()),
                }
            }
            if let Some(ram) = inst.allocated_ram_mb {
                meta_parts.push(format!("{ram} MiB override"));
            }
            if let Some(mods) = inst.enabled_mod_count {
                meta_parts.push(format!("{mods} mods"));
            }
            let meta = if meta_parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", meta_parts.join(", "))
            };

            let _ = writeln!(out, "\n[{}] {}{}", inst.source, inst.instance_name, meta);
            let _ = writeln!(out, "  Path: {}", inst.instance_dir.display());
            if inst.java_path.is_some()
                || inst.jvm_args.is_some()
                || inst.window_resolution.is_some()
            {
                let res_label = inst
                    .window_resolution
                    .map_or_else(|| "None".to_string(), |(w, h)| format!("{w}x{h}"));
                let _ = writeln!(
                    out,
                    "  Profile: java={:?}, jvmArgs={:?}, windowResolution={res_label}",
                    inst.java_path, inst.jvm_args
                );
            }
            let _ = writeln!(
                out,
                "  Video: renderDistance={:?}, simulationDistance={:?}, maxFps={:?}, vsync={:?}, preferredBackend={:?}",
                inst.video.render_distance,
                inst.video.simulation_distance,
                inst.video.max_fps,
                inst.video.vsync,
                inst.video.preferred_graphics_backend
            );
            let _ = writeln!(
                out,
                "  Culling/Perf: sodiumEntityCulling={:?}, blockFaceCulling={:?}, tickCulling={:?}, shaders={:?}, lunarEntityCulling={:?}",
                inst.mod_options.sodium_entity_culling,
                inst.mod_options.sodium_block_face_culling,
                inst.mod_options.entityculling_tick_culling,
                inst.mod_options.shaders_enabled,
                inst.mod_options.lunar_entity_culling
            );
            let _ = writeln!(out, "  Files scraped: {}", inst.scraped_files.len());
            for finding in &inst.findings {
                let _ = writeln!(
                    out,
                    "  [{}] {}: {}",
                    finding.severity, finding.code, finding.message
                );
            }
        }

        out
    }
}

impl fmt::Display for ConfigScanReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_summary())
    }
}

#[must_use]
pub fn evaluate_config_findings(
    video: &VideoOptions,
    perf: &PerformanceModOptions,
) -> Vec<ConfigFinding> {
    let mut findings = Vec::new();

    if let Some(rd) = video.render_distance
        && rd > 16
    {
        findings.push(ConfigFinding {
            code: "HIGH_RENDER_DISTANCE".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Render distance is {rd} chunks (> 16), which heavily increases CPU chunk meshing and GPU VRAM/shared-RAM pressure."
            ),
        });
    }

    if let Some(sd) = video.simulation_distance
        && sd > 12
    {
        findings.push(ConfigFinding {
            code: "HIGH_SIMULATION_DISTANCE".to_string(),
            severity: WarningSeverity::Info,
            message: format!(
                "Simulation distance is {sd} chunks (> 12), which raises singleplayer/integrated-server MSPT."
            ),
        });
    }

    if video.vsync == Some(true) {
        findings.push(ConfigFinding {
            code: "VSYNC_ENABLED".to_string(),
            severity: WarningSeverity::Info,
            message: "VSync is enabled; disable VSync during benchmarking so FPS is not capped to monitor refresh rate.".to_string(),
        });
    }

    if let Some(max_fps) = video.max_fps
        && max_fps < 120
    {
        findings.push(ConfigFinding {
            code: "LOW_FPS_CAP".to_string(),
            severity: WarningSeverity::Info,
            message: format!(
                "maxFps is capped at {max_fps}; raise to 260/unlimited during benchmarking for accurate headroom measurement."
            ),
        });
    }

    let shader_pack_active = perf
        .shader_pack
        .as_deref()
        .is_none_or(|p| !mod_configs::is_disabled_shader_pack(p));
    if perf.shaders_enabled == Some(true) && shader_pack_active {
        findings.push(ConfigFinding {
            code: "SHADERS_ACTIVE".to_string(),
            severity: WarningSeverity::Warning,
            message: format!(
                "Shaders are enabled ({}). Baseline benchmarks should compare with shaders off or note shader GPU cost.",
                perf.shader_pack.as_deref().unwrap_or("unspecified pack")
            ),
        });
    }

    if perf.sodium_entity_culling == Some(false)
        || perf.lunar_entity_culling == Some(false)
        || perf.entityculling_skip_entity_culling == Some(true)
    {
        findings.push(ConfigFinding {
            code: "ENTITY_CULLING_DISABLED".to_string(),
            severity: WarningSeverity::Warning,
            message: "Entity culling is disabled in mod/client configuration; enabling entity culling significantly reduces draw calls in entity-dense scenes.".to_string(),
        });
    }

    if let Some(blend) = video.biome_blend_radius
        && blend > 2
    {
        findings.push(ConfigFinding {
            code: "HIGH_BIOME_BLEND".to_string(),
            severity: WarningSeverity::Info,
            message: format!(
                "Biome blend radius is {blend} (> 2), which slows chunk rebuilds."
            ),
        });
    }

    findings
}

#[must_use]
pub fn scan_standard_launchers() -> ConfigScanReport {
    let mut scanned_roots = Vec::new();
    let mut instances = Vec::new();

    for root in default_oneclient_roots() {
        scanned_roots.push(root.clone());
        instances.extend(scan_oneclient_root(&root));
    }

    for root in default_prism_roots() {
        scanned_roots.push(root.clone());
        instances.extend(scan_prism_root(&root));
    }

    for root in default_lunar_roots() {
        scanned_roots.push(root.clone());
        instances.extend(scan_lunar_root(&root));
    }

    for root in default_modrinth_roots() {
        scanned_roots.push(root.clone());
        instances.extend(scan_modrinth_root(&root));
    }

    for root in default_pandora_roots() {
        scanned_roots.push(root.clone());
        instances.extend(scan_pandora_root(&root));
    }

    ConfigScanReport {
        scanned_roots,
        instances,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "oneclient_diag_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(path, content).expect("write test file");
    }

    #[test]
    fn scans_prism_root_with_options_sodium_entityculling_and_iris() {
        let tmp = TempDir::new("prism");
        let root = tmp.path();

        write_file(&root.join("prismlauncher.cfg"), "InstanceDir=instances\n");
        let inst = root.join("instances").join("Fabric121");
        write_file(
            &inst.join("instance.cfg"),
            "name=OneClient Test\nOverrideMemory=true\nMaxMemAlloc=6144\nOverrideJavaLocation=true\nJavaPath=C:/Users/alice/jdk-21/bin/javaw.exe\nOverrideJavaArgs=true\nJvmArgs=-XX:+UseZGC -Dpolyplus.token=secret123\nOverrideWindow=true\nWindowWidth=1920\nWindowHeight=1080\n",
        );
        write_file(
            &inst.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.16.9"}]}"#,
        );
        let mc = inst.join("minecraft");
        write_file(
            &mc.join("options.txt"),
            "renderDistance:20\nsimulationDistance:14\nenableVsync:true\nmaxFps:60\npreferredGraphicsBackend:\"opengl\"\n",
        );
        write_file(
            &mc.join("config").join("sodium-options.json"),
            r#"{"performance":{"use_entity_culling":false,"use_block_face_culling":true}}"#,
        );
        write_file(
            &mc.join("config").join("entityculling.json"),
            r#"{"tickCulling":true,"tracingDistance":96}"#,
        );
        write_file(
            &mc.join("config").join("iris.properties"),
            "enableShaders=true\nshaderPack=BSL.zip\n",
        );

        let scraped = scan_prism_root(root);
        assert_eq!(scraped.len(), 1);
        let entry = &scraped[0];
        assert_eq!(entry.source, LauncherSource::Prism);
        assert_eq!(entry.instance_name, "OneClient Test");
        assert_eq!(entry.mc_version.as_deref(), Some("1.21.1"));
        assert_eq!(entry.loader.as_deref(), Some("Fabric"));
        assert_eq!(entry.loader_version.as_deref(), Some("0.16.9"));
        assert_eq!(entry.allocated_ram_mb, Some(6144));
        assert_eq!(
            entry.java_path.as_deref(),
            Some("C:/Users/<USER>/jdk-21/bin/javaw.exe")
        );
        assert_eq!(
            entry.jvm_args.as_deref(),
            Some("-XX:+UseZGC -Dpolyplus.token=[REDACTED]")
        );
        assert_eq!(entry.window_resolution, Some((1920, 1080)));
        assert_eq!(entry.video.render_distance, Some(20));
        assert_eq!(entry.mod_options.sodium_entity_culling, Some(false));
        assert_eq!(entry.mod_options.shaders_enabled, Some(true));

        let codes: Vec<&str> = entry.findings.iter().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"HIGH_RENDER_DISTANCE"));
        assert!(codes.contains(&"HIGH_SIMULATION_DISTANCE"));
        assert!(codes.contains(&"VSYNC_ENABLED"));
        assert!(codes.contains(&"LOW_FPS_CAP"));
        assert!(codes.contains(&"SHADERS_ACTIVE"));
        assert!(codes.contains(&"ENTITY_CULLING_DISABLED"));
    }

    #[test]
    fn scans_modern_lunar_client_profiles_and_settings() {
        let tmp = TempDir::new("lunar");
        let root = tmp.path();

        write_file(
            &root
                .join("settings")
                .join("game")
                .join("Profile12345")
                .join("performance.json"),
            r#"{"lazyChunkLoading":"LOWEST","entityCulling":true,"hideFoliage":true,"renderDistance":10}"#,
        );
        write_file(
            &root
                .join("settings")
                .join("game")
                .join("Profile12345")
                .join("settings.json"),
            r#"{"options":{"vsync":false,"frameRateLimit":240}}"#,
        );
        write_file(
            &root.join("profiles").join("PvP121").join("options.txt"),
            "renderDistance:8\nmaxFps:260\nenableVsync:false\n",
        );

        let scraped = scan_lunar_root(root);
        assert_eq!(scraped.len(), 2);

        let profile = scraped
            .iter()
            .find(|item| item.instance_name == "Profile12345")
            .expect("lunar Profile12345");
        assert_eq!(profile.source, LauncherSource::LunarClient);
        assert_eq!(profile.video.render_distance, Some(10));
        assert_eq!(profile.video.max_fps, Some(240));
        assert_eq!(profile.mod_options.lunar_entity_culling, Some(true));
        assert_eq!(profile.mod_options.lunar_hide_foliage, Some(true));
        assert_eq!(
            profile.mod_options.lunar_lazy_chunk_loading.as_deref(),
            Some("LOWEST")
        );

        let pvp = scraped
            .iter()
            .find(|item| item.instance_name == "PvP121")
            .expect("lunar PvP121");
        assert_eq!(pvp.video.render_distance, Some(8));
        assert_eq!(pvp.video.max_fps, Some(260));
    }

    #[test]
    fn iris_off_shaderpack_does_not_emit_false_shaders_active_warning() {
        let mut perf = PerformanceModOptions::default();
        mod_configs::parse_iris_properties("enableShaders=true\nshaderPack=(off)\n", &mut perf);
        assert_eq!(perf.shaders_enabled, Some(false));
        assert_eq!(perf.shader_pack, None);

        let findings = evaluate_config_findings(&VideoOptions::default(), &perf);
        assert!(!findings.iter().any(|f| f.code == "SHADERS_ACTIVE"));
    }

    #[test]
    fn scans_modrinth_app_and_pandora_roots() {
        let tmp = TempDir::new("modrinth_pandora");
        let root = tmp.path();

        // Modrinth App layout
        let modrinth_prof = root.join("ModrinthApp").join("profiles").join("Fabulously");
        write_file(
            &modrinth_prof.join("profile.json"),
            r#"{"metadata":{"name":"Fabulously Optimized","game_version":"26.3","loader":"fabric"},"memory":{"maximum":4096}}"#,
        );
        write_file(
            &modrinth_prof.join("options.txt"),
            "renderDistance:12\nmaxFps:260\nenableVsync:false\n",
        );

        let modrinth_scraped = scan_modrinth_root(&root.join("ModrinthApp"));
        assert_eq!(modrinth_scraped.len(), 1);
        assert_eq!(modrinth_scraped[0].source, LauncherSource::ModrinthApp);
        assert_eq!(modrinth_scraped[0].instance_name, "Fabulously Optimized");
        assert_eq!(modrinth_scraped[0].mc_version.as_deref(), Some("26.3"));
        assert_eq!(modrinth_scraped[0].loader.as_deref(), Some("Fabric"));
        assert_eq!(modrinth_scraped[0].allocated_ram_mb, Some(4096));
        assert_eq!(modrinth_scraped[0].video.render_distance, Some(12));

        // Pandora Launcher layout
        let pandora_inst = root.join("PandoraLauncher").join("instances").join("26.3");
        write_file(
            &pandora_inst.join("info_v1.json"),
            r#"{"minecraft_version":"26.3","loader":"fabric"}"#,
        );
        write_file(
            &pandora_inst.join(".minecraft").join("options.txt"),
            "renderDistance:10\nenableVsync:true\n",
        );

        let pandora_scraped = scan_pandora_root(&root.join("PandoraLauncher"));
        assert_eq!(pandora_scraped.len(), 1);
        assert_eq!(pandora_scraped[0].source, LauncherSource::Pandora);
        assert_eq!(pandora_scraped[0].instance_name, "26.3");
        assert_eq!(pandora_scraped[0].mc_version.as_deref(), Some("26.3"));
        assert_eq!(pandora_scraped[0].loader.as_deref(), Some("Fabric"));
        assert_eq!(pandora_scraped[0].video.render_distance, Some(10));
        assert!(
            pandora_scraped[0]
                .findings
                .iter()
                .any(|f| f.code == "VSYNC_ENABLED")
        );
        assert_eq!(LauncherSource::ModrinthApp.to_string(), "Modrinth App");
        assert_eq!(LauncherSource::Pandora.to_string(), "Pandora Launcher");
    }
}
