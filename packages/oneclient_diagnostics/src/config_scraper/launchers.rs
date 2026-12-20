use std::fmt;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use serde::{Deserialize, Serialize};

use super::mod_configs::{
    PerformanceModOptions, parse_dynamic_fps_json, parse_entityculling_json,
    parse_iris_properties, parse_lunar_config_json, parse_sodium_options_json,
    parse_vulkanmod_settings_json,
};
use super::options::{VideoOptions, merge_optifine_options_txt, parse_options_txt};
use super::{ScrapedInstanceConfig, evaluate_config_findings, sanitize_profile_jvm_args};
use crate::report::redact_sensitive_paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherSource {
    OneClient,
    Prism,
    LunarClient,
    ModrinthApp,
    Pandora,
    Custom,
}

impl fmt::Display for LauncherSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OneClient => "OneClient",
            Self::Prism => "Prism Launcher",
            Self::LunarClient => "Lunar Client",
            Self::ModrinthApp => "Modrinth App",
            Self::Pandora => "Pandora Launcher",
            Self::Custom => "Custom Instance",
        })
    }
}

#[must_use]
pub fn default_prism_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("PRISM_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(base) = BaseDirs::new() {
        roots.push(base.data_dir().join("PrismLauncher"));
        #[cfg(target_os = "linux")]
        roots.push(
            base.home_dir()
                .join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher"),
        );
    }
    dedup_existing_dirs(roots)
}

#[must_use]
pub fn default_lunar_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("LUNAR_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(base) = BaseDirs::new() {
        roots.push(base.home_dir().join(".lunarclient"));
        roots.push(base.data_dir().join("lunarclient"));
    }
    dedup_existing_dirs(roots)
}

#[must_use]
pub fn default_oneclient_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("ONECLIENT_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(base) = BaseDirs::new() {
        roots.push(base.data_dir().join("Polyfrost").join("OneClient"));
        roots.push(base.data_dir().join("Polyfrost").join("OneClient-dev"));
        roots.push(base.data_dir().join("OneClient"));
    }
    dedup_existing_dirs(roots)
}

#[must_use]
pub fn default_modrinth_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("MODRINTH_APP_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(base) = BaseDirs::new() {
        roots.push(base.data_dir().join("ModrinthApp"));
        roots.push(base.data_dir().join("com.modrinth.theseus"));
        roots.push(base.config_dir().join("ModrinthApp"));
    }
    dedup_existing_dirs(roots)
}

#[must_use]
pub fn default_pandora_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("PANDORA_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(base) = BaseDirs::new() {
        roots.push(base.data_dir().join("PandoraLauncher"));
    }
    dedup_existing_dirs(roots)
}

fn dedup_existing_dirs(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in candidates {
        if dir.is_dir() && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

#[must_use]
pub fn scan_prism_root(root: &Path) -> Vec<ScrapedInstanceConfig> {
    let effective_root = if root.join("UserData").join("prismlauncher.cfg").is_file() {
        root.join("UserData")
    } else {
        root.to_path_buf()
    };

    let mut instances_dir = effective_root.join("instances");
    if let Ok(cfg) = std::fs::read_to_string(effective_root.join("prismlauncher.cfg")) {
        for line in cfg.lines() {
            if let Some(dir) = line.trim().strip_prefix("InstanceDir=") {
                let candidate = Path::new(dir.trim());
                instances_dir = if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    effective_root.join(candidate)
                };
                break;
            }
        }
    }

    let Ok(entries) = std::fs::read_dir(&instances_dir) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        if folder.starts_with(['.', '_']) || !entry.path().is_dir() {
            continue;
        }

        let instance_root = entry.path();
        let prism_cfg = read_prism_instance_cfg(&instance_root.join("instance.cfg"));
        let (mc_version, loader, loader_version) =
            read_prism_mmc_pack(&instance_root.join("mmc-pack.json"));

        let game_dir = if instance_root.join("minecraft").is_dir() {
            instance_root.join("minecraft")
        } else if instance_root.join(".minecraft").is_dir() {
            instance_root.join(".minecraft")
        } else {
            instance_root.clone()
        };

        let mut scraped = scrape_instance_dir(
            LauncherSource::Prism,
            prism_cfg.name.unwrap_or(folder),
            &game_dir,
        );
        scraped.mc_version = mc_version;
        scraped.loader = loader;
        scraped.loader_version = loader_version;
        scraped.allocated_ram_mb = prism_cfg.allocated_ram_mb;
        scraped.java_path = prism_cfg.java_path;
        scraped.jvm_args = prism_cfg.jvm_args;
        scraped.window_resolution = prism_cfg.window_resolution;

        if !scraped.scraped_files.is_empty() {
            results.push(scraped);
        }
    }

    results.sort_by(|a, b| a.instance_name.cmp(&b.instance_name));
    results
}

