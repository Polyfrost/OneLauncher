#![allow(deprecated)]

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use async_zip::base::read::seek::ZipFileReader;
use directories::BaseDirs;
use futures_lite::AsyncReadExt as _;
use oneclient_common::domain::GameLoader;
use oneclient_common::version::parse_mc_version;
use serde::{Deserialize, Serialize};

pub const BENCHMARK_WORLD_FOLDER: &str = "oneclient_perf_benchmark";
pub const BENCHMARK_WORLD_SEED: i64 = 1_234_567_890;
pub const BENCHMARK_TEMP_MARKER: &str = ".oneclient_diag_temp";
pub const LEGACY_AUTOJOIN_CONFIG_FILE: &str = "oneclient_diag_autojoin.json";
pub const LEGACY_AUTOJOIN_JVM_PROP: &str = "oneclient.diag.autoJoinWorld";

/// Split `world_gen_settings.dat` (`SavedDataType("minecraft:world_gen_settings")`) was
/// introduced alongside the 26.1 world file-format overhaul (`DataVersion >= 4760`).
const SPLIT_WORLD_GEN_MIN_DATA_VERSION: i32 = 4760;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldVersionSpec {
    pub version_name: String,
    pub data_version: Option<i32>,
    pub series_id: String,
    pub is_snapshot: bool,
    pub uses_split_world_gen_saved_data: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoLoadStrategy {
    NativeQuickPlay {
        world_folder: String,
        game_args: Vec<String>,
    },
    LegacyAutoJoinMod {
        world_folder: String,
        loader: GameLoader,
        helper_jar_name: String,
        jvm_arg: String,
    },
    ManualFallback {
        world_folder: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoLoadRoute {
    pub mc_version: String,
    pub loader: GameLoader,
    pub supports_native_quick_play: bool,
    pub strategy: AutoLoadStrategy,
    pub summary: String,
}

impl fmt::Display for AutoLoadRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorldInjectionSource {
    CustomTemplate(PathBuf),
    ClonedExistingSave(PathBuf),
    SynthesizedMinimalFlat,
}

impl fmt::Display for WorldInjectionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CustomTemplate(path) => write!(f, "Static benchmark template ({})", path.display()),
            Self::ClonedExistingSave(path) => {
                write!(f, "Disposable copy of existing save ({})", path.display())
            }
            Self::SynthesizedMinimalFlat => {
                f.write_str("Generated deterministic Overworld benchmark world (seed 1234567890)")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectedWorld {
    pub world_dir: PathBuf,
    pub world_folder: String,
    pub source: WorldInjectionSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedLegacyAutoJoin {
    pub config_file: PathBuf,
    pub injected_jar: Option<PathBuf>,
    pub helper_jar_found: bool,
}

/// Returns `true` when the Minecraft version supports native `--quickPlaySingleplayer`
/// (introduced in 23w14a / 1.20 and carried forward into 1.21.x and 26.x releases).
#[must_use]
pub fn supports_native_quick_play(mc_version: &str) -> bool {
    let trimmed = mc_version.trim();
    if trimmed.is_empty() {
        return false;
    }

    if let Some((year, week)) = parse_weekly_snapshot(trimmed) {
        return year > 23 || (year == 23 && week >= 14);
    }

    let base = trimmed.split('-').next().unwrap_or(trimmed);
    if let Some(parsed) = parse_mc_version(base) {
        return parsed.major >= 20;
    }

    false
}

fn parse_weekly_snapshot(version: &str) -> Option<(u32, u32)> {
    let lower = version.to_ascii_lowercase();
    let (year_str, rest) = lower.split_once('w')?;
    if year_str.len() != 2 || !year_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let week_digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if week_digits.is_empty() {
        return None;
    }
    let year: u32 = year_str.parse().ok()?;
    let week: u32 = week_digits.parse().ok()?;
    Some((year, week))
}

#[must_use]
pub fn resolve_auto_load_route(
    mc_version: &str,
    loader: GameLoader,
    world_folder: &str,
) -> AutoLoadRoute {
    let native = supports_native_quick_play(mc_version);

    if native {
        let game_args = vec![
            "--quickPlaySingleplayer".to_string(),
            world_folder.to_string(),
        ];
        return AutoLoadRoute {
            mc_version: mc_version.to_string(),
            loader,
            supports_native_quick_play: true,
            strategy: AutoLoadStrategy::NativeQuickPlay {
                world_folder: world_folder.to_string(),
                game_args,
            },
            summary: format!(
                "Native Quick Play (--quickPlaySingleplayer {world_folder}) for MC {mc_version}"
            ),
        };
    }

    if loader.is_modded() {
        let bucket = legacy_version_bucket(mc_version);
        let helper_jar_name = format!(
            "oneclient-diag-autojoin-{}-{bucket}.jar",
            loader.get_format_name()
        );
        let jvm_arg = format!("-D{LEGACY_AUTOJOIN_JVM_PROP}={world_folder}");
        return AutoLoadRoute {
            mc_version: mc_version.to_string(),
            loader,
            supports_native_quick_play: false,
            strategy: AutoLoadStrategy::LegacyAutoJoinMod {
                world_folder: world_folder.to_string(),
                loader,
                helper_jar_name: helper_jar_name.clone(),
                jvm_arg,
            },
            summary: format!(
                "Legacy Auto-Join Hook ({loader} {mc_version} -> {helper_jar_name} + {LEGACY_AUTOJOIN_CONFIG_FILE})"
            ),
        };
    }

    AutoLoadRoute {
        mc_version: mc_version.to_string(),
        loader,
        supports_native_quick_play: false,
        strategy: AutoLoadStrategy::ManualFallback {
            world_folder: world_folder.to_string(),
            reason: format!(
                "Vanilla Minecraft {mc_version} predates --quickPlaySingleplayer and has no mod loader; select '{world_folder}' from Singleplayer."
            ),
        },
        summary: format!(
            "Manual World Select Fallback (Vanilla {mc_version} -> '{world_folder}')"
        ),
    }
}

fn legacy_version_bucket(mc_version: &str) -> String {
    let sanitized: String = mc_version
        .trim()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || ch == '.' { ch } else { '_' })
        .collect();
    if sanitized.is_empty() {
        "legacy".to_string()
    } else {
        sanitized
    }
}

#[must_use]
pub fn resolve_benchmark_world_template(explicit: Option<&Path>, mc_version: &str) -> Option<PathBuf> {
    if let Some(path) = explicit
        && path.is_dir()
    {
        return Some(path.to_path_buf());
    }

    if let Some(env_path) = std::env::var_os("ONECLIENT_BENCHMARK_WORLD_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        && env_path.is_dir()
    {
        return Some(env_path);
    }

    if let Some(base) = BaseDirs::new() {
        let diag_dir = base.data_dir().join("OneClient").join("diagnostics");
        let versioned = diag_dir.join(format!("benchmark_world_{}", legacy_version_bucket(mc_version)));
        if versioned.is_dir() {
            return Some(versioned);
        }
        let shared = diag_dir.join("benchmark_world");
        if shared.is_dir() {
            return Some(shared);
        }
    }

    None
}

pub fn inject_benchmark_world(
    game_dir: &Path,
    explicit_template: Option<&Path>,
    mc_version: &str,
) -> std::io::Result<InjectedWorld> {
    inject_benchmark_world_with_versions_dir(game_dir, explicit_template, mc_version, None)
}

/// Injects the disposable benchmark world into `<game_dir>/saves/oneclient_perf_benchmark`.
///
/// When `versions_dir` is provided, `version.json` inside the installed client `.jar` is probed
/// first to obtain the exact `world_version` / `DataVersion` (avoiding any "Create a backup before
/// upgrading this world?" screen). Otherwise a built-in table covering 1.7.10 through 26.x is used.
pub fn inject_benchmark_world_with_versions_dir(
    game_dir: &Path,
    explicit_template: Option<&Path>,
    mc_version: &str,
    versions_dir: Option<&Path>,
) -> std::io::Result<InjectedWorld> {
    let saves_dir = game_dir.join("saves");
    fs::create_dir_all(&saves_dir)?;

    let destination = saves_dir.join(BENCHMARK_WORLD_FOLDER);
    if destination.exists() {
        if !destination.join(BENCHMARK_TEMP_MARKER).is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("'{BENCHMARK_WORLD_FOLDER}' is one of your own saves, rename it to run diagnostics"),
            ));
        }
        fs::remove_dir_all(&destination)?;
    }
    // Written first so that an interrupted copy is still recognised as disposable.
    fs::create_dir_all(&destination)?;
    fs::write(destination.join(BENCHMARK_TEMP_MARKER), b"oneclient-diagnostics\n")?;

    let version_spec = resolve_world_version_spec(mc_version, versions_dir);

    let source = if let Some(template) = resolve_benchmark_world_template(explicit_template, mc_version) {
        copy_dir_recursive(&template, &destination)?;
        WorldInjectionSource::CustomTemplate(template)
    } else if let Some(existing_save) = find_reusable_save(&saves_dir, &version_spec) {
        copy_dir_recursive(&existing_save, &destination)?;
        WorldInjectionSource::ClonedExistingSave(existing_save)
    } else {
        let level_dat = synthesize_versioned_level_dat(&version_spec);
        fs::write(destination.join("level.dat"), level_dat)?;

        if version_spec.uses_split_world_gen_saved_data
            && let Some(data_version) = version_spec.data_version
        {
            let wg_dir = destination.join("data").join("minecraft");
            fs::create_dir_all(&wg_dir)?;
            let wg_bytes = synthesize_split_world_gen_settings_dat(data_version);
            fs::write(wg_dir.join("world_gen_settings.dat"), wg_bytes)?;
        }

        WorldInjectionSource::SynthesizedMinimalFlat
    };

    Ok(InjectedWorld {
        world_dir: destination,
        world_folder: BENCHMARK_WORLD_FOLDER.to_string(),
        source,
    })
}

pub fn cleanup_injected_world(injected: &InjectedWorld) -> std::io::Result<()> {
    if injected.world_dir.join(BENCHMARK_TEMP_MARKER).is_file() {
        fs::remove_dir_all(&injected.world_dir)?;
    }
    Ok(())
}

/// Removes the marker-guarded disposable benchmark save folder under `<game_dir>/saves/` if it exists.
pub fn force_remove_injected_world_dir(game_dir: &Path) -> std::io::Result<()> {
    let dest = game_dir.join("saves").join(BENCHMARK_WORLD_FOLDER);
    if dest.exists() && dest.join(BENCHMARK_TEMP_MARKER).is_file() {
        fs::remove_dir_all(&dest)?;
    }
    Ok(())
}

pub fn prepare_legacy_autojoin(
    game_dir: &Path,
    mods_dir: &Path,
    route: &AutoLoadRoute,
    pass_id: &str,
    sample_duration_secs: u32,
) -> std::io::Result<Option<PreparedLegacyAutoJoin>> {
    let AutoLoadStrategy::LegacyAutoJoinMod {
        world_folder,
        helper_jar_name,
        ..
    } = &route.strategy
    else {
        return Ok(None);
    };

    let config_dir = game_dir.join("config");
    fs::create_dir_all(&config_dir)?;
    let config_file = config_dir.join(LEGACY_AUTOJOIN_CONFIG_FILE);

    let config_json = serde_json::json!({
        "auto_join": true,
        "world_folder": world_folder,
        "pass_id": pass_id,
        "sample_duration_secs": sample_duration_secs,
        "jvm_property": LEGACY_AUTOJOIN_JVM_PROP,
    });
    fs::write(&config_file, serde_json::to_vec_pretty(&config_json)?)?;

    let mut injected_jar = None;
    let mut helper_jar_found = false;

    if let Some(source_jar) = resolve_legacy_autojoin_jar(helper_jar_name) {
        fs::create_dir_all(mods_dir)?;
        let dest_jar = mods_dir.join(helper_jar_name);
        fs::copy(&source_jar, &dest_jar)?;
        injected_jar = Some(dest_jar);
        helper_jar_found = true;
    }

    Ok(Some(PreparedLegacyAutoJoin {
        config_file,
        injected_jar,
        helper_jar_found,
    }))
}

pub fn cleanup_legacy_autojoin(prepared: &PreparedLegacyAutoJoin) {
    let _ = fs::remove_file(&prepared.config_file);
    if let Some(jar) = &prepared.injected_jar {
        let _ = fs::remove_file(jar);
    }
}

fn resolve_legacy_autojoin_jar(helper_jar_name: &str) -> Option<PathBuf> {
    if let Some(env_jar) = std::env::var_os("ONECLIENT_LEGACY_AUTOJOIN_JAR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        && env_jar.is_file()
    {
        return Some(env_jar);
    }

    let base = BaseDirs::new()?;
    let candidate = base
        .data_dir()
        .join("OneClient")
        .join("diagnostics")
        .join("autojoin")
        .join(helper_jar_name);
    candidate.is_file().then_some(candidate)
}

/// Resolves the [`WorldVersionSpec`] for `mc_version`, checking installed client JAR `version.json`
/// under `versions_dir` first and falling back to an offline Minecraft `DataVersion` lookup table.
#[must_use]
pub fn resolve_world_version_spec(
    mc_version: &str,
    versions_dir: Option<&Path>,
) -> WorldVersionSpec {
    if let Some(dir) = versions_dir
        && let Some(probed) = probe_versions_dir_world_version(dir, mc_version)
    {
        return probed;
    }
    lookup_builtin_world_version(mc_version)
}

/// Scans `versions_dir` for `<mc_version>/<mc_version>.jar` or `<mc_version>-*/*.jar` and reads
/// `version.json` from the client JAR to extract the exact `world_version` / `DataVersion`.
#[must_use]
pub fn probe_versions_dir_world_version(
    versions_dir: &Path,
    mc_version: &str,
) -> Option<WorldVersionSpec> {
    let clean = mc_version.trim();
    if clean.is_empty() {
        return None;
    }

    let exact_jar = versions_dir.join(clean).join(format!("{clean}.jar"));
    if exact_jar.is_file()
        && let Some(spec) = probe_client_jar_world_version(&exact_jar)
    {
        return Some(spec);
    }

    let prefix = format!("{clean}-");
    let Ok(entries) = fs::read_dir(versions_dir) else {
        return None;
    };
    let mut matching_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name == clean || name.starts_with(&prefix))
        })
        .collect();
    matching_dirs.sort();

    for dir in matching_dirs {
        let Some(folder_name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let jar = dir.join(format!("{folder_name}.jar"));
        if jar.is_file()
            && let Some(spec) = probe_client_jar_world_version(&jar)
        {
            return Some(spec);
        }
    }

    None
}

/// Reads `version.json` from an on-disk Minecraft client `.jar`.
#[must_use]
pub fn probe_client_jar_world_version(jar_path: &Path) -> Option<WorldVersionSpec> {
    let bytes = fs::read(jar_path).ok()?;
    probe_client_jar_bytes_world_version(&bytes)
}

/// Parses `version.json` inside raw Minecraft client `.jar` bytes.
#[must_use]
pub fn probe_client_jar_bytes_world_version(jar_bytes: &[u8]) -> Option<WorldVersionSpec> {
    futures_lite::future::block_on(async {
        let cursor = futures_lite::io::Cursor::new(jar_bytes);
        let mut reader = ZipFileReader::new(cursor).await.ok()?;
        let index = reader
            .file()
            .entries()
            .iter()
            .position(|entry| entry.filename().as_bytes() == b"version.json")?;
        let declared = reader.file().entries()[index].uncompressed_size();
        if declared > 1024 * 1024 {
            return None;
        }
        let entry_reader = reader.reader_without_entry(index).await.ok()?;
        let mut data = Vec::with_capacity(usize::try_from(declared).unwrap_or_default());
        entry_reader.take(1024 * 1024 + 1).read_to_end(&mut data).await.ok()?;
        let json: serde_json::Value = serde_json::from_slice(&data).ok()?;
        parse_version_json_spec(&json)
    })
}

fn parse_version_json_spec(json: &serde_json::Value) -> Option<WorldVersionSpec> {
    let data_version = json
        .get("world_version")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok());
    let version_name = json
        .get("name")
        .or_else(|| json.get("id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let series_id = json
        .get("series_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    let is_snapshot = json
        .get("stable")
        .and_then(|v| v.as_bool())
        .is_some_and(|stable| !stable);
    let parsed_major = parse_mc_version(&version_name).map_or(0, |v| v.major);
    let uses_split_world_gen_saved_data =
        data_version.is_some_and(|dv| dv >= SPLIT_WORLD_GEN_MIN_DATA_VERSION) || parsed_major >= 26;

    Some(WorldVersionSpec {
        version_name,
        data_version,
        series_id,
        is_snapshot,
        uses_split_world_gen_saved_data,
    })
}

fn lookup_builtin_world_version(mc_version: &str) -> WorldVersionSpec {
    let clean = mc_version.trim();
    let version_name = if clean.is_empty() {
        "1.21.11".to_string()
    } else {
        clean.to_string()
    };

    let base = clean.split('-').next().unwrap_or(clean);
    let mut parts = base.split('.').filter_map(|p| p.parse::<u32>().ok());
    let first = parts.next();
    let second = parts.next().unwrap_or(0);
    let third = parts.next().unwrap_or(0);

    let (data_version, split_world_gen) = match first {
        // Year-based versioning (26.1+, 27.x, ...)
        Some(year) if year >= 26 => {
            let dv = match (year, second, third) {
                (26, 1, 0) => 4788,
                (26, 1, p) => 4788 + i32::try_from(p).unwrap_or(0),
                (26, 2, p) => 4905 + i32::try_from(p).unwrap_or(0),
                (26, 3, p) => 5023 + i32::try_from(p).unwrap_or(0),
                (26, 4, p) => 5140 + i32::try_from(p).unwrap_or(0),
                _ => {
                    let year_offset = i32::try_from(year.saturating_sub(26)).unwrap_or(0);
                    let minor_offset = i32::try_from(second.saturating_sub(1)).unwrap_or(0);
                    4788 + year_offset * 480 + minor_offset * 117
                }
            };
            (Some(dv), true)
        }
        // 1.x releases
        Some(1) => {
            let dv = match (second, third) {
                (0..=8, _) => None,
                (9, 0) => Some(169),
                (9, 1..=2) => Some(176),
                (9, _) => Some(184),
                (10, _) => Some(512),
                (11, 0) => Some(819),
                (11, _) => Some(922),
                (12, 0) => Some(1139),
                (12, 1) => Some(1241),
                (12, _) => Some(1343),
                (13, 0) => Some(1519),
                (13, 1) => Some(1628),
                (13, _) => Some(1631),
                (14, 0..=2) => Some(1957),
                (14, 3) => Some(1968),
                (14, _) => Some(1976),
                (15, 0..=1) => Some(2225),
                (15, _) => Some(2230),
                (16, 0..=1) => Some(2567),
                (16, 2..=3) => Some(2578),
                (16, _) => Some(2586),
                (17, 0) => Some(2724),
                (17, _) => Some(2730),
                (18, 0..=1) => Some(2865),
                (18, _) => Some(2975),
                (19, 0..=2) => Some(3120),
                (19, 3) => Some(3218),
                (19, _) => Some(3337),
                (20, 0..=1) => Some(3465),
                (20, 2) => Some(3578),
                (20, 3..=4) => Some(3700),
                (20, _) => Some(3839),
                (21, 0..=1) => Some(3955),
                (21, 2..=3) => Some(4082),
                (21, 4) => Some(4189),
                (21, 5) => Some(4325),
                (21, 6) => Some(4435),
                (21, 7..=8) => Some(4440),
                (21, 9..=10) => Some(4556),
                (21, 11) => Some(4671),
                (21, extra) => Some(4671 + i32::try_from(extra.saturating_sub(11)).unwrap_or(0)),
                (minor, _) if minor >= 22 => Some(4671 + i32::try_from(minor - 21).unwrap_or(0) * 120),
                _ => Some(3465),
            };
            (dv, dv.is_some_and(|v| v >= SPLIT_WORLD_GEN_MIN_DATA_VERSION))
        }
        // Snapshot strings like `25w45a` or `24w14a`
        _ => {
            if let Some((year, week)) = parse_weekly_snapshot(clean) {
                let dv = match year {
                    0..=23 => 3465,
                    24 => 3700 + i32::try_from(week).unwrap_or(0) * 10,
                    25 => 4200 + i32::try_from(week).unwrap_or(0) * 10,
                    y => 4788 + i32::try_from(y.saturating_sub(26)).unwrap_or(0) * 480 + i32::try_from(week).unwrap_or(0) * 10,
                };
                (Some(dv), dv >= SPLIT_WORLD_GEN_MIN_DATA_VERSION)
            } else {
                (Some(3465), false)
            }
        }
    };

    WorldVersionSpec {
        version_name,
        data_version,
        series_id: "main".to_string(),
        is_snapshot: clean.to_ascii_lowercase().contains("snapshot")
            || clean.to_ascii_lowercase().contains("pre")
            || clean.to_ascii_lowercase().contains("rc")
            || parse_weekly_snapshot(clean).is_some(),
        uses_split_world_gen_saved_data: split_world_gen,
    }
}

fn find_reusable_save(saves_dir: &Path, spec: &WorldVersionSpec) -> Option<PathBuf> {
    // Modern Minecraft tracks mod/worldgen registries inside saves; cloning any existing save
    // risks triggering "Missing content detected!" in Pass 2 (Vanilla) or Pass 3 (Safe Mode).
    // Always synthesize a clean pure-vanilla flat world on modern versions.
    if spec.data_version.is_some() {
        return None;
    }

    let mut candidates: Vec<PathBuf> = fs::read_dir(saves_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path.file_name().and_then(|n| n.to_str()) != Some(BENCHMARK_WORLD_FOLDER)
                && path.join("level.dat").is_file()
                && !path.join(BENCHMARK_TEMP_MARKER).is_file()
        })
        .collect();
    candidates.sort();

    for candidate in candidates {
        let level_dat = candidate.join("level.dat");
        if read_level_dat_data_version(&level_dat).is_none() {
            return Some(candidate);
        }
    }

    None
}

/// Reads `Data.DataVersion` from uncompressed or gzip-stored `level.dat` bytes when present.
#[must_use]
pub fn read_level_dat_data_version(level_dat_path: &Path) -> Option<i32> {
    let raw = fs::read(level_dat_path).ok()?;
    let nbt = unwrap_gzip_if_stored(&raw)?;
    extract_data_version_from_nbt(&nbt)
}

fn unwrap_gzip_if_stored(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(&[0x1f, 0x8b, 0x08]) {
        // Parse RFC 1952 header + RFC 1951 stored blocks (`BTYPE == 00`), common for synthetic/uncompressed saves.
        if bytes.len() < 10 {
            return None;
        }
        let flg = bytes[3];
        let mut pos = 10usize;
        if flg & 0x04 != 0 {
            let xlen = u16::from_le_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]) as usize;
            pos += 2 + xlen;
        }
        for flag in [0x08u8, 0x10u8] {
            if flg & flag != 0 {
                while *bytes.get(pos)? != 0 {
                    pos += 1;
                }
                pos += 1;
            }
        }
        if flg & 0x02 != 0 {
            pos += 2;
        }

        let mut out = Vec::new();
        loop {
            let header = *bytes.get(pos)?;
            pos += 1;
            let bfinal = header & 0x01;
            let btype = (header >> 1) & 0x03;
            if btype != 0 {
                return None;
            }
            let len = u16::from_le_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]) as usize;
            let nlen = u16::from_le_bytes([*bytes.get(pos + 2)?, *bytes.get(pos + 3)?]);
            if (len as u16) != !nlen {
                return None;
            }
            pos += 4;
            let slice = bytes.get(pos..pos + len)?;
            out.extend_from_slice(slice);
            pos += len;
            if bfinal == 1 {
                break;
            }
        }
        Some(out)
    } else if bytes.first() == Some(&0x0a) {
        Some(bytes.to_vec())
    } else {
        None
    }
}

