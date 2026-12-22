use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::mod_metadata::{inspect_mod_jars_parallel, normalize_mod_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModCategory {
    CorePerformance,
    ExternalOnline,
    Hud,
    Qol,
    Utility,
    Uncategorized,
}

impl fmt::Display for ModCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CorePerformance => "Core Performance",
            Self::ExternalOnline => "External / Online",
            Self::Hud => "HUD",
            Self::Qol => "QOL",
            Self::Utility => "Utility",
            Self::Uncategorized => "Uncategorized",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModEntry {
    pub id: String,
    pub name: String,
    pub file_name: String,
    pub enabled: bool,
    pub category: ModCategory,
    pub pinned_for_benchmark: bool,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub provided_mod_ids: Vec<String>,
    #[serde(default)]
    pub required_dependencies: Vec<String>,
}

#[must_use]
pub fn is_benchmark_pinned_mod(name_or_id: &str) -> bool {
    let lower = normalize_mod_token(name_or_id);
    ["spark", "fabricapi", "quiltedfabricapi", "oneconfig"]
        .iter()
        .any(|token| lower.contains(token))
}

/// Detects `VulkanMod` even when `m.id` is an opaque content-store key such as `artifact:<sha1>`.
#[must_use]
pub fn is_vulkanmod_entry(m: &ModEntry) -> bool {
    [m.id.as_str(), m.name.as_str(), m.file_name.as_str()]
        .into_iter()
        .chain(m.provided_mod_ids.iter().map(String::as_str))
        .any(|raw| normalize_mod_token(raw).contains("vulkanmod"))
}

/// Detects OpenGL-specific renderer mods that conflict with `VulkanMod` on Minecraft `< 26.2`.
#[must_use]
pub fn conflicts_with_vulkanmod(m: &ModEntry) -> bool {
    if is_vulkanmod_entry(m) {
        return false;
    }
    const OPENGL_RENDER_CONFLICTS: &[&str] = &[
        "sodium",
        "polydium",
        "iris",
        "indium",
        "immediatelyfast",
        "reesessodiumoptions",
        "sodiumextra",
        "continuity",
        "nvidium",
    ];
    [m.id.as_str(), m.name.as_str(), m.file_name.as_str()]
        .into_iter()
        .chain(m.provided_mod_ids.iter().map(String::as_str))
        .any(|raw| {
            let norm = normalize_mod_token(raw);
            OPENGL_RENDER_CONFLICTS.iter().any(|tok| norm.contains(tok))
        })
}

#[must_use]
pub fn classify_mod(name_or_id: &str, bundle_category: Option<&str>) -> ModCategory {
    if let Some(cat) = bundle_category {
        let cat_norm = normalize_mod_token(cat);
        if cat_norm.contains("perf") || cat_norm.contains("core") || cat_norm.contains("optim") {
            return ModCategory::CorePerformance;
        }
        if cat_norm.contains("extern")
            || cat_norm.contains("online")
            || cat_norm.contains("social")
            || cat_norm.contains("multiplayer")
        {
            return ModCategory::ExternalOnline;
        }
        if cat_norm.contains("hud") || cat_norm.contains("overlay") {
            return ModCategory::Hud;
        }
        if cat_norm.contains("qol") || cat_norm.contains("visual") || cat_norm.contains("cosmetic") {
            return ModCategory::Qol;
        }
        if cat_norm.contains("util") || cat_norm.contains("tool") {
            return ModCategory::Utility;
        }
    }

    let token = normalize_mod_token(name_or_id);

    const CORE_PERF: &[&str] = &[
        "sodium",
        "polydium",
        "lithium",
        "ferritecore",
        "entityculling",
        "immediatelyfast",
        "moreculling",
        "modernfix",
        "c2me",
        "noisium",
        "krypton",
        "badoptimizations",
        "starlight",
        "scalablelux",
        "vulkanmod",
        "fabricapi",
        "clothconfig",
        "yacl",
        "yetanotherconfiglib",
    ];
    if CORE_PERF.iter().any(|k| token.contains(k)) {
        return ModCategory::CorePerformance;
    }

    const EXTERNAL_ONLINE: &[&str] = &[
        "essential",
        "voicechat",
        "simplevoicechat",
        "discord",
        "craftpresence",
        "replaymod",
        "flashback",
        "e4mc",
        "worldhost",
        "polyplus",
        "cosmetica",
        "capes",
        "nochatreports",
        "skyclientcosmetics",
    ];
    if EXTERNAL_ONLINE.iter().any(|k| token.contains(k)) {
        return ModCategory::ExternalOnline;
    }

    const HUD: &[&str] = &[
        "appleskin",
        "detailarmorbar",
        "xaero",
        "journeymap",
        "jade",
        "wthit",
        "roughlyenoughitems",
        "minihud",
        "chatting",
        "huds",
        "evergreenhud",
        "vanillahud",
        "keystrokes",
        "fpsdisplay",
        "betterf3",
    ];
    // Too short to match inside other names, for example "emi" in "MixinTrace Mixin".
    const HUD_WORDS: &[&str] = &["emi", "rei", "jei"];
    if HUD.iter().any(|k| token.contains(k))
        || name_or_id
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|word| HUD_WORDS.iter().any(|k| word.eq_ignore_ascii_case(k)))
    {
        return ModCategory::Hud;
    }

    const QOL: &[&str] = &[
        "continuity",
        "animatica",
        "animatium",
        "blur",
        "zoomify",
        "iris",
        "euphoria",
        "entitymodelfeatures",
        "entitytexturefeatures",
        "entitysoundfeatures",
        "mousetweaks",
        "modmenu",
        "confirmdisconnect",
        "crosshairtweaks",
        "damagetint",
        "behindyou",
        "dynamicfps",
    ];
    if QOL.iter().any(|k| token.contains(k)) {
        return ModCategory::Qol;
    }

    const UTILITY: &[&str] = &[
        "spark",
        "debugify",
        "crashpatch",
        "worldedit",
        "axiom",
        "carpet",
        "freecam",
        "tweakeroo",
        "malilib",
        "respackopts",
        "packedpacks",
        "quickplay",
        "nickhider",
        "asynclogger",
    ];
    if UTILITY.iter().any(|k| token.contains(k)) {
        return ModCategory::Utility;
    }

    ModCategory::Uncategorized
}

