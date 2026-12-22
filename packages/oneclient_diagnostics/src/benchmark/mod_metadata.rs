#![allow(deprecated)]

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use async_zip::base::read::seek::ZipFileReader;
use futures_lite::AsyncReadExt as _;
use serde::{Deserialize, Serialize};

use super::categories::ModEntry;

const FABRIC_MANIFEST: &str = "fabric.mod.json";
const QUILT_MANIFEST: &str = "quilt.mod.json";
const NEOFORGE_MANIFEST: &str = "META-INF/neoforge.mods.toml";
const FORGE_MANIFEST: &str = "META-INF/mods.toml";
const LEGACY_FORGE_MANIFEST: &str = "mcmod.info";
const NESTED_JAR_PREFIXES: [&str; 2] = ["META-INF/jars/", "META-INF/jarjar/"];
const MAX_NESTED_DEPTH: usize = 4;
const MAX_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_NESTED_JAR_BYTES: u64 = 128 * 1024 * 1024;

/// Loader and platform IDs satisfied by the launcher/JVM/Minecraft itself rather than a mod JAR.
pub const IMPLICIT_MOD_IDS: &[&str] = &[
    "java",
    "minecraft",
    "fabricloader",
    "fabric-loader",
    "quilt_loader",
    "quilt-loader",
    "neoforge",
    "forge",
    "fml",
    "javafml",
    "lowcodefml",
    "language-java",
    "mixinextras",
    "mcp",
];

