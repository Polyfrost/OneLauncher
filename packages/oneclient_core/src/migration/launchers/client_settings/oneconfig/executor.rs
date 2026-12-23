//! Test-only simulation of the in-game settings consumer.
use super::super::keys;
use super::*;
use crate::LauncherResult;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Merges `patch` over `base`, objects key by key
pub(super) fn merge(base: &mut Map<String, Value>, patch: &Map<String, Value>) {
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
pub(in super::super) async fn execute(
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
