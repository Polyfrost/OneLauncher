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
use super::{ScrapedInstanceConfig, evaluate_config_findings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherSource {
    OneClient,
    Prism,
    LunarClient,
    Custom,
}

impl fmt::Display for LauncherSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OneClient => "OneClient",
            Self::Prism => "Prism Launcher",
            Self::LunarClient => "Lunar Client",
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
        roots.push(base.data_dir().join("OneClient"));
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
        let (cfg_name, allocated_ram_mb) = read_prism_instance_cfg(&instance_root.join("instance.cfg"));
        let (mc_version, loader) = read_prism_mmc_pack(&instance_root.join("mmc-pack.json"));

        let game_dir = if instance_root.join("minecraft").is_dir() {
            instance_root.join("minecraft")
        } else if instance_root.join(".minecraft").is_dir() {
            instance_root.join(".minecraft")
        } else {
            instance_root.clone()
        };

        let mut scraped = scrape_instance_dir(
            LauncherSource::Prism,
            cfg_name.unwrap_or(folder),
            &game_dir,
        );
        scraped.mc_version = mc_version;
        scraped.loader = loader;
        scraped.allocated_ram_mb = allocated_ram_mb;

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

    ScrapedInstanceConfig {
        source,
        instance_name: instance_name.into(),
        instance_dir: game_dir.to_path_buf(),
        mc_version: None,
        loader: None,
        allocated_ram_mb: None,
        video,
        mod_options,
        scraped_files,
        findings,
    }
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

fn read_prism_instance_cfg(path: &Path) -> (Option<String>, Option<u32>) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return (None, None);
    };

    let mut name = None;
    let mut override_memory = false;
    let mut max_mem_alloc = None;

    for line in contents.lines() {
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "name" if !value.is_empty() => name = Some(value.to_string()),
            "OverrideMemory" => override_memory = value.eq_ignore_ascii_case("true"),
            "MaxMemAlloc" => max_mem_alloc = value.parse::<u32>().ok(),
            _ => {}
        }
    }

    let allocated = if override_memory { max_mem_alloc } else { None };
    (name, allocated)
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

fn read_prism_mmc_pack(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    let Ok(pack) = serde_json::from_str::<MmcPack>(&contents) else {
        return (None, None);
    };

    let mut mc_version = None;
    let mut loader = None;

    for component in pack.components {
        let version = component.version.or(component.cached_version);
        match component.uid.as_str() {
            "net.minecraft" => mc_version = version,
            "net.fabricmc.fabric-loader" => loader = Some("Fabric".to_string()),
            "org.quiltmc.quilt-loader" => loader = Some("Quilt".to_string()),
            "net.minecraftforge" => loader = Some("Forge".to_string()),
            "net.neoforged" => loader = Some("NeoForge".to_string()),
            _ => {}
        }
    }

    (mc_version, loader)
}