#[must_use]
pub fn scan_lunar_root(root: &Path) -> Vec<ScrapedInstanceConfig> {
    let mut results = Vec::new();

    // Modern Lunar Client game settings: `<root>/settings/game/` and `<root>/settings/game/<Profile>/`
    let settings_game_dir = root.join("settings").join("game");
    if settings_game_dir.is_dir() {
        let top_level = scrape_lunar_settings_dir("Lunar Default Profile", &settings_game_dir);
        if !top_level.scraped_files.is_empty() {
            results.push(top_level);
        }

        if let Ok(entries) = std::fs::read_dir(&settings_game_dir) {
            for entry in entries.flatten() {
                if !entry.path().is_dir() {
                    continue;
                }
                let profile_name = entry.file_name().to_string_lossy().into_owned();
                let scraped = scrape_lunar_settings_dir(&profile_name, &entry.path());
                if !scraped.scraped_files.is_empty() {
                    results.push(scraped);
                }
            }
        }
    }

    // Modern Lunar Client custom/modpack profiles: `<root>/profiles/<Name>/`
    let profiles_dir = root.join("profiles");
    if let Ok(entries) = std::fs::read_dir(&profiles_dir) {
        for entry in entries.flatten() {
            let folder = entry.file_name().to_string_lossy().into_owned();
            if folder.starts_with(['.', '_']) || !entry.path().is_dir() {
                continue;
            }
            let path = entry.path();
            let game_dir = if path.join("minecraft").is_dir() {
                path.join("minecraft")
            } else {
                path
            };
            let scraped = scrape_instance_dir(LauncherSource::LunarClient, folder, &game_dir);
            if !scraped.scraped_files.is_empty() {
                results.push(scraped);
            }
        }
    }

    // Standard multiver / offline game folder fallback if present
    let multiver_dir = root.join("offline").join("multiver");
    if multiver_dir.is_dir() {
        let scraped =
            scrape_instance_dir(LauncherSource::LunarClient, "Lunar Offline Multiver", &multiver_dir);
        if !scraped.scraped_files.is_empty() {
            results.push(scraped);
        }
    }

    results.sort_by(|a, b| a.instance_name.cmp(&b.instance_name));
    results
}

#[must_use]
pub fn scan_modrinth_root(root: &Path) -> Vec<ScrapedInstanceConfig> {
    let profiles_dir = if root.file_name().and_then(|n| n.to_str()) == Some("profiles") {
        root.to_path_buf()
    } else {
        root.join("profiles")
    };
    let Ok(entries) = std::fs::read_dir(&profiles_dir) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if folder.starts_with(['.', '_']) || !path.is_dir() {
            continue;
        }

        let modrinth_meta = read_modrinth_profile_json(&path.join("profile.json"));
        let mut scraped = scrape_instance_dir(
            LauncherSource::ModrinthApp,
            modrinth_meta.name.unwrap_or(folder),
            &path,
        );
        scraped.mc_version = modrinth_meta.mc_version;
        scraped.loader = modrinth_meta.loader;
        scraped.loader_version = modrinth_meta.loader_version;
        scraped.allocated_ram_mb = modrinth_meta.allocated_ram_mb;
        scraped.java_path = modrinth_meta.java_path;
        scraped.jvm_args = modrinth_meta.jvm_args;
        scraped.window_resolution = modrinth_meta.window_resolution;

        if !scraped.scraped_files.is_empty() {
            results.push(scraped);
        }
    }

    results.sort_by(|a, b| a.instance_name.cmp(&b.instance_name));
    results
}