#[must_use]
pub fn discover_mods_in_dir(mods_dir: &Path) -> Vec<ModEntry> {
    let Ok(entries) = std::fs::read_dir(mods_dir) else {
        return Vec::new();
    };

    let mut candidates: Vec<(bool, String, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let (enabled, stem) = if let Some(s) = file_name.strip_suffix(".jar.disabled") {
            (false, s)
        } else if let Some(s) = file_name.strip_suffix(".jar") {
            (true, s)
        } else {
            continue;
        };
        candidates.push((enabled, stem.to_string(), path));
    }

    let jar_paths: Vec<Option<std::path::PathBuf>> = candidates
        .iter()
        .map(|(_, _, p)| Some(p.clone()))
        .collect();
    let parsed_list = inspect_mod_jars_parallel(&jar_paths);

    let mut mods = Vec::with_capacity(candidates.len());
    for ((enabled, stem, path), meta) in candidates.into_iter().zip(parsed_list) {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = stem.to_ascii_lowercase();
        let display_name = meta
            .as_ref()
            .and_then(|m| m.display_name.clone())
            .unwrap_or_else(|| stem.clone());
        let classify_key = match meta.as_ref().and_then(|m| m.primary_id.as_deref()) {
            Some(primary_id) => format!("{primary_id} {display_name} {stem}"),
            None => format!("{display_name} {stem}"),
        };
        let category = classify_mod(&classify_key, None);
        let pinned_for_benchmark = is_benchmark_pinned_mod(&classify_key);
        let (provided_mod_ids, required_dependencies) = match meta {
            Some(parsed) => {
                let provided = if parsed.provided_mod_ids.is_empty() {
                    vec![normalize_mod_id(&stem)]
                } else {
                    parsed.provided_mod_ids
                };
                (provided, parsed.required_dependencies)
            }
            None => (vec![normalize_mod_id(&stem)], Vec::new()),
        };

        mods.push(ModEntry {
            id,
            name: display_name,
            file_name,
            enabled,
            category,
            pinned_for_benchmark,
            is_external: true,
            provided_mod_ids,
            required_dependencies,
        });
    }

    mods.sort_by_key(|a| a.name.to_ascii_lowercase());
    mods
}

