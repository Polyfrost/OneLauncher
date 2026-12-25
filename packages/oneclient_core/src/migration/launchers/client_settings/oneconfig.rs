//! Writes settings profiles the way OneConfig (1.9) keeps them in a game
//! folder
//!
//! - `config/` is OneConfig's default profile, shown as "Default"; any other
//!   profile is a full stand-in for it at `profiles/<name>/`
//! - each HUD is its own file in `<profile>/huds/`, its `hudClass` naming
//!   the element; `hud-registry.json` lists the classes the profile already
//!   decided about, so OneConfig does not add their default copy back
//! - a mod's settings are `<profile>/<id>.json`; keys left out keep their
//!   values, so only the keys a mapping manages are merged in
//! - `oneconfig/profiles.json` names the active profile
//!
//! The import does not write these itself: it plans every change as a
//! [`FileOp`] and hands the plan to the game (see `handoff`), whose setup
//! shows the player their HUD coming in and carries the plan out there.
//! Only tests simulate the game applying that plan.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::model::{AutoTextMacro, SettingsProfile};
use super::mods;

pub(super) const DEFAULT_PROFILE: &str = "Default";

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ProfileFiles {
    pub huds: Vec<(String, Map<String, Value>)>,
    pub known_huds: BTreeSet<String>,
    pub configs: BTreeMap<String, Map<String, Value>>,
    pub toml: BTreeMap<String, Vec<(String, String)>>,
    /// Mods OneConfig switches through `disabled-mods`: `true` turns one off
    pub disabled_mods: BTreeMap<String, bool>,
    pub auto_text: Vec<AutoTextMacro>,
    /// VanillaHUD files moved off their vanilla spot; VanillaHUD puts any
    /// element not listed in the profile's `vanillahud-customized` back
    pub vanilla_moved: Vec<String>,
    /// Files outside OneConfig, read from `config/` whatever profile is
    /// active; only the active profile's are written
    pub global: Global,
}

/// What mods outside OneConfig read, and PolyPlus's first-run choices
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Global {
    pub json: BTreeMap<String, Map<String, Value>>,
    pub options: Vec<(String, String)>,
    pub markers: Vec<String>,
    /// Keys merged into the active profile's PolyPlus config, so its
    /// in-game setup starts from what the player had
    pub polyplus: Map<String, Value>,
}

/// VanillaHUD's last migration (its `SCHEMA_VERSION`); below it, a start
/// rewrites the profile's HUD files and takes their positions away
const VANILLAHUD_MIGRATION: &str = "18";

/// A OneConfig-safe folder name for a profile: no separators, no `$`, not
/// hidden, not empty
pub(super) fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | '$' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let cleaned = cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
    {
        return format!("_{cleaned}");
    }
    if cleaned.is_empty() {
        "Imported".to_string()
    } else {
        cleaned
    }
}

/// Profile names as they will be on disk: the source's default profile is
/// OneConfig's own, the others keep their names, made unique
pub(super) fn profile_names(profiles: &[SettingsProfile]) -> Vec<String> {
    let mut taken: BTreeSet<String> = BTreeSet::new();
    taken.insert(DEFAULT_PROFILE.to_lowercase());
    let mut out = Vec::with_capacity(profiles.len());
    let mut default_used = false;
    for profile in profiles {
        if !default_used && profile.is_default {
            default_used = true;
            out.push(DEFAULT_PROFILE.to_string());
            continue;
        }
        let base = folder_name(&profile.name);
        let mut name = base.clone();
        let mut n = 2;
        while taken.contains(&name.to_lowercase()) {
            name = format!("{base} ({n})");
            n += 1;
        }
        taken.insert(name.to_lowercase());
        out.push(name);
    }
    out
}