#[must_use]
pub fn scan_pandora_root(root: &Path) -> Vec<ScrapedInstanceConfig> {
    let instances_dir = if root.file_name().and_then(|n| n.to_str()) == Some("instances") {
        root.to_path_buf()
    } else {
        root.join("instances")
    };
    let Ok(entries) = std::fs::read_dir(&instances_dir) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if folder.starts_with(['.', '_']) || !path.is_dir() {
            continue;
        }
        let info_path = path.join("info_v1.json");
        if !info_path.is_file() {
            continue;
        }
        let pandora_meta = read_pandora_info_json(&info_path);
        let game_dir = if path.join(".minecraft").is_dir() {
            path.join(".minecraft")
        } else {
            path
        };
        let mut scraped = scrape_instance_dir(
            LauncherSource::Pandora,
            pandora_meta.name.unwrap_or(folder),
            &game_dir,
        );
        scraped.mc_version = pandora_meta.mc_version;
        scraped.loader = pandora_meta.loader;
        scraped.loader_version = pandora_meta.loader_version;
        scraped.allocated_ram_mb = pandora_meta.allocated_ram_mb;
        scraped.java_path = pandora_meta.java_path;
        scraped.jvm_args = pandora_meta.jvm_args;

        if !scraped.scraped_files.is_empty() {
            results.push(scraped);
        }
    }

    results.sort_by(|a, b| a.instance_name.cmp(&b.instance_name));
    results
}

#[must_use]
pub fn scan_oneclient_root(root: &Path) -> Vec<ScrapedInstanceConfig> {
    let clusters_dir = root.join("clusters");
    let Ok(entries) = std::fs::read_dir(&clusters_dir) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        if folder.starts_with(['.', '_']) || !entry.path().is_dir() {
            continue;
        }
        let scraped = scrape_instance_dir(LauncherSource::OneClient, folder, &entry.path());
        if !scraped.scraped_files.is_empty() {
            results.push(scraped);
        }
    }

    results.sort_by(|a, b| a.instance_name.cmp(&b.instance_name));
    results
}

#[must_use]
pub fn scrape_instance_dir(
    source: LauncherSource,
    instance_name: impl Into<String>,
    game_dir: &Path,
) -> ScrapedInstanceConfig {
    let mut video = VideoOptions::default();
    let mut mod_options = PerformanceModOptions::default();
    let mut scraped_files = Vec::new();

    let options_path = game_dir.join("options.txt");
    if let Ok(contents) = std::fs::read_to_string(&options_path) {
        video = parse_options_txt(&contents);
        scraped_files.push(options_path);
    }

    let optionsof_path = game_dir.join("optionsof.txt");
    if let Ok(contents) = std::fs::read_to_string(&optionsof_path) {
        merge_optifine_options_txt(&mut video, &contents);
        scraped_files.push(optionsof_path);
    }

    let config_dir = game_dir.join("config");
    for filename in ["sodium-options.json", "polydium-options.json"] {
        let path = config_dir.join(filename);
        if let Ok(contents) = std::fs::read_to_string(&path) {
            parse_sodium_options_json(&contents, &mut mod_options);
            scraped_files.push(path);
        }
    }

    let entity_culling_path = config_dir.join("entityculling.json");
    if let Ok(contents) = std::fs::read_to_string(&entity_culling_path) {
        parse_entityculling_json(&contents, &mut mod_options);
        scraped_files.push(entity_culling_path);
    }

    let iris_path = config_dir.join("iris.properties");
    if let Ok(contents) = std::fs::read_to_string(&iris_path) {
        parse_iris_properties(&contents, &mut mod_options);
        scraped_files.push(iris_path);
    }

    let dynamic_fps_path = config_dir.join("dynamic_fps.json");
    if let Ok(contents) = std::fs::read_to_string(&dynamic_fps_path) {
        parse_dynamic_fps_json(&contents, &mut mod_options);
        scraped_files.push(dynamic_fps_path);
    }

    let vulkanmod_path = config_dir.join("vulkanmod_settings.json");
    if let Ok(contents) = std::fs::read_to_string(&vulkanmod_path) {
        parse_vulkanmod_settings_json(&contents, &mut mod_options);
        scraped_files.push(vulkanmod_path);
    }

    if source == LauncherSource::LunarClient {
        scrape_lunar_json_files(game_dir, &mut video, &mut mod_options, &mut scraped_files);
    }

    let findings = evaluate_config_findings(&video, &mod_options);
    let enabled_mod_count = count_enabled_jars_in_mods_dir(&game_dir.join("mods"));

    ScrapedInstanceConfig {
        source,
        instance_name: instance_name.into(),
        instance_dir: game_dir.to_path_buf(),
        mc_version: None,
        loader: None,
        loader_version: None,
        allocated_ram_mb: None,
        java_path: None,
        jvm_args: None,
        window_resolution: None,
        enabled_mod_count,
        video,
        mod_options,
        scraped_files,
        findings,
    }
}