fn extract_data_version_from_nbt(nbt: &[u8]) -> Option<i32> {
    // Searches inside `Data` for TAG_Int (`0x03`) named `"DataVersion"`.
    const KEY: &[u8] = b"\x03\x00\x0bDataVersion";
    let pos = nbt.windows(KEY.len()).position(|w| w == KEY)?;
    let val_start = pos + KEY.len();
    let val_bytes: [u8; 4] = nbt.get(val_start..val_start + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(val_bytes))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if name == "session.lock" || name == BENCHMARK_TEMP_MARKER {
            continue;
        }
        let target = dst.join(&name);
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Generates a version-matched gzip-compressed NBT `level.dat` for a deterministic
/// non-superflat creative peaceful Overworld benchmark world (fixed seed `1234567890`)
/// so every pass renders identical terrain without an upgrade/backup prompt.
#[must_use]
pub fn synthesize_versioned_level_dat(spec: &WorldVersionSpec) -> Vec<u8> {
    let mut nbt = Vec::with_capacity(1024);
    // Root TAG_Compound ("")
    push_compound_start(&mut nbt, "");
    // Child TAG_Compound ("Data")
    push_compound_start(&mut nbt, "Data");

    push_nbt_int(&mut nbt, "version", 19133);
    push_nbt_string_tag(&mut nbt, "LevelName", "OneClient Perf Benchmark");
    push_nbt_int(&mut nbt, "GameType", 1);
    push_nbt_byte(&mut nbt, "Difficulty", 0);
    push_nbt_byte(&mut nbt, "DifficultyLocked", 0);
    push_nbt_byte(&mut nbt, "allowCommands", 1);
    push_nbt_byte(&mut nbt, "hardcore", 0);
    // initialized=0 lets Minecraft compute the exact deterministic surface spawn for seed 1234567890.
    push_nbt_byte(&mut nbt, "initialized", 0);
    push_nbt_long(&mut nbt, "Time", 6000);
    push_nbt_long(&mut nbt, "DayTime", 6000);
    push_nbt_long(&mut nbt, "LastPlayed", 1_700_000_000_000);
    push_nbt_int(&mut nbt, "SpawnX", 0);
    push_nbt_int(&mut nbt, "SpawnY", 64);
    push_nbt_int(&mut nbt, "SpawnZ", 0);

    match spec.data_version {
        None => {
            // Minecraft < 1.9 (e.g., 1.8.9, 1.7.10): legacy Anvil format without DataVersion/Version.
            push_nbt_string_tag(&mut nbt, "generatorName", "default");
            push_nbt_int(&mut nbt, "generatorVersion", 1);
            push_nbt_string_tag(&mut nbt, "generatorOptions", "");
            push_nbt_long(&mut nbt, "RandomSeed", BENCHMARK_WORLD_SEED);
            push_nbt_byte(&mut nbt, "MapFeatures", 1);
        }
        Some(dv) => {
            push_nbt_int(&mut nbt, "DataVersion", dv);

            push_compound_start(&mut nbt, "Version");
            push_nbt_int(&mut nbt, "Id", dv);
            push_nbt_string_tag(&mut nbt, "Name", &spec.version_name);
            push_nbt_string_tag(&mut nbt, "Series", &spec.series_id);
            push_nbt_byte(&mut nbt, "Snapshot", i8::from(spec.is_snapshot));
            push_compound_end(&mut nbt);

            if dv < 2566 {
                // 1.9 – 1.15.2
                push_nbt_string_tag(&mut nbt, "generatorName", "default");
                push_nbt_int(&mut nbt, "generatorVersion", 1);
                push_nbt_string_tag(&mut nbt, "generatorOptions", "");
                push_nbt_long(&mut nbt, "RandomSeed", BENCHMARK_WORLD_SEED);
                push_nbt_byte(&mut nbt, "MapFeatures", 1);
            } else {
                push_compound_start(&mut nbt, "DataPacks");
                push_nbt_string_list(&mut nbt, "Enabled", &["vanilla"]);
                push_nbt_string_list(&mut nbt, "Disabled", &[]);
                push_compound_end(&mut nbt);

                if !spec.uses_split_world_gen_saved_data {
                    // 1.16 – 1.21.11 store WorldGenSettings inline inside level.dat Data.
                    push_compound_start(&mut nbt, "WorldGenSettings");
                    push_world_gen_settings_fields(&mut nbt, dv);
                    push_compound_end(&mut nbt);
                }
            }
        }
    }

    push_compound_end(&mut nbt); // End "Data"
    push_compound_end(&mut nbt); // End root

    wrap_gzip_stored(&nbt)
}

/// Generates `<world>/data/minecraft/world_gen_settings.dat` used by Minecraft 26.1+ (`DataVersion >= 4760`).
#[must_use]
pub fn synthesize_split_world_gen_settings_dat(data_version: i32) -> Vec<u8> {
    let mut nbt = Vec::with_capacity(512);
    push_compound_start(&mut nbt, "");
    push_nbt_int(&mut nbt, "DataVersion", data_version);
    push_compound_start(&mut nbt, "data");
    push_world_gen_settings_fields(&mut nbt, data_version);
    push_compound_end(&mut nbt); // End "data"
    push_compound_end(&mut nbt); // End root
    wrap_gzip_stored(&nbt)
}

fn push_world_gen_settings_fields(nbt: &mut Vec<u8>, data_version: i32) {
    push_nbt_byte(nbt, "bonus_chest", 0);
    if data_version >= 3218 {
        push_nbt_byte(nbt, "generate_structures", 1);
    } else {
        push_nbt_byte(nbt, "generate_features", 1);
    }
    push_nbt_long(nbt, "seed", BENCHMARK_WORLD_SEED);

    push_compound_start(nbt, "dimensions");
    push_compound_start(nbt, "minecraft:overworld");
    push_nbt_string_tag(nbt, "type", "minecraft:overworld");
    push_compound_start(nbt, "generator");
    push_nbt_string_tag(nbt, "type", "minecraft:noise");
    push_nbt_string_tag(nbt, "settings", "minecraft:overworld");
    if data_version < 2860 {
        push_nbt_long(nbt, "seed", BENCHMARK_WORLD_SEED);
        push_compound_start(nbt, "biome_source");
        push_nbt_string_tag(nbt, "type", "minecraft:vanilla_layered");
        push_nbt_byte(nbt, "large_biomes", 0);
        push_nbt_byte(nbt, "legacy_biome_init_layer", 0);
        push_nbt_long(nbt, "seed", BENCHMARK_WORLD_SEED);
        push_compound_end(nbt);
    } else {
        push_compound_start(nbt, "biome_source");
        push_nbt_string_tag(nbt, "type", "minecraft:multi_noise");
        push_nbt_string_tag(nbt, "preset", "minecraft:overworld");
        push_compound_end(nbt);
    }
    push_compound_end(nbt); // End generator
    push_compound_end(nbt); // End minecraft:overworld
    push_compound_end(nbt); // End dimensions
}

fn push_compound_start(buf: &mut Vec<u8>, name: &str) {
    buf.push(0x0a);
    push_nbt_string_bytes(buf, name);
}

fn push_compound_end(buf: &mut Vec<u8>) {
    buf.push(0x00);
}

fn push_nbt_string_list(buf: &mut Vec<u8>, name: &str, items: &[&str]) {
    buf.push(0x09); // TAG_List
    push_nbt_string_bytes(buf, name);
    buf.push(0x08); // TAG_String elements
    buf.extend_from_slice(&(items.len() as i32).to_be_bytes());
    for item in items {
        push_nbt_string_bytes(buf, item);
    }
}

fn push_nbt_string_bytes(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    buf.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    buf.extend_from_slice(bytes);
}

fn push_nbt_byte(buf: &mut Vec<u8>, name: &str, value: i8) {
    buf.push(0x01);
    push_nbt_string_bytes(buf, name);
    buf.push(value as u8);
}

fn push_nbt_int(buf: &mut Vec<u8>, name: &str, value: i32) {
    buf.push(0x03);
    push_nbt_string_bytes(buf, name);
    buf.extend_from_slice(&value.to_be_bytes());
}

fn push_nbt_long(buf: &mut Vec<u8>, name: &str, value: i64) {
    buf.push(0x04);
    push_nbt_string_bytes(buf, name);
    buf.extend_from_slice(&value.to_be_bytes());
}

fn push_nbt_string_tag(buf: &mut Vec<u8>, name: &str, value: &str) {
    buf.push(0x08);
    push_nbt_string_bytes(buf, name);
    push_nbt_string_bytes(buf, value);
}

fn wrap_gzip_stored(payload: &[u8]) -> Vec<u8> {
    let crc = crc32_ieee(payload);
    let isize_le = (payload.len() as u32).to_le_bytes();

    let mut gz = Vec::with_capacity(10 + payload.len() + 16);
    // RFC 1952 GZIP header
    gz.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
    // RFC 1951 uncompressed DEFLATE blocks (65535-byte max per block)
    if payload.is_empty() {
        gz.push(0x01);
        gz.extend_from_slice(&0u16.to_le_bytes());
        gz.extend_from_slice(&0xffffu16.to_le_bytes());
    } else {
        let mut offset = 0usize;
        while offset < payload.len() {
            let end = (offset + usize::from(u16::MAX)).min(payload.len());
            let chunk = &payload[offset..end];
            let is_final = u8::from(end == payload.len());
            let len = chunk.len() as u16;
            let nlen = !len;
            gz.push(is_final);
            gz.extend_from_slice(&len.to_le_bytes());
            gz.extend_from_slice(&nlen.to_le_bytes());
            gz.extend_from_slice(chunk);
            offset = end;
        }
    }
    gz.extend_from_slice(&crc.to_le_bytes());
    gz.extend_from_slice(&isize_le);
    gz
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "oneclient_world_route_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn routes_modern_versions_to_native_quick_play() {
        for ver in ["1.20", "1.20.4", "1.21.11", "26.1", "26.2", "26.4-snapshot-7", "23w14a"] {
            let route = resolve_auto_load_route(ver, GameLoader::Fabric, BENCHMARK_WORLD_FOLDER);
            assert!(route.supports_native_quick_play, "expected quick play for {ver}");
            assert_eq!(
                route.strategy,
                AutoLoadStrategy::NativeQuickPlay {
                    world_folder: BENCHMARK_WORLD_FOLDER.to_string(),
                    game_args: vec![
                        "--quickPlaySingleplayer".to_string(),
                        BENCHMARK_WORLD_FOLDER.to_string(),
                    ],
                }
            );
        }
    }

    #[test]
    fn routes_legacy_modded_versions_to_autojoin_mod() {
        for (ver, loader) in [
            ("1.8.9", GameLoader::Forge),
            ("1.8.9", GameLoader::Ornithe),
            ("1.12.2", GameLoader::Forge),
            ("1.16.5", GameLoader::Fabric),
            ("1.19.4", GameLoader::Fabric),
            ("23w13a", GameLoader::Fabric),
        ] {
            let route = resolve_auto_load_route(ver, loader, BENCHMARK_WORLD_FOLDER);
            assert!(!route.supports_native_quick_play, "unexpected quick play for {ver}");
            assert!(matches!(
                route.strategy,
                AutoLoadStrategy::LegacyAutoJoinMod { .. }
            ));
        }
    }

    #[test]
    fn routes_legacy_vanilla_to_manual_fallback() {
        let route = resolve_auto_load_route("1.8.9", GameLoader::Vanilla, BENCHMARK_WORLD_FOLDER);
        assert!(!route.supports_native_quick_play);
        assert!(matches!(route.strategy, AutoLoadStrategy::ManualFallback { .. }));
    }

    #[test]
    fn injects_and_cleans_up_benchmark_world_across_all_three_tiers() {
        // Tier 3: synthesized gzipped NBT level.dat
        let scratch = Scratch::new("tier3");
        let game_dir = scratch.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();

        let injected = inject_benchmark_world(&game_dir, None, "1.21.11").unwrap();
        assert_eq!(injected.source, WorldInjectionSource::SynthesizedMinimalFlat);
        let level_bytes = fs::read(injected.world_dir.join("level.dat")).unwrap();
        assert_eq!(&level_bytes[..2], &[0x1f, 0x8b]);
        assert!(injected.world_dir.join(BENCHMARK_TEMP_MARKER).is_file());

        cleanup_injected_world(&injected).unwrap();
        assert!(!injected.world_dir.exists());

        // Tier 2: clones an existing user save without touching the original
        let user_save = game_dir.join("saves").join("MySurvivalWorld");
        fs::create_dir_all(&user_save).unwrap();
        fs::write(user_save.join("level.dat"), b"existing-save-nbt").unwrap();
        fs::write(user_save.join("session.lock"), b"lock").unwrap();

        let injected_t2 = inject_benchmark_world(&game_dir, None, "1.8.9").unwrap();
        assert_eq!(
            injected_t2.source,
            WorldInjectionSource::ClonedExistingSave(user_save.clone())
        );
        assert_eq!(
            fs::read(injected_t2.world_dir.join("level.dat")).unwrap(),
            b"existing-save-nbt"
        );
        assert!(!injected_t2.world_dir.join("session.lock").exists());

        cleanup_injected_world(&injected_t2).unwrap();
        assert!(!injected_t2.world_dir.exists());
        assert!(user_save.join("level.dat").is_file());

        // Tier 1: explicit static template overrides existing save
        let template = scratch.path().join("static_bench_template");
        fs::create_dir_all(template.join("region")).unwrap();
        fs::write(template.join("level.dat"), b"static-template").unwrap();
        fs::write(template.join("region").join("r.0.0.mca"), b"chunks").unwrap();

        let injected_t1 = inject_benchmark_world(&game_dir, Some(&template), "26.2").unwrap();
        assert_eq!(
            injected_t1.source,
            WorldInjectionSource::CustomTemplate(template)
        );
        assert_eq!(
            fs::read(injected_t1.world_dir.join("region").join("r.0.0.mca")).unwrap(),
            b"chunks"
        );
        cleanup_injected_world(&injected_t1).unwrap();
        assert!(!injected_t1.world_dir.exists());
    }

    #[test]
    fn synthesizes_version_matched_level_dat_and_split_world_gen_for_modern_versions() {
        let scratch = Scratch::new("versioned");
        let game_dir = scratch.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();

        // 1.8.9: legacy format, no DataVersion
        let injected_legacy = inject_benchmark_world(&game_dir, None, "1.8.9").unwrap();
        assert_eq!(read_level_dat_data_version(&injected_legacy.world_dir.join("level.dat")), None);
        assert!(!injected_legacy.world_dir.join("data").join("minecraft").join("world_gen_settings.dat").exists());
        cleanup_injected_world(&injected_legacy).unwrap();

        // 1.20.1: DataVersion = 3465, inline WorldGenSettings
        let injected_120 = inject_benchmark_world(&game_dir, None, "1.20.1").unwrap();
        assert_eq!(read_level_dat_data_version(&injected_120.world_dir.join("level.dat")), Some(3465));
        assert!(!injected_120.world_dir.join("data").join("minecraft").join("world_gen_settings.dat").exists());
        cleanup_injected_world(&injected_120).unwrap();

        // 1.21.11: DataVersion = 4671
        let injected_121 = inject_benchmark_world(&game_dir, None, "1.21.11").unwrap();
        assert_eq!(read_level_dat_data_version(&injected_121.world_dir.join("level.dat")), Some(4671));
        cleanup_injected_world(&injected_121).unwrap();

        // 26.3: DataVersion = 5023 + split data/minecraft/world_gen_settings.dat
        let injected_263 = inject_benchmark_world(&game_dir, None, "26.3").unwrap();
        assert_eq!(read_level_dat_data_version(&injected_263.world_dir.join("level.dat")), Some(5023));
        let split_wg = injected_263
            .world_dir
            .join("data")
            .join("minecraft")
            .join("world_gen_settings.dat");
        assert!(split_wg.is_file(), "26.3 must emit data/minecraft/world_gen_settings.dat");
        assert_eq!(read_level_dat_data_version(&split_wg), Some(5023));

        // Verify non-superflat deterministic Overworld NBT payload (stored uncompressed inside gzip)
        let split_bytes = fs::read(&split_wg).unwrap();
        assert!(split_bytes.windows(b"minecraft:noise".len()).any(|w| w == b"minecraft:noise"));
        assert!(split_bytes.windows(b"minecraft:overworld".len()).any(|w| w == b"minecraft:overworld"));
        assert!(split_bytes.windows(b"minecraft:multi_noise".len()).any(|w| w == b"minecraft:multi_noise"));
        assert!(split_bytes.windows(8).any(|w| w == BENCHMARK_WORLD_SEED.to_be_bytes()));
        assert!(!split_bytes.windows(b"minecraft:flat".len()).any(|w| w == b"minecraft:flat"));

        let legacy_bytes = fs::read(inject_benchmark_world(&game_dir, None, "1.8.9").unwrap().world_dir.join("level.dat")).unwrap();
        assert!(legacy_bytes.windows(b"default".len()).any(|w| w == b"default"));
        assert!(legacy_bytes.windows(8).any(|w| w == BENCHMARK_WORLD_SEED.to_be_bytes()));

        let level_120_bytes = fs::read(inject_benchmark_world(&game_dir, None, "1.20.1").unwrap().world_dir.join("level.dat")).unwrap();
        assert!(level_120_bytes.windows(b"minecraft:noise".len()).any(|w| w == b"minecraft:noise"));
        assert!(level_120_bytes.windows(8).any(|w| w == BENCHMARK_WORLD_SEED.to_be_bytes()));

        cleanup_injected_world(&injected_263).unwrap();
    }

    #[test]
    fn skips_outdated_existing_saves_and_probes_client_jar_version_json() {
        let scratch = Scratch::new("outdated_and_probe");
        let game_dir = scratch.path().join("game");
        let outdated_save = game_dir.join("saves").join("Old262World");
        fs::create_dir_all(&outdated_save).unwrap();
        let spec_262 = resolve_world_version_spec("26.2", None);
        fs::write(outdated_save.join("level.dat"), synthesize_versioned_level_dat(&spec_262)).unwrap();

        // Build a synthetic `versions/26.3-0.20.1/26.3-0.20.1.jar` containing `version.json` (`world_version = 5023`)
        let versions_dir = scratch.path().join("versions");
        let ver_folder = versions_dir.join("26.3-0.20.1");
        fs::create_dir_all(&ver_folder).unwrap();
        let version_json = br#"{"id":"26.3","name":"26.3","world_version":5023,"series_id":"main","stable":true}"#;
        let jar_bytes = {
            let name_bytes = b"version.json";
            let crc = crc32_ieee(version_json);
            let size = version_json.len() as u32;
            let mut zip = Vec::new();
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(version_json);
            let cd_offset = zip.len() as u32;
            zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            let cd_size = (zip.len() as u32) - cd_offset;
            zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&1u16.to_le_bytes());
            zip.extend_from_slice(&1u16.to_le_bytes());
            zip.extend_from_slice(&cd_size.to_le_bytes());
            zip.extend_from_slice(&cd_offset.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip
        };
        fs::write(ver_folder.join("26.3-0.20.1.jar"), jar_bytes).unwrap();

        let probed = probe_versions_dir_world_version(&versions_dir, "26.3").expect("probe 26.3");
        assert_eq!(probed.data_version, Some(5023));
        assert!(probed.uses_split_world_gen_saved_data);

        // Injecting for 26.3 skips Old262World (DataVersion 4905 != 5023) and synthesizes a 5023 flat world.
        let injected =
            inject_benchmark_world_with_versions_dir(&game_dir, None, "26.3", Some(&versions_dir))
                .unwrap();
        assert_eq!(injected.source, WorldInjectionSource::SynthesizedMinimalFlat);
        assert_eq!(read_level_dat_data_version(&injected.world_dir.join("level.dat")), Some(5023));
    }
}