#[must_use]
pub fn sample_diagnostic_mod_set() -> Vec<ModEntry> {
    let specs = [
        ("sodium", "Sodium", "sodium-fabric-0.6.5.jar", ModCategory::CorePerformance, false),
        ("polydium", "Polydium", "polydium-1.2.0.jar", ModCategory::CorePerformance, false),
        ("lithium", "Lithium", "lithium-fabric-0.14.3.jar", ModCategory::CorePerformance, false),
        ("entityculling", "EntityCulling", "entityculling-fabric-1.7.2.jar", ModCategory::CorePerformance, false),
        ("fabric-api", "Fabric API", "fabric-api-0.110.0.jar", ModCategory::CorePerformance, true),
        ("spark", "spark", "spark-1.10.109-fabric.jar", ModCategory::Utility, true),
        ("essential", "Essential", "Essential-fabric.jar", ModCategory::ExternalOnline, false),
        ("voicechat", "Simple Voice Chat", "voicechat-fabric-2.5.26.jar", ModCategory::ExternalOnline, false),
        ("appleskin", "AppleSkin", "appleskin-fabric-3.0.6.jar", ModCategory::Hud, false),
        ("chatting", "Chatting", "chatting-1.6.0.jar", ModCategory::Hud, false),
        ("continuity", "Continuity", "continuity-3.0.0.jar", ModCategory::Qol, false),
        ("iris", "Iris Shaders", "iris-fabric-1.8.0.jar", ModCategory::Qol, false),
        ("debugify", "Debugify", "Debugify-1.21.1+1.0.jar", ModCategory::Utility, false),
        ("crashpatch", "CrashPatch", "crashpatch-1.4.0.jar", ModCategory::Utility, false),
    ];

    specs
        .into_iter()
        .map(|(id, name, file_name, category, pinned)| ModEntry {
            id: id.to_string(),
            name: name.to_string(),
            file_name: file_name.to_string(),
            enabled: true,
            category,
            pinned_for_benchmark: pinned,
            is_external: category == ModCategory::ExternalOnline,
            provided_mod_ids: vec![id.to_string()],
            required_dependencies: Vec::new(),
        })
        .collect()
}

fn normalize_mod_token(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_core_external_hud_qol_and_utility_mods() {
        assert_eq!(
            classify_mod("sodium-fabric-0.6.5", None),
            ModCategory::CorePerformance
        );
        assert_eq!(
            classify_mod("polydium-mc1.21", None),
            ModCategory::CorePerformance
        );
        assert_eq!(
            classify_mod("voicechat-fabric-2.5", None),
            ModCategory::ExternalOnline
        );
        assert_eq!(classify_mod("appleskin-3.0", None), ModCategory::Hud);
        assert_eq!(classify_mod("emi EMI emi-1.1.22+1.21.1+fabric", None), ModCategory::Hud);
        assert_eq!(
            classify_mod("mixintrace MixinTrace mixintrace-1.1.1", None),
            ModCategory::Uncategorized
        );
        assert_eq!(classify_mod("premium-items", None), ModCategory::Uncategorized);
        assert_eq!(classify_mod("continuity-3.0", None), ModCategory::Qol);
        assert_eq!(classify_mod("debugify-1.21", None), ModCategory::Utility);
        assert!(is_benchmark_pinned_mod("spark-1.10.109-fabric"));
    }

    #[test]
    fn bundle_category_override_wins_when_provided() {
        assert_eq!(
            classify_mod("custom-overlay-mod", Some("HUD")),
            ModCategory::Hud
        );
        assert_eq!(
            classify_mod("custom-sync-mod", Some("External/Online")),
            ModCategory::ExternalOnline
        );
    }

    #[test]
    fn detects_vulkanmod_on_hashed_artifact_entries_and_opengl_conflicts() {
        let vk = ModEntry {
            id: "artifact:9a8b7c6d5e".to_string(),
            name: "VulkanMod".to_string(),
            file_name: "VulkanMod_1.21.1-0.5.0.jar".to_string(),
            enabled: true,
            category: ModCategory::CorePerformance,
            pinned_for_benchmark: false,
            is_external: true,
            provided_mod_ids: vec!["vulkanmod".to_string()],
            required_dependencies: Vec::new(),
        };
        assert!(is_vulkanmod_entry(&vk));
        assert!(!conflicts_with_vulkanmod(&vk));

        let sodium = ModEntry {
            id: "artifact:1122334455".to_string(),
            name: "Sodium".to_string(),
            file_name: "sodium-fabric-0.6.5.jar".to_string(),
            enabled: true,
            category: ModCategory::CorePerformance,
            pinned_for_benchmark: false,
            is_external: false,
            provided_mod_ids: vec!["sodium".to_string()],
            required_dependencies: Vec::new(),
        };
        assert!(!is_vulkanmod_entry(&sodium));
        assert!(conflicts_with_vulkanmod(&sodium));
    }
}