fn count_enabled_jars_in_mods_dir(mods_dir: &Path) -> Option<usize> {
    let entries = std::fs::read_dir(mods_dir).ok()?;
    let count = entries
        .flatten()
        .filter(|entry| {
            entry.path().is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".jar")
        })
        .count();
    Some(count)
}

fn scrape_lunar_settings_dir(profile_name: &str, dir: &Path) -> ScrapedInstanceConfig {
    let mut config = scrape_instance_dir(LauncherSource::LunarClient, profile_name, dir);
    // Re-evaluate findings in case Lunar JSON files populated additional flags
    config.findings = evaluate_config_findings(&config.video, &config.mod_options);
    config
}

fn scrape_lunar_json_files(
    dir: &Path,
    video: &mut VideoOptions,
    mod_options: &mut PerformanceModOptions,
    scraped_files: &mut Vec<PathBuf>,
) {
    const LUNAR_JSON_FILES: &[&str] = &[
        "performance.json",
        "settings.json",
        "general.json",
        "mods.json",
    ];

    for file in LUNAR_JSON_FILES {
        let path = dir.join(file);
        if let Ok(contents) = std::fs::read_to_string(&path) {
            parse_lunar_config_json(&contents, video, mod_options);
            if !scraped_files.contains(&path) {
                scraped_files.push(path);
            }
        }
    }
}

#[derive(Default)]
struct ExtractedProfileMeta {
    name: Option<String>,
    mc_version: Option<String>,
    loader: Option<String>,
    loader_version: Option<String>,
    allocated_ram_mb: Option<u32>,
    java_path: Option<String>,
    jvm_args: Option<String>,
    window_resolution: Option<(u32, u32)>,
}

fn read_prism_instance_cfg(path: &Path) -> ExtractedProfileMeta {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return ExtractedProfileMeta::default();
    };

    let mut meta = ExtractedProfileMeta::default();
    let mut override_memory = false;
    let mut max_mem_alloc = None;
    let mut override_java_loc = false;
    let mut raw_java_path = None;
    let mut override_java_args = false;
    let mut raw_jvm_args = None;
    let mut override_window = false;
    let mut win_w = None;
    let mut win_h = None;

    for line in contents.lines() {
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "name" if !value.is_empty() => meta.name = Some(value.to_string()),
            "OverrideMemory" => override_memory = value.eq_ignore_ascii_case("true"),
            "MaxMemAlloc" => max_mem_alloc = value.parse::<u32>().ok(),
            "OverrideJavaLocation" => override_java_loc = value.eq_ignore_ascii_case("true"),
            "JavaPath" if !value.is_empty() => raw_java_path = Some(value.to_string()),
            "OverrideJavaArgs" => override_java_args = value.eq_ignore_ascii_case("true"),
            "JvmArgs" if !value.is_empty() => raw_jvm_args = Some(value.to_string()),
            "OverrideWindow" => override_window = value.eq_ignore_ascii_case("true"),
            "WindowWidth" => win_w = value.parse::<u32>().ok().filter(|&v| v > 0),
            "WindowHeight" => win_h = value.parse::<u32>().ok().filter(|&v| v > 0),
            _ => {}
        }
    }

    if override_memory {
        meta.allocated_ram_mb = max_mem_alloc;
    }
    if override_java_loc || raw_java_path.is_some() {
        meta.java_path = raw_java_path.map(|p| redact_sensitive_paths(&p));
    }
    if override_java_args
        && let Some(raw) = raw_jvm_args
    {
        meta.jvm_args = sanitize_profile_jvm_args(&raw);
    }
    if override_window
        && let (Some(w), Some(h)) = (win_w, win_h)
    {
        meta.window_resolution = Some((w, h));
    }
    meta
}

#[derive(Debug, Deserialize)]
struct MmcPack {
    #[serde(default)]
    components: Vec<MmcComponent>,
}

#[derive(Debug, Deserialize)]
struct MmcComponent {
    uid: String,
    version: Option<String>,
    #[serde(rename = "cachedVersion")]
    cached_version: Option<String>,
}

fn read_prism_mmc_pack(path: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return (None, None, None);
    };
    let Ok(pack) = serde_json::from_str::<MmcPack>(&contents) else {
        return (None, None, None);
    };

    let mut mc_version = None;
    let mut loader = None;
    let mut loader_version = None;

    for component in pack.components {
        let version = component.version.or(component.cached_version);
        match component.uid.as_str() {
            "net.minecraft" => mc_version = version,
            "net.fabricmc.fabric-loader" => {
                loader = Some("Fabric".to_string());
                loader_version = version;
            }
            "org.quiltmc.quilt-loader" => {
                loader = Some("Quilt".to_string());
                loader_version = version;
            }
            "net.minecraftforge" => {
                loader = Some("Forge".to_string());
                loader_version = version;
            }
            "net.neoforged" => {
                loader = Some("NeoForge".to_string());
                loader_version = version;
            }
            _ => {}
        }
    }

    (mc_version, loader, loader_version)
}

