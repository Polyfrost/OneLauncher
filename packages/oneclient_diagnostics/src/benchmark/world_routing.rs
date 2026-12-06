use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use oneclient_common::domain::GameLoader;
use oneclient_common::version::parse_mc_version;
use serde::{Deserialize, Serialize};

pub const BENCHMARK_WORLD_FOLDER: &str = "oneclient_perf_benchmark";
pub const BENCHMARK_TEMP_MARKER: &str = ".oneclient_diag_temp";
pub const LEGACY_AUTOJOIN_CONFIG_FILE: &str = "oneclient_diag_autojoin.json";
pub const LEGACY_AUTOJOIN_JVM_PROP: &str = "oneclient.diag.autoJoinWorld";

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
                f.write_str("Generated minimal flat benchmark world (level.dat)")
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
    let saves_dir = game_dir.join("saves");
    fs::create_dir_all(&saves_dir)?;

    let destination = saves_dir.join(BENCHMARK_WORLD_FOLDER);
    if destination.exists() && destination.join(BENCHMARK_TEMP_MARKER).is_file() {
        fs::remove_dir_all(&destination)?;
    }

    let source = if let Some(template) = resolve_benchmark_world_template(explicit_template, mc_version) {
        copy_dir_recursive(&template, &destination)?;
        WorldInjectionSource::CustomTemplate(template)
    } else if let Some(existing_save) = find_reusable_save(&saves_dir) {
        copy_dir_recursive(&existing_save, &destination)?;
        WorldInjectionSource::ClonedExistingSave(existing_save)
    } else {
        fs::create_dir_all(&destination)?;
        let level_dat = synthesize_minimal_flat_level_dat();
        fs::write(destination.join("level.dat"), level_dat)?;
        WorldInjectionSource::SynthesizedMinimalFlat
    };

    fs::write(destination.join(BENCHMARK_TEMP_MARKER), b"oneclient-diagnostics\n")?;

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

fn find_reusable_save(saves_dir: &Path) -> Option<PathBuf> {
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
    candidates.into_iter().next()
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

/// Generates a minimal valid gzip-compressed NBT `level.dat` for a flat creative peaceful world.
fn synthesize_minimal_flat_level_dat() -> Vec<u8> {
    let mut nbt = Vec::with_capacity(192);
    // Root TAG_Compound ("")
    nbt.push(0x0a);
    nbt.extend_from_slice(&0u16.to_be_bytes());
    // Child TAG_Compound ("Data")
    nbt.push(0x0a);
    push_nbt_string_bytes(&mut nbt, "Data");

    push_nbt_int(&mut nbt, "version", 19133);
    push_nbt_string_tag(&mut nbt, "LevelName", "OneClient Perf Benchmark");
    push_nbt_int(&mut nbt, "GameType", 1);
    push_nbt_byte(&mut nbt, "Difficulty", 0);
    push_nbt_string_tag(&mut nbt, "generatorName", "flat");
    push_nbt_long(&mut nbt, "RandomSeed", 1_234_567_890);
    push_nbt_long(&mut nbt, "DayTime", 6000);
    push_nbt_byte(&mut nbt, "initialized", 1);

    nbt.push(0x00); // End "Data"
    nbt.push(0x00); // End root

    wrap_gzip_stored(&nbt)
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
    let len = payload.len() as u16;
    let nlen = !len;
    let crc = crc32_ieee(payload);
    let isize_le = (payload.len() as u32).to_le_bytes();

    let mut gz = Vec::with_capacity(10 + 5 + payload.len() + 8);
    // RFC 1952 GZIP header
    gz.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
    // RFC 1951 final uncompressed DEFLATE block
    gz.push(0x01);
    gz.extend_from_slice(&len.to_le_bytes());
    gz.extend_from_slice(&nlen.to_le_bytes());
    gz.extend_from_slice(payload);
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
}