/// One change to a game folder, small enough for both this launcher and the
/// game itself to carry out the same way. Paths are relative to the game
/// folder, `/`-separated
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum FileOp {
    /// Deletes the HUD files in `dir` whose `hudClass` is one of `classes`,
    /// except the files named in `keep`
    RemoveHuds {
        dir: String,
        classes: Vec<String>,
        keep: Vec<String>,
    },
    WriteJson {
        path: String,
        value: Map<String, Value>,
    },
    /// Merges `value` into the JSON object in the file, nested objects key
    /// by key unless the incoming one has a `class` key (a whole value)
    MergeJson {
        path: String,
        value: Map<String, Value>,
    },
    /// Sets `key<sep>value` lines, keeping every other line; a line is the
    /// key's when the text before `sep.trim()` is the key
    SetLines {
        path: String,
        sep: String,
        pairs: Vec<(String, String)>,
    },
    /// A file of one entry per line: adds and removes entries, written
    /// sorted
    EditLineSet {
        path: String,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Adds `values` to the string array `key` of the JSON object in the
    /// file; `defaults` fills in keys the object lacks
    AddToJsonArray {
        path: String,
        key: String,
        values: Vec<String>,
        defaults: Map<String, Value>,
    },
    CreateFile {
        path: String,
        text: String,
    },
    /// Adds `macros` to AutoText's in the file and turns AutoText on. Keys
    /// are names: whoever carries it out turns them into the key codes of
    /// the game it runs in, which differ between versions
    AutoText {
        path: String,
        macros: Vec<AutoTextMacro>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedProfile {
    /// The OneConfig profile name; [`DEFAULT_PROFILE`] is `config/`
    pub name: String,
    pub source_name: String,
    pub dir: String,
    pub is_default: bool,
    pub active: bool,
    pub huds: usize,
    pub ops: Vec<FileOp>,
    /// Game-wide settings and PolyPlus choices used when this profile opens first
    #[serde(default)]
    pub opening_ops: Vec<FileOp>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPlan {
    pub profiles: Vec<PlannedProfile>,
    pub global: Vec<FileOp>,
    pub active: String,
    pub unmatched: Vec<String>,
}

fn profile_dir(name: &str) -> String {
    if name == DEFAULT_PROFILE {
        "config".to_string()
    } else {
        format!("profiles/{name}")
    }
}

/// Lays one profile's files down. HUDs of the classes this import manages
/// that are already there go first, so nothing shows twice
fn profile_ops(dir: &str, files: &ProfileFiles) -> Vec<FileOp> {
    let keep: Vec<String> = files
        .huds
        .iter()
        .filter(|(name, _)| mods::is_fixed_hud_file(name))
        .map(|(name, _)| name.clone())
        .collect();
    let mut ops = vec![FileOp::RemoveHuds {
        dir: format!("{dir}/huds"),
        classes: mods::replaceable_hud_classes(),
        keep,
    }];
    for (name, hud) in &files.huds {
        let path = format!("{dir}/huds/{name}");
        ops.push(if mods::is_fixed_hud_file(name) {
            FileOp::MergeJson {
                path,
                value: hud.clone(),
            }
        } else {
            FileOp::WriteJson {
                path,
                value: hud.clone(),
            }
        });
    }
    let mut defaults = Map::new();
    defaults.insert("knownGroups".into(), Value::Array(Vec::new()));
    ops.push(FileOp::AddToJsonArray {
        path: format!("{dir}/hud-registry.json"),
        key: "knownHuds".into(),
        values: files.known_huds.iter().cloned().collect(),
        defaults,
    });
    for (file, patch) in &files.configs {
        ops.push(FileOp::MergeJson {
            path: format!("{dir}/{file}"),
            value: patch.clone(),
        });
    }
    for (file, pairs) in &files.toml {
        ops.push(FileOp::SetLines {
            path: format!("{dir}/{file}"),
            sep: " = ".into(),
            pairs: pairs.clone(),
        });
    }
    // VanillaHUD keeps both per profile folder. Without its migration mark
    // it treats the files above as old ones and takes their positions away
    let vanilla_written = files
        .huds
        .iter()
        .any(|(name, _)| mods::is_fixed_hud_file(name))
        || files
            .configs
            .keys()
            .any(|file| file.starts_with("huds/vanillahud-"));
    if vanilla_written {
        ops.push(FileOp::CreateFile {
            path: format!("{dir}/vanillahud-migration"),
            text: VANILLAHUD_MIGRATION.into(),
        });
    }
    if !files.vanilla_moved.is_empty() {
        ops.push(FileOp::EditLineSet {
            path: format!("{dir}/vanillahud-customized"),
            add: files.vanilla_moved.clone(),
            remove: Vec::new(),
        });
    }
    if !files.auto_text.is_empty() {
        ops.push(FileOp::AutoText {
            path: format!("{dir}/autotext.json"),
            macros: files.auto_text.clone(),
        });
    }
    if !files.disabled_mods.is_empty() {
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for (id, disabled) in &files.disabled_mods {
            if *disabled {
                add.push(id.clone());
            } else {
                remove.push(id.clone());
            }
        }
        ops.push(FileOp::EditLineSet {
            path: format!("{dir}/disabled-mods"),
            add,
            remove,
        });
    }
    ops
}

/// What only one profile can say: files outside OneConfig, and PolyPlus's
/// first-run choices in the profile that opens first
fn opening_ops(dir: &str, global: &Global) -> Vec<FileOp> {
    let mut ops = Vec::new();
    for (file, patch) in &global.json {
        ops.push(FileOp::MergeJson {
            path: format!("config/{file}"),
            value: patch.clone(),
        });
    }
    if !global.options.is_empty() {
        ops.push(FileOp::SetLines {
            path: "options.txt".into(),
            sep: ":".into(),
            pairs: global.options.clone(),
        });
    }
    for marker in &global.markers {
        ops.push(FileOp::CreateFile {
            path: format!("config/{marker}"),
            text: String::new(),
        });
    }
    if !global.polyplus.is_empty() {
        ops.push(FileOp::MergeJson {
            path: format!("{dir}/polyplus.json"),
            value: global.polyplus.clone(),
        });
    }
    ops
}

/// Every change bringing `profiles` over makes; the source's active profile
/// becomes the one that opens first
pub(super) fn plan(profiles: &[SettingsProfile], mc_version: &str) -> SettingsPlan {
    if profiles.is_empty() {
        return SettingsPlan::default();
    }
    let names = profile_names(profiles);
    let active_index = profiles.iter().position(|p| p.active).unwrap_or(0);
    let mut plan = SettingsPlan {
        active: names[active_index].clone(),
        ..SettingsPlan::default()
    };
    let legacy = mc_version == super::LEGACY_VERSION;
    for (i, (profile, name)) in profiles.iter().zip(&names).enumerate() {
        let dir = profile_dir(name);
        let mut files = mods::render(profile, legacy);
        if dir == "config" && !legacy {
            // Modern Zoomify owns this path globally. On 1.8.9 it belongs
            // to the Default profile's PolyZoom settings.
            files.configs.remove("zoomify.json");
        }
        plan.profiles.push(PlannedProfile {
            name: name.clone(),
            source_name: profile.name.clone(),
            is_default: name == DEFAULT_PROFILE,
            active: i == active_index,
            huds: files
                .huds
                .iter()
                .filter(|(_, hud)| hud.get("hidden") != Some(&Value::Bool(true)))
                .count(),
            ops: profile_ops(&dir, &files),
            opening_ops: opening_ops(&dir, &files.global),
            dir,
        });
    }
    let mut unmatched: Vec<String> = profiles
        .iter()
        .flat_map(|p| p.unmatched.iter().cloned())
        .collect();
    unmatched.sort_by_key(|name| name.to_lowercase());
    unmatched.dedup();
    plan.unmatched = unmatched;
    plan
}