fn read_modrinth_profile_json(path: &Path) -> ExtractedProfileMeta {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return ExtractedProfileMeta::default();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return ExtractedProfileMeta::default();
    };
    let metadata = json.get("metadata");
    let name = metadata
        .and_then(|m| m.get("name"))
        .or_else(|| json.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mc_version = metadata
        .and_then(|m| m.get("game_version"))
        .or_else(|| json.get("game_version"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let loader = metadata
        .and_then(|m| m.get("loader"))
        .or_else(|| json.get("loader"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "fabric" => "Fabric".to_string(),
            "neoforge" => "NeoForge".to_string(),
            "forge" => "Forge".to_string(),
            "quilt" => "Quilt".to_string(),
            _ => s.to_string(),
        });
    let loader_version = metadata
        .and_then(|m| m.get("loader_version"))
        .or_else(|| json.get("loader_version"))
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.get("id").and_then(serde_json::Value::as_str).map(str::to_string))
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let allocated_ram_mb = json
        .get("memory")
        .and_then(|m| m.get("maximum"))
        .or_else(|| json.get("allocatedMemory"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let java_path = json
        .get("java")
        .and_then(|j| j.get("override_path").or_else(|| j.get("path")))
        .or_else(|| json.get("java_path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(redact_sensitive_paths);
    let jvm_args = json
        .get("extra_launch_args")
        .and_then(|v| {
            if let Some(arr) = v.as_array() {
                let joined = arr
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(joined)
            } else {
                v.as_str().map(str::to_string)
            }
        })
        .or_else(|| {
            json.get("custom_jvm_args")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .and_then(|s| sanitize_profile_jvm_args(&s));
    let window_resolution = json
        .get("game_resolution")
        .or_else(|| json.get("resolution"))
        .and_then(|res| {
            if let Some(arr) = res.as_array()
                && arr.len() == 2
            {
                let w = u32::try_from(arr[0].as_u64()?).ok().filter(|&v| v > 0)?;
                let h = u32::try_from(arr[1].as_u64()?).ok().filter(|&v| v > 0)?;
                Some((w, h))
            } else {
                let w = u32::try_from(res.get("width")?.as_u64()?)
                    .ok()
                    .filter(|&v| v > 0)?;
                let h = u32::try_from(res.get("height")?.as_u64()?)
                    .ok()
                    .filter(|&v| v > 0)?;
                Some((w, h))
            }
        });

    ExtractedProfileMeta {
        name,
        mc_version,
        loader,
        loader_version,
        allocated_ram_mb,
        java_path,
        jvm_args,
        window_resolution,
    }
}

fn read_pandora_info_json(path: &Path) -> ExtractedProfileMeta {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return ExtractedProfileMeta::default();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return ExtractedProfileMeta::default();
    };
    let name = json
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mc_version = json
        .get("minecraft_version")
        .or_else(|| json.get("mc_version"))
        .or_else(|| json.get("version"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let loader = json
        .get("loader")
        .or_else(|| json.get("mod_loader"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "fabric" => "Fabric".to_string(),
            "neoforge" => "NeoForge".to_string(),
            "forge" => "Forge".to_string(),
            "quilt" => "Quilt".to_string(),
            _ => s.to_string(),
        });
    let loader_version = json
        .get("loader_version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let allocated_ram_mb = json
        .get("max_memory")
        .or_else(|| json.get("memory").and_then(|m| m.get("max")))
        .or_else(|| json.get("memory"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let java_path = json
        .get("java_path")
        .or_else(|| json.get("java").and_then(|j| j.get("path")))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(redact_sensitive_paths);
    let jvm_args = json
        .get("jvm_args")
        .or_else(|| json.get("extra_jvm_args"))
        .and_then(|v| {
            if let Some(arr) = v.as_array() {
                Some(
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            } else {
                v.as_str().map(str::to_string)
            }
        })
        .and_then(|s| sanitize_profile_jvm_args(&s));

    ExtractedProfileMeta {
        name,
        mc_version,
        loader,
        loader_version,
        allocated_ram_mb,
        java_path,
        jvm_args,
        window_resolution: None,
    }
}
