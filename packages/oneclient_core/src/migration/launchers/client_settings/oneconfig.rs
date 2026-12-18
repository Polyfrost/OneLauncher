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
//! [`execute`] carries one out the same way, for tests and by hand.
//! Anything replaced is copied to `oneconfig/backup/client-import-<time>/`
//! first, so a run can be undone by hand

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::keys;
use super::model::{AutoTextMacro, SettingsProfile};
use super::mods;
use crate::LauncherResult;

/// The name OneConfig shows for `config/`
pub(super) const DEFAULT_PROFILE: &str = "Default";

/// What an import wrote, for the summary after setup
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedSettings {
    /// OneConfig profile names, the active one first
    pub profiles: Vec<String>,
    pub active: String,
    pub huds: usize,
    pub unmatched: Vec<String>,
    /// Where the files this run replaced were copied, if any were
    pub backup: Option<PathBuf>,
}

/// Every file one profile gets, relative to its folder
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ProfileFiles {
    /// `(file name in huds/, contents)`
    pub huds: Vec<(String, Map<String, Value>)>,
    /// HUD classes this profile decided about, shown or not
    pub known_huds: BTreeSet<String>,
    /// `<id>.json` → the keys to merge into it
    pub configs: BTreeMap<String, Map<String, Value>>,
    /// Mods OneConfig switches through `disabled-mods`: `true` turns one off
    pub disabled_mods: BTreeMap<String, bool>,
    /// AutoText's macros, added to the ones there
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
    /// `config/<file>` JSON merged in
    pub json: BTreeMap<String, Map<String, Value>>,
    /// `config/<file>` TOML lines (`key = value`) set
    pub toml: BTreeMap<String, Vec<(String, String)>>,
    /// `options.txt` lines (`key:value`) set
    pub options: Vec<(String, String)>,
    /// Empty files under `config/` whose presence tells a mod it was set up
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

/// Merges `patch` over `base`, objects key by key
fn merge(base: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        match (base.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming))
                if !incoming.contains_key("class") =>
            {
                merge(existing, incoming);
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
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
    /// Replaces the file with `value`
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
    /// Writes `text` unless the file is there
    CreateFile { path: String, text: String },
    /// Adds `macros` to AutoText's in the file and turns AutoText on. Keys
    /// are names: whoever carries it out turns them into the key codes of
    /// the game it runs in, which differ between versions
    AutoText {
        path: String,
        macros: Vec<AutoTextMacro>,
    },
}

/// Where one source profile lands and what lands there
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedProfile {
    /// The OneConfig profile name; [`DEFAULT_PROFILE`] is `config/`
    pub name: String,
    /// What the player called it in the other client
    pub source_name: String,
    /// The profile's folder
    pub dir: String,
    pub is_default: bool,
    pub active: bool,
    /// HUD elements shown
    pub huds: usize,
    pub ops: Vec<FileOp>,
    /// Game-wide settings and PolyPlus choices used when this profile opens first
    #[serde(default)]
    pub opening_ops: Vec<FileOp>,
}

/// Every change an import makes, before any is made
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPlan {
    pub profiles: Vec<PlannedProfile>,
    /// Settings shared by all profiles, such as copied game options
    pub global: Vec<FileOp>,
    /// The profile that opens first
    pub active: String,
    pub unmatched: Vec<String>,
}

impl SettingsPlan {
    /// What the plan brings, the way the summary after setup tells it
    pub fn summary(&self) -> AppliedSettings {
        let mut names: Vec<String> = self.profiles.iter().map(|p| p.name.clone()).collect();
        names.sort_by_key(|name| *name != self.active);
        names.dedup();
        AppliedSettings {
            profiles: names,
            active: self.active.clone(),
            huds: self
                .profiles
                .iter()
                .find(|p| p.active)
                .map_or(0, |p| p.huds),
            unmatched: self.unmatched.clone(),
            backup: None,
        }
    }
}

/// A profile's folder under the game folder, as a relative path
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
    for (file, pairs) in &global.toml {
        ops.push(FileOp::SetLines {
            path: format!("config/{file}"),
            sep: " = ".into(),
            pairs: pairs.clone(),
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

/// Carries out [`FileOp`]s on a game folder, copying anything it changes
/// aside first
struct Executor {
    game_dir: PathBuf,
    backup: PathBuf,
    backed_up: bool,
    /// Files this run already wrote, never worth a backup
    written: BTreeSet<PathBuf>,
}

impl Executor {
    async fn read_object(path: &Path) -> Option<Map<String, Value>> {
        let text = polyio::read_to_string(path).await.ok()?;
        match serde_json::from_str::<Value>(&text).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    /// A relative op path inside the game folder; `None` for one that would
    /// leave it
    fn resolve(&self, relative: &str) -> Option<PathBuf> {
        let mut path = self.game_dir.clone();
        for part in relative.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']) {
                return None;
            }
            path.push(part);
        }
        Some(path)
    }

    /// Copies `path` aside before it is changed
    async fn keep(&mut self, path: &Path) -> LauncherResult<()> {
        if !self.written.insert(path.to_path_buf()) || !path.is_file() {
            return Ok(());
        }
        let Ok(relative) = path.strip_prefix(&self.game_dir) else {
            return Ok(());
        };
        let target = self.backup.join(relative);
        if target.exists() {
            return Ok(());
        }
        if let Some(parent) = target.parent() {
            polyio::create_dir_all(parent).await?;
        }
        polyio::copy(path, &target).await?;
        self.backed_up = true;
        Ok(())
    }

    async fn write_text(&mut self, path: &Path, text: String) -> LauncherResult<()> {
        self.keep(path).await?;
        if let Some(parent) = path.parent() {
            polyio::create_dir_all(parent).await?;
        }
        polyio::write(path, text.into_bytes()).await?;
        Ok(())
    }

    async fn write_json(&mut self, path: &Path, value: &Map<String, Value>) -> LauncherResult<()> {
        let text = serde_json::to_string_pretty(value)?;
        self.write_text(path, text).await
    }

    async fn remove_huds(
        &mut self,
        dir: &Path,
        classes: &[String],
        keep: &[String],
    ) -> LauncherResult<()> {
        let Ok(mut entries) = polyio::read_dir(dir).await else {
            return Ok(());
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let file = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if keep.contains(&name) || !file.is_file() {
                continue;
            }
            let class = Self::read_object(&file).await.and_then(|map| {
                map.get("hudClass")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            if class.is_some_and(|class| classes.contains(&class)) {
                self.keep(&file).await?;
                polyio::remove_file(&file).await?;
            }
        }
        Ok(())
    }

    async fn run(&mut self, op: &FileOp) -> LauncherResult<()> {
        let relative = match op {
            FileOp::RemoveHuds { dir, .. } => dir,
            FileOp::WriteJson { path, .. }
            | FileOp::MergeJson { path, .. }
            | FileOp::SetLines { path, .. }
            | FileOp::EditLineSet { path, .. }
            | FileOp::AddToJsonArray { path, .. }
            | FileOp::CreateFile { path, .. }
            | FileOp::AutoText { path, .. } => path,
        };
        let Some(path) = self.resolve(relative) else {
            tracing::warn!(
                path = relative,
                "skipped a settings change outside the game folder"
            );
            return Ok(());
        };
        match op {
            FileOp::RemoveHuds { classes, keep, .. } => {
                self.remove_huds(&path, classes, keep).await?;
            }
            FileOp::WriteJson { value, .. } => self.write_json(&path, value).await?,
            FileOp::MergeJson { value, .. } => {
                let mut base = Self::read_object(&path).await.unwrap_or_default();
                let before = base.clone();
                merge(&mut base, value);
                if base != before || !path.is_file() {
                    self.write_json(&path, &base).await?;
                }
            }
            FileOp::SetLines { sep, pairs, .. } => {
                let text = polyio::read_to_string(&path).await.unwrap_or_default();
                let updated = set_lines(&text, sep, pairs);
                if updated != text {
                    self.write_text(&path, updated).await?;
                }
            }
            FileOp::EditLineSet { add, remove, .. } => {
                let text = polyio::read_to_string(&path).await.unwrap_or_default();
                let updated = edit_line_set(&text, add, remove);
                if updated != text {
                    self.write_text(&path, updated).await?;
                }
            }
            FileOp::AddToJsonArray {
                key,
                values,
                defaults,
                ..
            } => {
                let mut object = Self::read_object(&path).await.unwrap_or_default();
                let mut known: BTreeSet<String> = object
                    .get(key)
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let before = known.len();
                known.extend(values.iter().cloned());
                if known.len() != before || !path.is_file() {
                    object.insert(key.clone(), json!(known));
                    for (key, value) in defaults {
                        object.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                    self.write_json(&path, &object).await?;
                }
            }
            FileOp::CreateFile { text, .. } => {
                if !path.exists() {
                    self.write_text(&path, text.clone()).await?;
                }
            }
            FileOp::AutoText { macros, .. } => {
                let mut base = match Self::read_object(&path).await {
                    Some(base) => base,
                    None if !polyio::try_exists(&path).await? => Map::new(),
                    None => return Ok(()),
                };
                let before = base.clone();
                add_auto_text(&mut base, macros, keys::to_glfw);
                if base != before || !path.is_file() {
                    self.write_json(&path, &base).await?;
                }
            }
        }
        Ok(())
    }
}

/// AutoText's settings with `macros` added after the ones there, skipping
/// any whose text it already sends; `code` turns a key name into a key code
pub(super) fn add_auto_text(
    config: &mut Map<String, Value>,
    macros: &[AutoTextMacro],
    code: impl Fn(&str) -> Option<i64>,
) {
    let mut payload = match config.get("macrosJson") {
        None => Map::new(),
        Some(Value::String(raw)) if raw.trim().is_empty() => Map::new(),
        Some(Value::String(raw)) => {
            let Ok(Value::Object(payload)) = serde_json::from_str(raw) else {
                return;
            };
            if payload.get("version") != Some(&json!(1)) {
                return;
            }
            payload
        }
        _ => return,
    };
    let mut list = match payload.remove("macros") {
        Some(Value::Array(list)) => list,
        None => Vec::new(),
        _ => return,
    };
    let before = list.len();
    let mut next_id = 1;
    for m in macros {
        if list.len() >= 100 {
            break;
        }
        if list
            .iter()
            .any(|e| e.get("text").and_then(Value::as_str) == Some(m.text.as_str()))
        {
            continue;
        }
        let keys: Vec<i64> = m.key.as_deref().and_then(&code).into_iter().collect();
        let id = loop {
            let id = format!("imported-{next_id}");
            next_id += 1;
            if !list
                .iter()
                .any(|entry| entry.get("id").and_then(Value::as_str) == Some(&id))
            {
                break id;
            }
        };
        list.push(json!({
            "id": id,
            "text": m.text,
            "enabled": true,
            "delivery": "SEND",
            "binding": {"keys": keys, "mouseButtons": [], "modifiers": m.modifiers},
        }));
    }
    if list.len() == before {
        return;
    }
    payload.insert("version".into(), json!(1));
    payload.insert("macros".into(), Value::Array(list));
    config.insert("enabled".into(), Value::Bool(true));
    config.insert(
        "macrosJson".into(),
        Value::String(Value::Object(payload).to_string()),
    );
}

/// Replaces each `key<sep>...` line, appending keys not there yet
pub(super) fn set_lines(text: &str, sep: &str, pairs: &[(String, String)]) -> String {
    let key_sep = sep.trim();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    for (key, value) in pairs {
        let line = format!("{key}{sep}{value}");
        let existing = lines.iter_mut().find(|l| {
            l.split_once(key_sep)
                .is_some_and(|(k, _)| k.trim() == key.as_str())
        });
        match existing {
            Some(existing) => *existing = line,
            None => lines.push(line),
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// One entry per line, sorted, with `add` in and `remove` out
pub(super) fn edit_line_set(text: &str, add: &[String], remove: &[String]) -> String {
    let mut entries: BTreeSet<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    entries.extend(add.iter().cloned());
    for entry in remove {
        entries.remove(entry);
    }
    let mut out = entries.into_iter().collect::<Vec<_>>().join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Carries `plan` out in `game_dir` and makes its active profile OneConfig's
/// active one: what the game does with a handed-over plan, done here
pub(super) async fn execute(
    plan: &SettingsPlan,
    game_dir: &Path,
) -> LauncherResult<AppliedSettings> {
    if plan.profiles.is_empty() {
        return Ok(AppliedSettings::default());
    }
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let mut executor = Executor {
        game_dir: game_dir.to_path_buf(),
        backup: game_dir
            .join("oneconfig")
            .join("backup")
            .join(format!("client-import-{stamp}")),
        backed_up: false,
        written: BTreeSet::new(),
    };
    for op in plan
        .global
        .iter()
        .chain(plan.profiles.iter().flat_map(|p| &p.ops))
        .chain(
            plan.profiles
                .iter()
                .find(|p| p.name == plan.active)
                .into_iter()
                .flat_map(|p| &p.opening_ops),
        )
    {
        executor.run(op).await?;
    }

    let state_path = game_dir.join("oneconfig").join("profiles.json");
    let mut state = Executor::read_object(&state_path).await.unwrap_or_else(|| {
        let mut defaults = Map::new();
        defaults.insert("ownedProfileSubdirs".into(), json!(["huds"]));
        defaults.insert("profileIcons".into(), json!([]));
        defaults.insert("profileSpecificControls".into(), json!(true));
        defaults.insert("favoriteProfiles".into(), json!([]));
        defaults
    });
    state.insert(
        "activeProfile".into(),
        json!(if plan.active == DEFAULT_PROFILE {
            ""
        } else {
            plan.active.as_str()
        }),
    );
    executor.write_json(&state_path, &state).await?;

    let mut applied = plan.summary();
    applied.backup = executor.backed_up.then_some(executor.backup);
    tracing::info!(
        profiles = applied.profiles.len(),
        active = %applied.active,
        huds = applied.huds,
        "brought the client's HUD and mod settings over"
    );
    Ok(applied)
}

/// Writes every profile into `game_dir` and makes the source's active one
/// OneConfig's active profile
pub(super) async fn write(
    profiles: &[SettingsProfile],
    game_dir: &Path,
    mc_version: &str,
) -> LauncherResult<AppliedSettings> {
    execute(&plan(profiles, mc_version), game_dir).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::launchers::client_settings::model::Features;

    fn profile(name: &str, is_default: bool, active: bool) -> SettingsProfile {
        SettingsProfile {
            name: name.to_string(),
            is_default,
            active,
            huds: Vec::new(),
            features: Features::default(),
            unmatched: Vec::new(),
        }
    }

    #[test]
    fn folder_names_are_safe_for_oneconfig() {
        assert_eq!(folder_name("AUX."), "_AUX");
        assert_eq!(folder_name("com1.json"), "_com1.json");
        assert_eq!(folder_name("1.8"), "1.8");
        assert_eq!(folder_name("  Bed/Wars $ "), "Bed-Wars -");
        assert_eq!(folder_name(".hidden"), "hidden");
        assert_eq!(folder_name("   "), "Imported");
    }

    #[test]
    fn the_default_profile_is_oneconfigs_own_and_names_stay_unique() {
        let names = profile_names(&[
            profile("Default", true, false),
            profile("Hypixel", false, false),
            profile("default", false, false),
            profile("Hypixel", false, true),
        ]);
        assert_eq!(
            names,
            vec!["Default", "Hypixel", "default (2)", "Hypixel (2)"]
        );
    }

    #[test]
    fn flat_configs_change_only_the_lines_asked_for() {
        let toml = "heartBlink = true\nmultiplier = 1.0\n";
        let out = set_lines(
            toml,
            " = ",
            &[
                ("multiplier".into(), "0.0".into()),
                ("configVersion".into(), "1".into()),
            ],
        );
        assert_eq!(
            out,
            "heartBlink = true\nmultiplier = 0.0\nconfigVersion = 1\n"
        );

        let options = "version:3955\nkey_key.attack:key.mouse.left\n";
        let out = set_lines(options, ":", &[("toggleSprint".into(), "true".into())]);
        assert_eq!(
            out,
            "version:3955\nkey_key.attack:key.mouse.left\ntoggleSprint:true\n"
        );
        assert_eq!(set_lines("", ":", &[("a".into(), "b".into())]), "a:b\n");
    }

    #[test]
    fn auto_text_preserves_unknown_formats_and_allocates_only_free_slots() {
        let macros: Vec<_> = (0..101)
            .map(|n| AutoTextMacro {
                text: format!("/test{n}"),
                key: None,
                modifiers: 0,
            })
            .collect();
        for raw in [
            "invalid",
            r#"{"version":2,"macros":[]}"#,
            r#"{"version":1,"macros":false}"#,
        ] {
            let mut config = Map::from_iter([("macrosJson".into(), json!(raw))]);
            let before = config.clone();
            add_auto_text(&mut config, &macros, keys::to_glfw);
            assert_eq!(config, before);
        }
        let mut config = Map::new();
        add_auto_text(&mut config, &macros[..1], keys::to_glfw);
        add_auto_text(&mut config, &macros[1..], keys::to_glfw);
        let saved = config.clone();
        add_auto_text(&mut config, &macros, keys::to_glfw);
        assert_eq!(config, saved);
        let payload: Value = serde_json::from_str(config["macrosJson"].as_str().unwrap()).unwrap();
        let entries = payload["macros"].as_array().unwrap();
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0]["id"], "imported-1");
        assert_eq!(entries[1]["id"], "imported-2");
    }

    #[test]
    fn auto_text_adds_to_the_macros_there() {
        let existing =
            json!({"version": 1, "macros": [{"id": "mine", "text": "/l", "enabled": true}]});
        let mut config = Map::new();
        config.insert("macrosJson".into(), Value::String(existing.to_string()));
        let macros = vec![
            AutoTextMacro {
                text: "/l".into(),
                key: Some("key.keyboard.l".into()),
                modifiers: 0,
            },
            AutoTextMacro {
                text: "/unnick".into(),
                key: Some("key.keyboard.period".into()),
                modifiers: 1,
            },
            AutoTextMacro {
                text: "/withdraw".into(),
                key: None,
                modifiers: 0,
            },
        ];
        add_auto_text(&mut config, &macros, keys::to_glfw);
        assert_eq!(config["enabled"], Value::Bool(true));
        let payload: Value = serde_json::from_str(config["macrosJson"].as_str().unwrap()).unwrap();
        let list = payload["macros"].as_array().unwrap();
        assert_eq!(list.len(), 3, "the /l already there is not doubled");
        assert_eq!(list[0]["id"], "mine");
        assert_eq!(list[1]["text"], "/unnick");
        assert_eq!(list[1]["binding"]["keys"], json!([46]));
        assert_eq!(list[1]["binding"]["modifiers"], 1);
        assert_eq!(list[2]["binding"]["keys"], json!([]));
    }

    #[test]
    fn vanillahud_marks_go_in_each_profile_and_default_leaves_global_files_alone() {
        use crate::migration::launchers::client_settings::model::{
            Anchor, Hud, HudKind, Placement, TextStyle,
        };
        let board = Hud {
            kind: HudKind::Scoreboard {
                numbers: None,
                header_color: None,
            },
            shown: true,
            placement: Some(Placement::at(Anchor::CenterRight, 1.0, -5.0)),
            style: TextStyle::default(),
            fixed_scale: None,
        };
        let default = profile("Default", true, false);
        let mut main = profile("Main Latest", false, true);
        main.huds.push(board);
        let plan = plan(&[default, main], "26.2");
        let ops = &plan.profiles[1].ops;
        assert!(ops.contains(&FileOp::CreateFile {
            path: "profiles/Main Latest/vanillahud-migration".into(),
            text: "18".into(),
        }));
        assert!(ops.contains(&FileOp::EditLineSet {
            path: "profiles/Main Latest/vanillahud-customized".into(),
            add: vec!["vanillahud-scoreboard.json".into()],
            remove: Vec::new(),
        }));
        let paths = |ops: &[FileOp]| -> Vec<String> {
            ops.iter()
                .filter_map(|op| match op {
                    FileOp::MergeJson { path, .. } | FileOp::CreateFile { path, .. } => {
                        Some(path.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        assert!(!paths(&plan.global).iter().any(|p| p.contains("vanillahud")));
        let default_paths = paths(&plan.profiles[0].ops);
        assert!(!default_paths.contains(&"config/zoomify.json".to_string()));
        assert!(default_paths.contains(&"config/polysprint.json".to_string()));
        assert!(paths(&plan.profiles[1].opening_ops).contains(&"config/zoomify.json".to_string()));
    }

    #[test]
    fn legacy_default_keeps_its_own_polyzoom_settings() {
        let mut default = profile("Default", true, false);
        default.features.zoom = Some(false);
        default.features.zoom_scroll = Some(false);
        default.features.zoom_smooth = Some(true);
        let named = profile("Main", false, true);
        let plan = plan(&[default, named], "1.8.9");

        let zoom = FileOp::MergeJson {
            path: "config/zoomify.json".into(),
            value: json!({"modEnabled": false, "scrollZoom": false, "cinematicCamera": 100})
                .as_object()
                .unwrap()
                .clone(),
        };
        assert!(plan.profiles[0].ops.contains(&zoom));
        assert!(
            !plan.profiles.iter().flat_map(|p| &p.opening_ops).any(|op| {
                matches!(op, FileOp::MergeJson { path, .. } if path.ends_with("/zoomify.json"))
            })
        );
    }

    #[test]
    fn every_profile_carries_its_own_shared_mod_writes() {
        let mut default = profile("Default", true, false);
        default.features.item_physics = Some(false);
        let mut named = profile("Main", false, true);
        named.features.item_physics = Some(true);
        named.features.terrain_fog = Some(false);
        let plan = plan(&[default, named], "1.8.9");

        let shared = [
            "config/oitemphysic.json",
            "config/sodium-extra-options.json",
        ];
        assert!(!plan.global.iter().chain(plan.profiles.iter().flat_map(|p| &p.ops)).any(
            |op| matches!(op, FileOp::MergeJson { path, .. } if shared.contains(&path.as_str()))
        ));
        for (profile, enabled) in plan.profiles.iter().zip([false, true]) {
            assert!(profile.opening_ops.iter().any(|op| {
                matches!(
                    op,
                    FileOp::MergeJson { path, value }
                        if path == shared[0]
                            && value["options"]["ItemPhysicConfig"]["Toggle mod"] == enabled
                )
            }));
        }
        assert!(
            plan.profiles[1]
                .opening_ops
                .iter()
                .any(|op| { matches!(op, FileOp::MergeJson { path, .. } if path == shared[1]) })
        );
    }

    #[test]
    fn merging_keeps_keys_it_does_not_touch() {
        let mut base = json!({"a": 1, "nested": {"x": 1, "y": 2}, "color": {"class": "C", "value": [1, 2, 3, 4]}})
            .as_object()
            .unwrap()
            .clone();
        let patch =
            json!({"nested": {"y": 3}, "color": {"class": "C", "value": [9, 9, 9, 9]}, "b": true});
        merge(&mut base, patch.as_object().unwrap());
        assert_eq!(
            Value::Object(base),
            json!({"a": 1, "nested": {"x": 1, "y": 3}, "color": {"class": "C", "value": [9, 9, 9, 9]}, "b": true})
        );
    }
}