#[must_use]
pub fn is_implicit_mod_dependency(mod_id: &str) -> bool {
    let normalized = normalize_mod_id(mod_id);
    normalized.is_empty() || IMPLICIT_MOD_IDS.contains(&normalized.as_str())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedModMetadata {
    pub primary_id: Option<String>,
    pub display_name: Option<String>,
    pub provided_mod_ids: Vec<String>,
    pub required_dependencies: Vec<String>,
}

#[must_use]
pub fn normalize_mod_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

type JarCacheKey = (PathBuf, u64, Option<SystemTime>);

fn mod_jar_cache() -> &'static Mutex<HashMap<JarCacheKey, Option<ParsedModMetadata>>> {
    static CACHE: OnceLock<Mutex<HashMap<JarCacheKey, Option<ParsedModMetadata>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Inspects a mod `.jar` file on disk and extracts provided mod IDs + required dependencies.
///
/// Results are cached in-memory keyed by `(path, byte_len, modified_timestamp)` so repeated
/// preflight/benchmark runs skip re-reading and decompressing ~150+ mod JARs.
#[must_use]
pub fn inspect_mod_jar(path: &Path) -> Option<ParsedModMetadata> {
    let meta = std::fs::metadata(path).ok()?;
    let cache_key: JarCacheKey = (path.to_path_buf(), meta.len(), meta.modified().ok());

    if let Ok(guard) = mod_jar_cache().lock()
        && let Some(cached) = guard.get(&cache_key)
    {
        return cached.clone();
    }

    let bytes = std::fs::read(path).ok()?;
    let parsed = inspect_mod_jar_bytes(&bytes);

    if let Ok(mut guard) = mod_jar_cache().lock() {
        if guard.len() >= 4096 {
            guard.clear();
        }
        guard.insert(cache_key, parsed.clone());
    }

    parsed
}

/// Inspects multiple optional mod `.jar` paths in parallel while preserving exact index order.
#[must_use]
pub fn inspect_mod_jars_parallel(paths: &[Option<PathBuf>]) -> Vec<Option<ParsedModMetadata>> {
    if paths.len() <= 4 {
        return paths
            .iter()
            .map(|p| p.as_deref().and_then(inspect_mod_jar))
            .collect();
    }

    let worker_count = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .clamp(1, 8)
        .min(paths.len());
    let chunk_size = paths.len().div_ceil(worker_count);
    let mut results: Vec<Option<ParsedModMetadata>> = vec![None; paths.len()];

    std::thread::scope(|scope| {
        for (in_chunk, out_chunk) in paths
            .chunks(chunk_size)
            .zip(results.chunks_mut(chunk_size))
        {
            scope.spawn(move || {
                for (slot_in, slot_out) in in_chunk.iter().zip(out_chunk.iter_mut()) {
                    *slot_out = slot_in.as_deref().and_then(inspect_mod_jar);
                }
            });
        }
    });

    results
}

/// Inspects raw `.jar` archive bytes and recursively extracts metadata from top-level and
/// JAR-in-JAR (`META-INF/jars/*.jar`, `META-INF/jarjar/*.jar`) manifests.
#[must_use]
pub fn inspect_mod_jar_bytes(bytes: &[u8]) -> Option<ParsedModMetadata> {
    futures_lite::future::block_on(inspect_jar_bytes_async(bytes, 0))
}

async fn inspect_jar_bytes_async(bytes: &[u8], depth: usize) -> Option<ParsedModMetadata> {
    let cursor = futures_lite::io::Cursor::new(bytes);
    let mut reader = ZipFileReader::new(cursor).await.ok()?;

    let mut manifest_indices: [Option<usize>; 5] = [None; 5];
    let mut nested_indices: Vec<usize> = Vec::new();

    for (idx, entry) in reader.file().entries().iter().enumerate() {
        let name_bytes = entry.filename().as_bytes();
        let Ok(name) = std::str::from_utf8(name_bytes) else {
            continue;
        };
        let normalized_name = name.trim_start_matches('/');
        if normalized_name == FABRIC_MANIFEST {
            manifest_indices[0] = Some(idx);
        } else if normalized_name == QUILT_MANIFEST {
            manifest_indices[1] = Some(idx);
        } else if normalized_name == NEOFORGE_MANIFEST {
            manifest_indices[2] = Some(idx);
        } else if normalized_name == FORGE_MANIFEST {
            manifest_indices[3] = Some(idx);
        } else if normalized_name == LEGACY_FORGE_MANIFEST {
            manifest_indices[4] = Some(idx);
        } else if depth < MAX_NESTED_DEPTH && is_nested_jar_path(normalized_name) {
            nested_indices.push(idx);
        }
    }

    let mut combined: Option<ParsedModMetadata> = None;
    for (slot, index_opt) in manifest_indices.into_iter().enumerate() {
        let Some(index) = index_opt else {
            continue;
        };
        let Some(entry_bytes) = read_zip_entry(&mut reader, index, MAX_ENTRY_BYTES).await else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&entry_bytes) else {
            continue;
        };
        let parsed = match slot {
            0 => parse_fabric_mod_json(text),
            1 => parse_quilt_mod_json(text),
            2 | 3 => parse_forge_mods_toml(text),
            4 => parse_legacy_mcmod_info(text),
            _ => None,
        };
        if parsed.is_some() {
            combined = parsed;
            break;
        }
    }

    if depth < MAX_NESTED_DEPTH && !nested_indices.is_empty() {
        let mut provided: BTreeSet<String> = combined
            .as_ref()
            .map(|m| m.provided_mod_ids.iter().cloned().collect())
            .unwrap_or_default();
        let mut required: BTreeSet<String> = combined
            .as_ref()
            .map(|m| m.required_dependencies.iter().cloned().collect())
            .unwrap_or_default();

        for idx in nested_indices {
            let Some(nested_bytes) = read_zip_entry(&mut reader, idx, MAX_NESTED_JAR_BYTES).await else {
                continue;
            };
            if let Some(nested_meta) = Box::pin(inspect_jar_bytes_async(&nested_bytes, depth + 1)).await {
                if combined.is_none() {
                    combined = Some(ParsedModMetadata::default());
                }
                provided.extend(nested_meta.provided_mod_ids);
                required.extend(nested_meta.required_dependencies);
            }
        }

        if let Some(meta) = &mut combined {
            meta.provided_mod_ids = provided.into_iter().collect();
            meta.required_dependencies = required
                .into_iter()
                .filter(|dep| !is_implicit_mod_dependency(dep) && !meta.provided_mod_ids.contains(dep))
                .collect();
        }
    }

    combined
}

fn is_nested_jar_path(path: &str) -> bool {
    path.ends_with(".jar") && NESTED_JAR_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
}

