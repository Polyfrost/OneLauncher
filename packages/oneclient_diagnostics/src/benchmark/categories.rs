use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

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
}

#[must_use]
pub fn is_benchmark_pinned_mod(name_or_id: &str) -> bool {
    let lower = normalize_mod_token(name_or_id);
    ["spark", "fabricapi", "quiltedfabricapi", "oneconfig"]
        .iter()
        .any(|token| lower.contains(token))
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
        "emi",
        "rei",
        "roughlyenoughitems",
        "jei",
        "minihud",
        "chatting",
        "huds",
        "keystrokes",
        "fpsdisplay",
        "betterf3",
    ];
    if HUD.iter().any(|k| token.contains(k)) {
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

    let mut mods = Vec::new();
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

        let id = stem.to_ascii_lowercase();
        let category = classify_mod(stem, None);
        let pinned_for_benchmark = is_benchmark_pinned_mod(stem);

        mods.push(ModEntry {
            id,
            name: stem.to_string(),
            file_name,
            enabled,
            category,
            pinned_for_benchmark,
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
}