async fn read_zip_entry(
    reader: &mut ZipFileReader<futures_lite::io::Cursor<&[u8]>>,
    index: usize,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let declared = reader.file().entries().get(index)?.uncompressed_size();
    if declared > max_bytes {
        return None;
    }
    let entry_reader = reader.reader_without_entry(index).await.ok()?;
    let mut data = Vec::with_capacity(usize::try_from(declared).unwrap_or_default());
    entry_reader
        .take(max_bytes + 1)
        .read_to_end(&mut data)
        .await
        .ok()?;
    if data.len() as u64 > max_bytes {
        return None;
    }
    Some(data)
}

#[must_use]
pub fn parse_fabric_mod_json(text: &str) -> Option<ParsedModMetadata> {
    let json: serde_json::Value = parse_json_lenient(text)?;
    let primary_id = json.get("id").and_then(|v| v.as_str()).map(normalize_mod_id)?;
    if primary_id.is_empty() {
        return None;
    }

    let display_name = json
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut provided = BTreeSet::new();
    provided.insert(primary_id.clone());
    if let Some(arr) = json.get("provides").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.as_str().map(normalize_mod_id).filter(|s| !s.is_empty()) {
                provided.insert(id);
            }
        }
    }

    let mut required = BTreeSet::new();
    if let Some(depends) = json.get("depends").and_then(|v| v.as_object()) {
        for dep in depends.keys() {
            let norm = normalize_mod_id(dep);
            if !is_implicit_mod_dependency(&norm) && !provided.contains(&norm) {
                required.insert(norm);
            }
        }
    }

    Some(ParsedModMetadata {
        primary_id: Some(primary_id),
        display_name,
        provided_mod_ids: provided.into_iter().collect(),
        required_dependencies: required.into_iter().collect(),
    })
}

#[must_use]
pub fn parse_quilt_mod_json(text: &str) -> Option<ParsedModMetadata> {
    let json: serde_json::Value = parse_json_lenient(text)?;
    let loader = json.get("quilt_loader")?;
    let primary_id = loader.get("id").and_then(|v| v.as_str()).map(normalize_mod_id)?;
    if primary_id.is_empty() {
        return None;
    }

    let display_name = loader
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut provided = BTreeSet::new();
    provided.insert(primary_id.clone());
    if let Some(arr) = loader.get("provides").and_then(|v| v.as_array()) {
        for item in arr {
            let id_opt = item
                .as_str()
                .or_else(|| item.get("id").and_then(|v| v.as_str()))
                .map(normalize_mod_id)
                .filter(|s| !s.is_empty());
            if let Some(id) = id_opt {
                provided.insert(id);
            }
        }
    }

    let mut required = BTreeSet::new();
    if let Some(depends) = loader.get("depends").and_then(|v| v.as_array()) {
        for entry in depends {
            match entry {
                serde_json::Value::String(id) => {
                    let norm = normalize_mod_id(id);
                    if !is_implicit_mod_dependency(&norm) && !provided.contains(&norm) {
                        required.insert(norm);
                    }
                }
                serde_json::Value::Object(map) => {
                    let optional = map.get("optional").and_then(|v| v.as_bool()) == Some(true);
                    if optional {
                        continue;
                    }
                    if let Some(id) = map.get("id").and_then(|v| v.as_str()) {
                        let norm = normalize_mod_id(id);
                        if !is_implicit_mod_dependency(&norm) && !provided.contains(&norm) {
                            required.insert(norm);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Some(ParsedModMetadata {
        primary_id: Some(primary_id),
        display_name,
        provided_mod_ids: provided.into_iter().collect(),
        required_dependencies: required.into_iter().collect(),
    })
}

#[must_use]
pub fn parse_forge_mods_toml(text: &str) -> Option<ParsedModMetadata> {
    let parsed: toml::Value = toml::from_str(text).ok()?;
    let mods = parsed.get("mods").and_then(|v| v.as_array())?;
    let first = mods.first()?;
    let primary_id = first
        .get("modId")
        .and_then(|v| v.as_str())
        .map(normalize_mod_id)
        .filter(|s| !s.is_empty())?;

    let display_name = first
        .get("displayName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut provided = BTreeSet::new();
    for entry in mods {
        if let Some(id) = entry
            .get("modId")
            .and_then(|v| v.as_str())
            .map(normalize_mod_id)
            .filter(|s| !s.is_empty())
        {
            provided.insert(id);
        }
    }

    let mut required = BTreeSet::new();
    if let Some(dep_table) = parsed.get("dependencies").and_then(|v| v.as_table()) {
        for dep_list in dep_table.values().filter_map(|v| v.as_array()) {
            for dep in dep_list {
                let Some(dep_id) = dep
                    .get("modId")
                    .and_then(|v| v.as_str())
                    .map(normalize_mod_id)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if is_implicit_mod_dependency(&dep_id) || provided.contains(&dep_id) {
                    continue;
                }

                // NeoForge uses `type = "required" | "optional" | "incompatible" | "discouraged"`;
                // Legacy Forge uses `mandatory = true | false` (defaults true when omitted).
                let is_required = match dep.get("type").and_then(|v| v.as_str()) {
                    Some(kind) => kind.trim().eq_ignore_ascii_case("required"),
                    None => dep.get("mandatory").and_then(|v| v.as_bool()) != Some(false),
                };

                if is_required {
                    required.insert(dep_id);
                }
            }
        }
    }

    Some(ParsedModMetadata {
        primary_id: Some(primary_id),
        display_name,
        provided_mod_ids: provided.into_iter().collect(),
        required_dependencies: required.into_iter().collect(),
    })
}

#[must_use]
pub fn parse_legacy_mcmod_info(text: &str) -> Option<ParsedModMetadata> {
    let json = parse_json_lenient(text)?;
    let mods = json
        .as_array()
        .or_else(|| json.get("modList").and_then(|v| v.as_array()))?;
    let first = mods.first()?;
    let primary_id = first
        .get("modid")
        .and_then(|v| v.as_str())
        .map(normalize_mod_id)
        .filter(|s| !s.is_empty())?;

    let display_name = first
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut provided = BTreeSet::new();
    for entry in mods {
        if let Some(id) = entry
            .get("modid")
            .and_then(|v| v.as_str())
            .map(normalize_mod_id)
            .filter(|s| !s.is_empty())
        {
            provided.insert(id);
        }
    }

    let mut required = BTreeSet::new();
    for entry in mods {
        if let Some(req_mods) = entry.get("requiredMods").and_then(|v| v.as_array()) {
            for spec in req_mods.iter().filter_map(|v| v.as_str()) {
                if let Some(dep_id) = parse_legacy_dep_spec(spec)
                    && !is_implicit_mod_dependency(&dep_id)
                    && !provided.contains(&dep_id)
                {
                    required.insert(dep_id);
                }
            }
        }

        if entry
            .get("useDependencyInformation")
            .and_then(|v| v.as_bool())
            == Some(true)
            && let Some(deps) = entry.get("dependencies").and_then(|v| v.as_array())
        {
            for spec in deps.iter().filter_map(|v| v.as_str()) {
                let trimmed = spec.trim();
                let lower = trimmed.to_ascii_lowercase();
                if (lower.starts_with("required-after:") || lower.starts_with("required-before:"))
                    && let Some(dep_id) = parse_legacy_dep_spec(trimmed)
                    && !is_implicit_mod_dependency(&dep_id)
                    && !provided.contains(&dep_id)
                {
                    required.insert(dep_id);
                }
            }
        }
    }

    Some(ParsedModMetadata {
        primary_id: Some(primary_id),
        display_name,
        provided_mod_ids: provided.into_iter().collect(),
        required_dependencies: required.into_iter().collect(),
    })
}

fn parse_legacy_dep_spec(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_order = if let Some((_, rhs)) = trimmed.split_once(':') {
        let prefix = &trimmed[..trimmed.len() - rhs.len() - 1];
        if matches!(
            prefix.trim().to_ascii_lowercase().as_str(),
            "required-after" | "required-before" | "after" | "before"
        ) {
            rhs
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let (id_part, _) = without_order.split_once('@').unwrap_or((without_order, ""));
    let normalized = normalize_mod_id(id_part);
    (!normalized.is_empty()).then_some(normalized)
}

fn parse_json_lenient(text: &str) -> Option<serde_json::Value> {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
        return Some(val);
    }
    // Some legacy mcmod.info and older fabric.mod.json files contain raw control chars inside strings.
    let sanitized: String = text
        .chars()
        .map(|ch| {
            if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    serde_json::from_str::<serde_json::Value>(&sanitized).ok()
}

/// Applies Fabric Loader's `config/fabric_loader_dependencies.json` overrides (`depends`,
/// `+depends`, `-depends`) onto discovered [`ModEntry`] dependency lists.
pub fn apply_fabric_dependency_overrides(mods: &mut [ModEntry], overrides_json: &str) {
    let Some(root) = parse_json_lenient(overrides_json) else {
        return;
    };
    let Some(overrides) = root.get("overrides").and_then(|v| v.as_object()) else {
        return;
    };

    for mod_entry in mods {
        let mut candidate_ids: Vec<String> = mod_entry.provided_mod_ids.clone();
        if let Some(fallback) = fallback_entry_mod_id(&mod_entry.id) {
            candidate_ids.push(fallback);
        }

        for candidate in candidate_ids {
            let Some(rule) = overrides.get(&candidate).and_then(|v| v.as_object()) else {
                continue;
            };

            let mut deps: BTreeSet<String> = mod_entry.required_dependencies.iter().cloned().collect();
            if let Some(replace_map) = rule.get("depends").and_then(|v| v.as_object()) {
                deps = replace_map
                    .keys()
                    .map(|k| normalize_mod_id(k))
                    .filter(|id| !is_implicit_mod_dependency(id))
                    .collect();
            }
            if let Some(add_map) = rule.get("+depends").and_then(|v| v.as_object()) {
                for dep in add_map.keys() {
                    let norm = normalize_mod_id(dep);
                    if !is_implicit_mod_dependency(&norm) {
                        deps.insert(norm);
                    }
                }
            }
            if let Some(remove_map) = rule.get("-depends").and_then(|v| v.as_object()) {
                for dep in remove_map.keys() {
                    let norm = normalize_mod_id(dep);
                    deps.remove(&norm);
                }
            }

            mod_entry.required_dependencies = deps
                .into_iter()
                .filter(|id| !mod_entry.provided_mod_ids.contains(id))
                .collect();
        }
    }
}

/// Computes the transitive closure of mods in `active_mods` required by `seed_enabled_ids`.
///
/// Returned IDs are `ModEntry::id` values (e.g. `artifact:<hash>` or `file:<name>` or `polydium`).
/// Any required dependency of a kept mod that is provided by another active mod (and its transitive
/// required dependencies) is added recursively so Safe Mode / category passes do not crash at boot.
#[must_use]
pub fn resolve_required_dependency_closure(
    active_mods: &[&ModEntry],
    seed_enabled_ids: &HashSet<String>,
) -> HashSet<String> {
    let mut entry_by_id: HashMap<&str, &ModEntry> = HashMap::new();
    let mut providers_by_mod_id: HashMap<String, Vec<(String, bool)>> = HashMap::new();

    for &entry in active_mods {
        entry_by_id.insert(entry.id.as_str(), entry);

        if entry.provided_mod_ids.is_empty() {
            if let Some(fallback) = fallback_entry_mod_id(&entry.id) {
                providers_by_mod_id
                    .entry(fallback)
                    .or_default()
                    .push((entry.id.clone(), true));
            }
        } else {
            for (idx, provided_id) in entry.provided_mod_ids.iter().enumerate() {
                let norm = normalize_mod_id(provided_id);
                if !norm.is_empty() {
                    providers_by_mod_id
                        .entry(norm)
                        .or_default()
                        .push((entry.id.clone(), idx == 0));
                }
            }
        }
    }

    for list in providers_by_mod_id.values_mut() {
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }

    let mut kept: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut provided_so_far: HashSet<String> = HashSet::new();

    for &entry in active_mods {
        if seed_enabled_ids.contains(&entry.id) && kept.insert(entry.id.clone()) {
            queue.push_back(entry.id.clone());
            record_provided(&mut provided_so_far, entry);
        }
    }

    while let Some(entry_id) = queue.pop_front() {
        let Some(&entry) = entry_by_id.get(entry_id.as_str()) else {
            continue;
        };
        for dep in &entry.required_dependencies {
            let dep_norm = normalize_mod_id(dep);
            if is_implicit_mod_dependency(&dep_norm) || provided_so_far.contains(&dep_norm) {
                continue;
            }
            let Some(candidates) = providers_by_mod_id.get(&dep_norm) else {
                continue;
            };
            if let Some((chosen_id, _)) = candidates.first()
                && kept.insert(chosen_id.clone())
            {
                queue.push_back(chosen_id.clone());
                if let Some(&chosen_entry) = entry_by_id.get(chosen_id.as_str()) {
                    record_provided(&mut provided_so_far, chosen_entry);
                }
            }
        }
    }

    kept
}

fn record_provided(set: &mut HashSet<String>, entry: &ModEntry) {
    if entry.provided_mod_ids.is_empty() {
        if let Some(fallback) = fallback_entry_mod_id(&entry.id) {
            set.insert(fallback);
        }
    } else {
        for provided in &entry.provided_mod_ids {
            let norm = normalize_mod_id(provided);
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
    }
}

fn fallback_entry_mod_id(entry_id: &str) -> Option<String> {
    if entry_id.starts_with("artifact:") {
        return None;
    }
    let trimmed = entry_id.strip_prefix("file:").unwrap_or(entry_id);
    let stem = trimmed
        .trim_end_matches(".disabled")
        .trim_end_matches(".jar");
    let norm = normalize_mod_id(stem);
    (!norm.is_empty()).then_some(norm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmark::ModCategory;

    /// Builds an uncompressed (stored) PKZIP archive in memory for testing `inspect_mod_jar_bytes`.
    fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }

        let mut out = Vec::new();
        let mut central = Vec::new();

        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let offset = out.len() as u32;
            let crc = crc32(data);
            let size = data.len() as u32;

            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method 0 = stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            // Central directory header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // stored
            central.extend_from_slice(&0u16.to_le_bytes()); // mod time
            central.extend_from_slice(&0u16.to_le_bytes()); // mod date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);

        // End of central directory
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn make_entry(
        entry_id: &str,
        mod_id: &str,
        category: ModCategory,
        pinned: bool,
        deps: &[&str],
    ) -> ModEntry {
        ModEntry {
            id: entry_id.to_string(),
            name: mod_id.to_string(),
            file_name: format!("{mod_id}.jar"),
            enabled: true,
            category,
            pinned_for_benchmark: pinned,
            is_external: category == ModCategory::ExternalOnline,
            provided_mod_ids: vec![mod_id.to_string()],
            required_dependencies: deps.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn resolves_polydium_and_oneconfig_dependencies_recursively_in_safe_mode() {
        let polydium = make_entry(
            "artifact:polydium",
            "polydium",
            ModCategory::CorePerformance,
            false,
            &["fabric-language-kotlin", "fabric-api"],
        );
        let oneconfig = make_entry(
            "artifact:oneconfig",
            "oneconfig",
            ModCategory::Uncategorized,
            true,
            &["fabric-language-kotlin", "polycompose"],
        );
        let polycompose = make_entry(
            "artifact:polycompose",
            "polycompose",
            ModCategory::Uncategorized,
            false,
            &["fabric-language-kotlin", "kotlin-stdlib-helper"],
        );
        let flk = make_entry(
            "artifact:flk",
            "fabric-language-kotlin",
            ModCategory::Uncategorized,
            false,
            &["kotlin-stdlib-helper"],
        );
        let kotlin_helper = make_entry(
            "artifact:kh",
            "kotlin-stdlib-helper",
            ModCategory::Uncategorized,
            false,
            &[],
        );
        let fabric_api = make_entry(
            "artifact:fapi",
            "fabric-api",
            ModCategory::CorePerformance,
            true,
            &[],
        );
        let zoomify = make_entry(
            "artifact:zoomify",
            "zoomify",
            ModCategory::Qol,
            false,
            &["yet_another_config_lib_v3"],
        );
        let yacl = make_entry(
            "artifact:yacl",
            "yet_another_config_lib_v3",
            ModCategory::Uncategorized,
            false,
            &[],
        );
        let essential = make_entry(
            "artifact:essential",
            "essential",
            ModCategory::ExternalOnline,
            false,
            &["essential_helper"],
        );
        let essential_helper = make_entry(
            "artifact:ess_helper",
            "essential_helper",
            ModCategory::Uncategorized,
            false,
            &[],
        );

        let all = [
            &polydium,
            &oneconfig,
            &polycompose,
            &flk,
            &kotlin_helper,
            &fabric_api,
            &zoomify,
            &yacl,
            &essential,
            &essential_helper,
        ];

        let seeds: HashSet<String> = all
            .iter()
            .filter(|m| m.category == ModCategory::CorePerformance || m.pinned_for_benchmark)
            .map(|m| m.id.clone())
            .collect();

        let kept = resolve_required_dependency_closure(&all, &seeds);

        // Kept core + pinned + transitive dependencies
        assert!(kept.contains("artifact:polydium"));
        assert!(kept.contains("artifact:oneconfig"));
        assert!(kept.contains("artifact:polycompose"));
        assert!(kept.contains("artifact:flk"));
        assert!(kept.contains("artifact:kh"));
        assert!(kept.contains("artifact:fapi"));

        // Non-core mods & unshared dependencies remain disabled in Safe Mode
        assert!(!kept.contains("artifact:zoomify"));
        assert!(!kept.contains("artifact:yacl"));
        assert!(!kept.contains("artifact:essential"));
        assert!(!kept.contains("artifact:ess_helper"));
    }

    #[test]
    fn inspects_fabric_jar_with_nested_jij_and_forge_manifests() {
        let nested_jar = build_test_zip(&[(
            "fabric.mod.json",
            br#"{"id":"bundled_lib","depends":{"external-kotlin":">=1.0","java":">=21"}}"#,
        )]);
        let outer_fabric_jar = build_test_zip(&[
            (
                "fabric.mod.json",
                br#"{
                  "id": "OneConfig",
                  "name": "OneConfig",
                  "provides": ["oneconfig-api"],
                  "depends": {
                    "fabricloader": ">=0.16.0",
                    "minecraft": "~26.3",
                    "fabric-language-kotlin": ">=1.14.4",
                    "polycompose": ">=3.1.2",
                    "bundled_lib": "*"
                  },
                  "recommends": { "optional_mod": "*" }
                }"#,
            ),
            ("META-INF/jars/bundled_lib-1.0.jar", &nested_jar),
        ]);

        let parsed = inspect_mod_jar_bytes(&outer_fabric_jar).expect("parse fabric jar");
        assert_eq!(parsed.primary_id.as_deref(), Some("oneconfig"));
        assert_eq!(parsed.display_name.as_deref(), Some("OneConfig"));
        assert!(parsed.provided_mod_ids.contains(&"oneconfig-api".to_string()));
        assert!(parsed.provided_mod_ids.contains(&"bundled_lib".to_string()));
        // Internal JiJ dependency satisfied by `bundled_lib`, external deps kept, implicit skipped
        assert!(!parsed.required_dependencies.contains(&"bundled_lib".to_string()));
        assert!(!parsed.required_dependencies.contains(&"minecraft".to_string()));
        assert!(!parsed.required_dependencies.contains(&"optional_mod".to_string()));
        assert!(parsed
            .required_dependencies
            .contains(&"fabric-language-kotlin".to_string()));
        assert!(parsed.required_dependencies.contains(&"polycompose".to_string()));
        assert!(parsed.required_dependencies.contains(&"external-kotlin".to_string()));

        // NeoForge + Forge mods.toml
        let neoforge_jar = build_test_zip(&[(
            "META-INF/neoforge.mods.toml",
            br#"
            [[mods]]
            modId="sodium"
            displayName="Sodium"

            [[dependencies.sodium]]
            modId="neoforge"
            type="required"

            [[dependencies.sodium]]
            modId="cloth_config"
            type="required"

            [[dependencies.sodium]]
            modId="iris"
            type="optional"
            "#,
        )]);
        let nf = inspect_mod_jar_bytes(&neoforge_jar).expect("parse neoforge jar");
        assert_eq!(nf.primary_id.as_deref(), Some("sodium"));
        assert_eq!(nf.required_dependencies, vec!["cloth_config".to_string()]);

        // Legacy Forge mcmod.info
        let legacy_jar = build_test_zip(&[(
            "mcmod.info",
            br#"[{
              "modid": "polyperf",
              "name": "PolyPerf",
              "useDependencyInformation": true,
              "requiredMods": ["Forge@[11.15.1,)", "oneconfig@[0.2,)"],
              "dependencies": ["after:optifine", "required-after:patcher@[1.0,)"]
            }]"#,
        )]);
        let legacy = inspect_mod_jar_bytes(&legacy_jar).expect("parse mcmod.info");
        assert_eq!(legacy.primary_id.as_deref(), Some("polyperf"));
        assert_eq!(
            legacy.required_dependencies,
            vec!["oneconfig".to_string(), "patcher".to_string()]
        );
    }

    #[test]
    fn reads_nested_jars_larger_than_a_metadata_entry() {
        let padding = vec![0u8; MAX_ENTRY_BYTES as usize + 1];
        let nested = build_test_zip(&[
            ("fabric.mod.json", br#"{"id":"polydium"}"#),
            ("padding.bin", &padding),
        ]);
        let outer = build_test_zip(&[
            ("fabric.mod.json", br#"{"id":"polyplus"}"#),
            ("META-INF/jars/polydium.jar", &nested),
        ]);

        let meta = inspect_mod_jar_bytes(&outer).expect("metadata");
        assert!(meta.provided_mod_ids.contains(&"polydium".to_string()));
    }

    #[test]
    fn applies_fabric_loader_dependency_overrides() {
        let mut mods = vec![make_entry(
            "artifact:entityculling",
            "entityculling",
            ModCategory::CorePerformance,
            false,
            &["old_dep"],
        )];

        let overrides = r#"{
          "version": 1,
          "overrides": {
            "entityculling": {
              "+depends": { "added_dep": "*" },
              "-depends": { "old_dep": "*" }
            }
          }
        }"#;

        apply_fabric_dependency_overrides(&mut mods, overrides);
        assert_eq!(mods[0].required_dependencies, vec!["added_dep".to_string()]);
    }

    #[test]
    fn parallel_jar_inspection_preserves_order_and_caches_by_mtime_size() {
        let dir_id = format!(
            "oneclient_jar_cache_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let dir = std::env::temp_dir().join(dir_id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let jar_a = dir.join("mod_a.jar");
        let jar_b = dir.join("mod_b.jar");
        let jar_c = dir.join("mod_c.jar");
        let jar_d = dir.join("mod_d.jar");
        let jar_e = dir.join("mod_e.jar");

        let mk_fabric_jar = |mod_id: &str| {
            let json = format!(r#"{{"id":"{mod_id}","name":"{mod_id}"}}"#);
            build_test_zip(&[("fabric.mod.json", json.as_bytes())])
        };

        std::fs::write(&jar_a, mk_fabric_jar("alpha_mod")).unwrap();
        std::fs::write(&jar_b, mk_fabric_jar("beta_mod")).unwrap();
        std::fs::write(&jar_c, mk_fabric_jar("gamma_mod")).unwrap();
        std::fs::write(&jar_d, mk_fabric_jar("delta_mod")).unwrap();
        std::fs::write(&jar_e, mk_fabric_jar("epsilon_mod")).unwrap();

        let inputs = vec![
            Some(jar_a.clone()),
            None,
            Some(jar_b),
            Some(jar_c),
            Some(jar_d),
            Some(jar_e),
        ];
        let parsed = inspect_mod_jars_parallel(&inputs);
        assert_eq!(parsed.len(), 6);
        assert_eq!(
            parsed[0].as_ref().and_then(|m| m.primary_id.as_deref()),
            Some("alpha_mod")
        );
        assert!(parsed[1].is_none());
        assert_eq!(
            parsed[5].as_ref().and_then(|m| m.primary_id.as_deref()),
            Some("epsilon_mod")
        );

        // Overwrite jar_a with different length so cache invalidates cleanly.
        std::fs::write(&jar_a, mk_fabric_jar("alpha_mod_updated_longer_id")).unwrap();
        let refreshed = inspect_mod_jar(&jar_a).expect("re-parse updated jar");
        assert_eq!(
            refreshed.primary_id.as_deref(),
            Some("alpha_mod_updated_longer_id")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
