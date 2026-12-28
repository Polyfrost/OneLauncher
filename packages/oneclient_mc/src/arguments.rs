use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::Path;

use interfrost::api::minecraft::{Argument, ArgumentValue, Library, VersionType};
use interfrost::api::modded::SidedDataEntry;
use interfrost::utils::get_path_from_artifact;

use crate::error::McError;
use crate::error::McResult;
use crate::install::PRE_1_6_ASSETS;
use crate::rules::validate_rules;
use oneclient_common::Resolution;
use oneclient_common::constants::{self, DUMMY_REPLACE_NEWLINE};
use oneclient_common::paths;

#[allow(clippy::too_many_arguments)]
pub fn java_arguments(
    arguments: Option<&[Argument]>,
    natives_path: &Path,
    libraries_path: &Path,
    classpaths: &str,
    version: &str,
    mem_max: u32,
    custom_args: String,
    java_arch: &str,
    java_major: u32,
) -> McResult<Vec<String>> {
    let mut parsed = Vec::new();
    if let Some(args) = arguments {
        parse_arguments(
            args,
            &mut parsed,
            |a| {
                parse_java_argument(
                    a.to_string(),
                    natives_path,
                    libraries_path,
                    classpaths,
                    version,
                )
            },
            java_arch,
        )?;
    }

    if !parsed
        .iter()
        .any(|arg| arg.starts_with("-Djava.library.path="))
    {
        parsed.push(format!(
            "-Djava.library.path={}",
            polyio::canonicalize(natives_path)
                .map_err(|_| McError::LibraryPath(natives_path.display().to_string()))?
                .display()
        ));
    }
    if !parsed.iter().any(|arg| arg == "-cp" || arg == "-classpath") {
        parsed.push("-cp".to_string());
        parsed.push(classpaths.to_string());
    }

    drop_unsupported_flags(&mut parsed, java_major);

    let mut custom = split_custom_args(&custom_args);
    drop_unsupported_flags(&mut custom, java_major);

    parsed.extend(performance_flags(
        java_major,
        java_arch,
        mem_max,
        oneclient_common::total_ram_mb(),
        oneclient_common::total_cpu_cores(),
        &custom,
    ));

    if java_major >= 21 {
        parsed.push("--add-modules=jdk.incubator.vector".to_string());
    }

    parsed.push(format!("-Xmx{mem_max}M"));
    parsed.extend(custom);

    Ok(parsed)
}

const ZGC_MIN_JAVA: u32 = 21;

const COMPACT_HEADERS_MIN_JAVA: u32 = 24;

const ZGC_MIN_HEAP_MB: u32 = 8192;

const ZGC_RAM_PER_HEAP: u32 = 3;

/// Matches the limit in Poly+'s JvmAdvisor
const ZGC_MIN_CORES: u32 = 12;

const INITIAL_HEAP_MB: u32 = 512;

#[must_use]
pub fn performance_flags(
    java_major: u32,
    java_arch: &str,
    mem_max: u32,
    total_ram_mb: u32,
    cpu_cores: u32,
    custom_args: &[String],
) -> Vec<String> {
    let mut flags = vec![format!("-Xms{}M", mem_max.min(INITIAL_HEAP_MB))];

    let collector_chosen = custom_args.iter().any(|arg| is_collector_flag(arg));

    let use_zgc = !collector_chosen
        && java_major >= ZGC_MIN_JAVA
        && is_64_bit(java_arch)
        && cpu_cores >= ZGC_MIN_CORES
        && mem_max >= ZGC_MIN_HEAP_MB
        && total_ram_mb / ZGC_RAM_PER_HEAP >= mem_max;
    let use_g1 = !collector_chosen && !use_zgc && java_major >= 8;

    let compact_headers = java_major >= COMPACT_HEADERS_MIN_JAVA && is_64_bit(java_arch);
    if compact_headers && java_major == 24 {
        flags.push("-XX:+UnlockExperimentalVMOptions".to_string());
    }

    if use_zgc {
        flags.push("-XX:+UseZGC".to_string());
        if java_major <= 22 {
            flags.push("-XX:+ZGenerational".to_string());
        }
        let heap_chosen = custom_args.iter().any(|arg| {
            arg.starts_with("-Xmx")
                || arg.starts_with("-XX:MaxHeapSize=")
                || arg.starts_with("-XX:SoftMaxHeapSize=")
        });
        if !heap_chosen {
            flags.push(format!("-XX:SoftMaxHeapSize={}M", mem_max / 2));
        }
    } else if use_g1 {
        flags.push("-XX:+UseG1GC".to_string());
        flags.push("-XX:+ParallelRefProcEnabled".to_string());
        flags.push("-XX:MaxGCPauseMillis=50".to_string());
        flags.push("-XX:+ExplicitGCInvokesConcurrent".to_string());
    }

    if compact_headers {
        flags.push("-XX:+UseCompactObjectHeaders".to_string());
    }

    flags
}

fn is_collector_flag(arg: &str) -> bool {
    const COLLECTORS: [&str; 8] = [
        "UseG1GC",
        "UseZGC",
        "UseShenandoahGC",
        "UseParallelGC",
        "UseParallelOldGC",
        "UseConcMarkSweepGC",
        "UseSerialGC",
        "UseEpsilonGC",
    ];

    arg.starts_with("-XX:") && COLLECTORS.iter().any(|name| arg.contains(name))
}

const FLAG_JAVA_RANGE: [(&str, RangeInclusive<u32>); 3] = [
    (
        "UseCompactObjectHeaders",
        COMPACT_HEADERS_MIN_JAVA..=u32::MAX,
    ),
    ("ZGenerational", ZGC_MIN_JAVA..=25),
    ("UseBASE64Intrinsics", 11..=u32::MAX),
];

fn drop_unsupported_flags(args: &mut Vec<String>, java_major: u32) {
    args.retain(|arg| {
        let supported = flag_supported(arg, java_major);
        if !supported {
            tracing::warn!(arg = %arg, java_major, "dropping a JVM argument this Java does not recognise");
        }
        supported
    });
}

fn flag_supported(arg: &str, java_major: u32) -> bool {
    let Some(flag) = arg.strip_prefix("-XX:") else {
        return true;
    };
    let name = flag
        .trim_start_matches(['+', '-'])
        .split('=')
        .next()
        .unwrap_or_default();
    FLAG_JAVA_RANGE
        .iter()
        .all(|(gated, range)| name != *gated || range.contains(&java_major))
}

fn is_64_bit(java_arch: &str) -> bool {
    matches!(
        java_arch,
        "amd64" | "x86_64" | "x64" | "aarch64" | "arm64" | "ppc64le" | "s390x" | "riscv64"
    )
}

/// Whitespace-separated double quotes for values containing spaces
/// Must not be passed as one argv entry or the JVM sees one unrecognised option
fn split_custom_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;

    for ch in raw.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }

    if started {
        args.push(current);
    }

    args
}

#[allow(clippy::too_many_arguments)]
pub fn minecraft_arguments(
    args: Option<&[Argument]>,
    legacy_args: Option<&str>,
    access_token: &str,
    username: &str,
    uuid: uuid::Uuid,
    version: &str,
    asset_index: &str,
    game_directory: &Path,
    assets_directory: &Path,
    version_type: VersionType,
    resolution: Resolution,
    java_arch: &str,
) -> McResult<Vec<String>> {
    let mut parsed = Vec::new();

    // a legacy version states its arguments as a string and a loader merged onto
    // one adds a list on top the game needs both, in that order
    if let Some(legacy_args) = legacy_args {
        for arg in legacy_args.split(' ') {
            parsed.push(parse_minecraft_argument(
                &arg.replace(' ', DUMMY_REPLACE_NEWLINE),
                access_token,
                username,
                uuid,
                version,
                asset_index,
                game_directory,
                assets_directory,
                version_type,
                resolution,
            )?);
        }
        if !parsed.iter().any(|arg| arg == "--width") {
            parsed.extend([
                "--width".to_owned(),
                resolution.width.to_string(),
                "--height".to_owned(),
                resolution.height.to_string(),
            ]);
        }
    }

    if let Some(args) = args {
        parse_arguments(
            args,
            &mut parsed,
            |arg| {
                parse_minecraft_argument(
                    arg,
                    access_token,
                    username,
                    uuid,
                    version,
                    asset_index,
                    game_directory,
                    assets_directory,
                    version_type,
                    resolution,
                )
            },
            java_arch,
        )?;
    }

    drop_repeated_arguments(&mut parsed);

    Ok(parsed)
}

fn drop_repeated_arguments(args: &mut Vec<String>) {
    let mut seen = HashSet::new();
    retain_arguments(args, |option, value| {
        seen.insert((option.to_owned(), value.map(str::to_owned)))
    });
}

fn retain_arguments(args: &mut Vec<String>, mut keep: impl FnMut(&str, Option<&str>) -> bool) {
    let mut kept = Vec::with_capacity(args.len());
    let mut tokens = std::mem::take(args).into_iter().peekable();

    while let Some(token) = tokens.next() {
        if !token.starts_with("--") {
            kept.push(token);
            continue;
        }

        let value = tokens.next_if(|next| !next.starts_with("--"));
        if keep(&token, value.as_deref()) {
            kept.push(token);
            kept.extend(value);
        }
    }

    *args = kept;
}

pub fn append_profile_game_arguments(
    args: &mut Vec<String>,
    force_fullscreen: Option<bool>,
    game_args: Option<&str>,
) {
    if force_fullscreen.unwrap_or(false) {
        args.push("--fullscreen".to_string());
    }

    let extra = game_args.map(split_custom_args).unwrap_or_default();
    retain_arguments(args, |option, _| {
        option == "--tweakClass" || !extra.iter().any(|arg| arg == option)
    });
    args.extend(extra);
}

const LAUNCHWRAPPER_MAIN_CLASS: &str = "net.minecraft.launchwrapper.Launch";
const LEGACY_LAUNCH_CLASS: &str = "LegacyLaunch";
const LEGACY_LAUNCH_BYTES: &[u8] = include_bytes!("../assets/java/LegacyLaunch.class");

fn uses_legacy_launch(main_class: &str, assets: &str, game_args: &[String]) -> bool {
    main_class == LAUNCHWRAPPER_MAIN_CLASS
        && assets == PRE_1_6_ASSETS
        && !game_args.iter().any(|arg| arg.starts_with("--tweakClass"))
}

pub async fn legacy_main_class<'a>(
    main_class: &'a str,
    assets: &str,
    game_args: &[String],
    classpath: &mut String,
) -> McResult<&'a str> {
    if !uses_legacy_launch(main_class, assets, game_args) {
        return Ok(main_class);
    }

    let dir = paths::caches_dir()?.join("legacy-launch");
    let file = dir.join(format!("{LEGACY_LAUNCH_CLASS}.class"));
    if polyio::read(&file).await.ok().as_deref() != Some(LEGACY_LAUNCH_BYTES) {
        polyio::create_dir_all(&dir).await?;
        polyio::write(&file, LEGACY_LAUNCH_BYTES).await?;
    }

    classpath.push_str(constants::CLASSPATH_SEPARATOR);
    classpath.push_str(&dir.to_string_lossy());
    Ok(LEGACY_LAUNCH_CLASS)
}

pub fn processor_arguments<T: AsRef<str>, S: std::hash::BuildHasher>(
    libraries_path: &Path,
    args: &[T],
    data: &HashMap<String, SidedDataEntry, S>,
) -> McResult<Vec<String>> {
    let mut parsed = Vec::new();

    for arg in args {
        let arg = arg.as_ref();

        if let Some(coordinate) = arg.strip_prefix('[').and_then(|a| a.strip_suffix(']')) {
            parsed.push(get_library(libraries_path, coordinate, true)?);
            continue;
        }

        parsed.push(expand_data_placeholders(libraries_path, arg, data)?);
    }

    Ok(parsed)
}

fn expand_data_placeholders<S: std::hash::BuildHasher>(
    libraries_path: &Path,
    arg: &str,
    data: &HashMap<String, SidedDataEntry, S>,
) -> McResult<String> {
    let mut out = String::with_capacity(arg.len());
    let mut rest = arg;

    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|at| open + at) else {
            break;
        };

        out.push_str(&rest[..open]);
        let key = &rest[open + 1..close];

        match data.get(key) {
            Some(entry) => {
                match entry
                    .client
                    .strip_prefix('[')
                    .and_then(|c| c.strip_suffix(']'))
                {
                    Some(coordinate) => {
                        out.push_str(&get_library(libraries_path, coordinate, true)?);
                    }
                    None => out.push_str(&entry.client),
                }
            }
            None => out.push_str(&rest[open..=close]),
        }

        rest = &rest[close + 1..];
    }

    out.push_str(rest);
    Ok(out)
}

#[tracing::instrument(skip_all, level = "debug")]
pub async fn main_class(path: impl AsRef<std::path::Path>) -> McResult<Option<String>> {
    let file = tokio::fs::File::open(path.as_ref()).await?;
    let manifest = match polyio::try_read_zip_entry_bytes(
        tokio::io::BufReader::new(file),
        "META-INF/MANIFEST.MF",
    )
    .await
    {
        Err(polyio::IOError::FileNotFoundInZip { .. }) => return Ok(None),
        result => result?,
    };

    Ok(manifest_main_class(&String::from_utf8_lossy(&manifest)))
}

/// A manifest line stops at 72 bytes and goes on in the next one after a space
fn manifest_main_class(manifest: &str) -> Option<String> {
    manifest
        .replace("\r\n", "\n")
        .replace("\n ", "")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("Main-Class:")
                .map(|class| class.trim().to_string())
        })
}

#[allow(clippy::too_many_arguments)]
pub fn parse_minecraft_argument(
    argument: &str,
    access_token: &str,
    username: &str,
    uuid: uuid::Uuid,
    version: &str,
    asset_index: &str,
    game_directory: &Path,
    assets_directory: &Path,
    version_type: VersionType,
    resolution: Resolution,
) -> McResult<String> {
    Ok(argument
        .replace("${accessToken}", access_token)
        .replace("${auth_access_token}", access_token)
        .replace("${auth_session}", access_token)
        .replace("${auth_player_name}", username)
        .replace("${auth_xuid}", "0")
        .replace("${auth_uuid}", &uuid.simple().to_string())
        .replace("${uuid}", &uuid.simple().to_string())
        .replace(
            "${clientid}",
            oneclient_common::constants::MICROSOFT_CLIENT_ID,
        )
        .replace("${user_properties}", "{}")
        .replace("${user_type}", "msa")
        .replace("${version_name}", version)
        .replace("${assets_index_name}", asset_index)
        .replace(
            "${game_directory}",
            &polyio::canonicalize(game_directory)?.display().to_string(),
        )
        .replace(
            "${assets_root}",
            &polyio::canonicalize(assets_directory)?
                .display()
                .to_string(),
        )
        .replace("${game_assets}", &legacy_assets_path()?)
        .replace("${version_type}", version_type.as_str())
        .replace("${resolution_width}", &resolution.width.to_string())
        .replace("${resolution_height}", &resolution.height.to_string()))
}

fn legacy_assets_path() -> McResult<String> {
    let dir = paths::legacy_assets_dir()?;

    Ok(polyio::canonicalize(&dir)
        .unwrap_or(dir)
        .display()
        .to_string())
}

fn parse_java_argument(
    mut argument: String,
    natives_path: &Path,
    libraries_path: &Path,
    classpaths: &str,
    version: &str,
) -> McResult<String> {
    // Fabric states `-DFabricMcEmu= net.minecraft...` with stray spaces, those of
    // a ruled argument such as `-Dos.name=Windows 10` belong to its value
    argument = argument.replace(DUMMY_REPLACE_NEWLINE, "");
    Ok(argument
        .replace(
            "${natives_directory}",
            &polyio::canonicalize(natives_path)?.display().to_string(),
        )
        .replace(
            "${library_directory}",
            &polyio::canonicalize(libraries_path)?.display().to_string(),
        )
        .replace("${classpath_separator}", constants::CLASSPATH_SEPARATOR)
        .replace("${launcher_name}", "OneClient")
        .replace("${launcher_version}", env!("CARGO_PKG_VERSION"))
        .replace("${version_name}", version)
        .replace("${classpath}", classpaths))
}

pub fn classpaths(
    libraries_path: &Path,
    libraries: &[Library],
    client_path: &Path,
    java_arch: &str,
    updated: bool,
) -> McResult<String> {
    // The JVM takes a class from the first jar holding it so the order the
    // version lists its libraries in has to survive
    let mut chosen: Vec<(ClasspathRank, &str)> = Vec::new();
    let mut slots: HashMap<String, usize> = HashMap::new();
    for lib in libraries {
        if let Some(rules) = &lib.rules
            && !validate_rules(rules, java_arch, updated)
        {
            continue;
        }
        if !lib.include_in_classpath {
            continue;
        }
        // natives-only libraries (classifiers, no artifact) have no jar on disk
        if !crate::install::has_main_artifact(lib) {
            continue;
        }

        let (artifact, version) = split_artifact_version(&lib.name);
        let bundled = is_legacy_asm_bundle(&artifact);
        let slot = classpath_slot(artifact);
        let rank = (!bundled, version_key(version));

        match slots.get(&slot).copied() {
            Some(index) if chosen[index].0 >= rank => {
                tracing::debug!(
                    skipped = %lib.name,
                    kept = %chosen[index].1,
                    "classpath: dropping superseded library"
                );
            }
            Some(index) => chosen[index] = (rank, &lib.name),
            None => {
                slots.insert(slot, chosen.len());
                chosen.push((rank, &lib.name));
            }
        }
    }

    let mut classpaths = Vec::with_capacity(chosen.len() + 1);
    for (_, name) in &chosen {
        let library = get_library(libraries_path, name, false)?;
        if !classpaths.contains(&library) {
            classpaths.push(library);
        }
    }

    let client = polyio::canonicalize(client_path)?.display().to_string();
    if !classpaths.contains(&client) {
        classpaths.push(client);
    }

    tracing::debug!(entries = classpaths.len(), "classpath resolved");

    Ok(classpaths.join(constants::CLASSPATH_SEPARATOR))
}

type ClasspathRank = (bool, Vec<u64>);

const ASM_SLOT: &str = "org.ow2.asm:asm";

fn is_legacy_asm_bundle(artifact: &str) -> bool {
    matches!(
        artifact,
        "org.ow2.asm:asm-all" | "org.ow2.asm:asm-debug-all" | "asm:asm-all" | "asm:asm-debug-all"
    )
}

fn classpath_slot(artifact: String) -> String {
    if is_legacy_asm_bundle(&artifact) {
        return ASM_SLOT.to_string();
    }

    artifact
}

fn split_artifact_version(name: &str) -> (String, &str) {
    match name.rsplit_once(':') {
        Some((key, version)) if version.starts_with(|c: char| c.is_ascii_digit()) => {
            (key.to_string(), version)
        }
        _ => (name.to_string(), ""),
    }
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split(['.', '-', '+', '_'])
        .map(|seg| seg.parse::<u64>().unwrap_or(0))
        .collect()
}

pub fn get_classpath_library<T: AsRef<str>>(
    libraries_path: &Path,
    libraries: &[T],
) -> McResult<String> {
    let classpaths = libraries
        .iter()
        .map(|lib| get_library(libraries_path, lib.as_ref(), false))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(classpaths.join(constants::CLASSPATH_SEPARATOR))
}

pub fn get_library(libraries_path: &Path, library: &str, allow_missing: bool) -> McResult<String> {
    let mut path = libraries_path.to_path_buf();
    path.push(
        get_path_from_artifact(library).map_err(|_| McError::LibraryPath(library.to_string()))?,
    );

    if !path.exists() {
        if allow_missing {
            return Ok(path.display().to_string());
        }

        return Err(McError::MissingLibrary {
            library: library.to_string(),
            path: path.display().to_string(),
        });
    }

    Ok(polyio::canonicalize(&path)?.display().to_string())
}

fn parse_arguments<ParseFn>(
    args: &[Argument],
    parsed: &mut Vec<String>,
    parse_function: ParseFn,
    java_arch: &str,
) -> McResult<()>
where
    ParseFn: Fn(&str) -> McResult<String>,
{
    for arg in args {
        match arg {
            Argument::Normal(a) => {
                let p = parse_function(&a.replace(' ', DUMMY_REPLACE_NEWLINE))?;
                for split_p in p.split(DUMMY_REPLACE_NEWLINE) {
                    parsed.push(split_p.to_string());
                }
            }
            Argument::Ruled { rules, value } => {
                if validate_rules(rules, java_arch, true) {
                    match value {
                        ArgumentValue::Single(arg) => {
                            parsed.push(parse_function(arg)?);
                        }
                        ArgumentValue::Many(args) => {
                            for arg in args {
                                parsed.push(parse_function(arg)?);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HashMap, Library, Path, SidedDataEntry, ZGC_MIN_CORES, ZGC_MIN_HEAP_MB,
        append_profile_game_arguments, classpaths, drop_repeated_arguments, flag_supported,
        get_library, is_collector_flag, java_arguments, manifest_main_class, minecraft_arguments,
        performance_flags, processor_arguments, split_custom_args, uses_legacy_launch,
    };
    use oneclient_common::Resolution;

    #[test]
    fn blank_input_contributes_nothing() {
        assert!(split_custom_args("").is_empty());
        assert!(split_custom_args("   \t ").is_empty());
    }

    #[test]
    fn each_flag_becomes_its_own_argument() {
        assert_eq!(
            split_custom_args("-XX:+UseG1GC  -Xms2G"),
            vec!["-XX:+UseG1GC", "-Xms2G"]
        );
    }

    #[test]
    fn quotes_hold_a_value_with_spaces_together() {
        assert_eq!(
            split_custom_args(r#"-Dname="My Server" -Xss1M"#),
            vec!["-Dname=My Server", "-Xss1M"]
        );
    }

    #[test]
    fn game_arguments_are_split_after_fullscreen() {
        let mut args = ["--username", "Steve", "--width", "854", "--height", "480"]
            .map(String::from)
            .to_vec();
        append_profile_game_arguments(
            &mut args,
            Some(true),
            Some("--tracy  --tracyNoImages --width 1920 --fullscreen"),
        );
        assert_eq!(
            args,
            vec![
                "--username",
                "Steve",
                "--height",
                "480",
                "--tracy",
                "--tracyNoImages",
                "--width",
                "1920",
                "--fullscreen"
            ]
        );
    }

    #[test]
    fn an_empty_quoted_value_survives() {
        assert_eq!(split_custom_args(r#"-Dempty="""#), vec!["-Dempty="]);
    }

    fn flags(java_major: u32, java_arch: &str, mem_max: u32) -> Vec<String> {
        performance_flags(java_major, java_arch, mem_max, 65536, 16, &[])
    }

    fn custom(args: &str) -> Vec<String> {
        split_custom_args(args)
    }

    #[test]
    fn a_java_8_runtime_gets_g1() {
        let j8 = flags(8, "amd64", 4096);
        assert_eq!(j8.first().unwrap(), "-Xms512M");
        assert!(j8.contains(&"-XX:+UseG1GC".to_string()));
    }

    #[test]
    fn the_versions_told_to_upgrade_still_get_a_tuned_collector() {
        for major in [9, 11, 17, 20] {
            let flags = flags(major, "amd64", 4096);
            assert!(
                flags.contains(&"-XX:+UseG1GC".to_string()),
                "java {major} should still be tuned, it is what old packs run on"
            );
            assert!(
                !flags.iter().any(|f| f.contains("UseZGC")),
                "java {major} predates the generational ZGC we would want"
            );
        }
    }

    #[test]
    fn a_32_bit_runtime_never_gets_zgc() {
        for arch in ["x86", "arm", "i386", "unknown"] {
            let flags = flags(25, arch, 16384);
            assert!(
                !flags.iter().any(|f| f.contains("UseZGC")),
                "{arch} must not select a collector it cannot load"
            );
            assert!(
                !flags.contains(&"-XX:+UseCompactObjectHeaders".to_string()),
                "{arch} has no compact headers to enable"
            );
            assert!(flags.contains(&"-XX:+UseG1GC".to_string()));
        }
    }

    #[test]
    fn a_small_heap_gets_g1_rather_than_zgc() {
        for mem in [2048, 4096, ZGC_MIN_HEAP_MB - 1] {
            let flags = flags(21, "amd64", mem);
            assert!(
                !flags.iter().any(|f| f.contains("UseZGC")),
                "{mem}M is not enough heap for ZGC to stay ahead of a modded client"
            );
            assert!(flags.contains(&"-XX:+UseG1GC".to_string()));
        }
    }

    #[test]
    fn a_large_heap_still_gets_zgc() {
        for mem in [ZGC_MIN_HEAP_MB, 12288, 16384] {
            let flags = flags(21, "amd64", mem);
            assert!(flags.contains(&"-XX:+UseZGC".to_string()));
            assert!(flags.contains(&format!("-XX:SoftMaxHeapSize={}M", mem / 2)));
            assert!(
                !flags.contains(&"-XX:+UseG1GC".to_string()),
                "only one collector may be selected"
            );
        }
    }

    #[test]
    fn a_large_heap_without_spare_ram_gets_g1() {
        for (mem, total) in [(8192, 16384), (8806, 17408), (12288, 32000)] {
            let flags = performance_flags(25, "amd64", mem, total, 16, &[]);
            assert!(
                !flags.iter().any(|f| f.contains("UseZGC")),
                "{mem}M on {total}M"
            );
            assert!(flags.contains(&"-XX:+UseG1GC".to_string()));
        }
    }

    #[test]
    fn a_low_core_machine_gets_g1_rather_than_zgc() {
        let flags = performance_flags(21, "amd64", 16384, 65536, ZGC_MIN_CORES - 1, &[]);
        assert!(!flags.iter().any(|f| f.contains("UseZGC")));
        assert!(flags.contains(&"-XX:+UseG1GC".to_string()));

        let flags = performance_flags(21, "amd64", 16384, 65536, ZGC_MIN_CORES, &[]);
        assert!(flags.contains(&"-XX:+UseZGC".to_string()));
    }

    #[test]
    fn the_collector_is_selected_but_not_sized() {
        for mem in [2048, 4096, 8192, 16384] {
            let flags = flags(17, "amd64", mem);
            assert_eq!(
                flags,
                vec![
                    "-Xms512M".to_string(),
                    "-XX:+UseG1GC".to_string(),
                    "-XX:+ParallelRefProcEnabled".to_string(),
                    "-XX:MaxGCPauseMillis=50".to_string(),
                    "-XX:+ExplicitGCInvokesConcurrent".to_string(),
                ],
                "{mem}M should get no hand-picked sizing"
            );
        }
    }

    #[test]
    fn a_collector_in_the_custom_arguments_replaces_ours() {
        for arg in [
            "-XX:+UseG1GC",
            "-XX:+UseZGC",
            "-XX:+UseSerialGC",
            "-XX:+UseShenandoahGC",
            "-XX:-UseG1GC",
        ] {
            let flags = performance_flags(21, "amd64", 16384, 65536, 16, &custom(arg));
            assert!(
                !flags.iter().any(|f| is_collector_flag(f)),
                "{arg} should leave the collector entirely to the user"
            );
            assert!(
                !flags.iter().any(|f| f.starts_with("-XX:G1")),
                "{arg} should not be tuned for a collector we did not select"
            );
            assert_eq!(
                flags,
                vec!["-Xms512M"],
                "{arg} should leave only the collector-independent flags"
            );
        }
    }

    #[test]
    fn a_custom_heap_limit_drops_our_soft_max() {
        for arg in ["-Xmx2048M", "-XX:MaxHeapSize=2g", "-XX:SoftMaxHeapSize=1g"] {
            let flags = performance_flags(21, "amd64", 16384, 65536, 16, &custom(arg));
            assert!(flags.contains(&"-XX:+UseZGC".to_string()));
            assert!(
                !flags.iter().any(|f| f.starts_with("-XX:SoftMaxHeapSize")),
                "{arg} should leave the soft limit to the user"
            );
        }
    }

    #[test]
    fn a_custom_collector_keeps_compact_headers() {
        for major in [24, 25] {
            let flags = performance_flags(major, "amd64", 4096, 65536, 16, &custom("-XX:+UseG1GC"));
            assert!(!flags.contains(&"-XX:+UseG1GC".to_string()));
            assert!(flags.contains(&"-XX:+UseCompactObjectHeaders".to_string()));
            assert_eq!(
                flags.contains(&"-XX:+UnlockExperimentalVMOptions".to_string()),
                major == 24
            );
        }
    }

    #[test]
    fn unrelated_custom_arguments_leave_the_collector_alone() {
        let flags = performance_flags(21, "amd64", 4096, 65536, 16, &custom("-Dfoo=bar -Xss1M"));
        assert!(flags.contains(&"-XX:+UseG1GC".to_string()));
    }

    #[test]
    fn zgc_is_asked_for_a_young_generation_only_before_23() {
        assert!(flags(21, "amd64", 16384).contains(&"-XX:+ZGenerational".to_string()));
        assert!(flags(22, "aarch64", 16384).contains(&"-XX:+ZGenerational".to_string()));
        assert!(!flags(23, "amd64", 16384).contains(&"-XX:+ZGenerational".to_string()));
        assert!(!flags(25, "amd64", 16384).contains(&"-XX:+ZGenerational".to_string()));
    }

    #[test]
    fn compact_headers_arrive_on_24_whichever_collector_is_chosen() {
        for major in [21, 23] {
            assert!(
                !flags(major, "amd64", 16384).contains(&"-XX:+UseCompactObjectHeaders".to_string()),
                "java {major} predates compact object headers"
            );
        }

        for mem in [4096, 16384] {
            let j24 = flags(24, "amd64", mem);
            let unlock = j24
                .iter()
                .position(|f| f == "-XX:+UnlockExperimentalVMOptions")
                .expect("24 needs the unlock flag");
            let compact = j24
                .iter()
                .position(|f| f == "-XX:+UseCompactObjectHeaders")
                .expect("24 supports compact headers");
            assert!(
                unlock < compact,
                "the unlock flag must precede the option it unlocks"
            );
        }

        let j25_zgc = flags(25, "amd64", 16384);
        assert!(j25_zgc.contains(&"-XX:+UseCompactObjectHeaders".to_string()));
        assert!(!j25_zgc.contains(&"-XX:+UnlockExperimentalVMOptions".to_string()));

        assert!(flags(25, "amd64", 4096).contains(&"-XX:+UseCompactObjectHeaders".to_string()));
    }

    #[test]
    fn every_experimental_option_sits_after_the_unlock() {
        const EXPERIMENTAL: [&str; 1] = ["-XX:+UseCompactObjectHeaders"];

        for major in [8, 17, 21, 24, 25] {
            for mem in [4096, 16384] {
                let flags = flags(major, "amd64", mem);
                let Some(unlock) = flags
                    .iter()
                    .position(|f| f == "-XX:+UnlockExperimentalVMOptions")
                else {
                    assert!(
                        !flags
                            .iter()
                            .any(|f| EXPERIMENTAL.iter().any(|e| f.starts_with(e))
                                && !(major >= 25 && f == "-XX:+UseCompactObjectHeaders")),
                        "java {major} at {mem}M emits an experimental option with no unlock"
                    );
                    continue;
                };

                for (i, flag) in flags.iter().enumerate() {
                    if EXPERIMENTAL.iter().any(|e| flag.starts_with(e)) {
                        assert!(
                            unlock < i,
                            "java {major} at {mem}M puts {flag} before the unlock"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn string_deduplication_is_never_added() {
        for major in [7, 8, 17, 21, 24, 25] {
            assert!(
                !flags(major, "amd64", 4096).contains(&"-XX:+UseStringDeduplication".to_string()),
                "java {major} should not be told to deduplicate strings"
            );
        }
    }

    #[test]
    fn a_modern_runtime_gets_the_full_set() {
        assert_eq!(
            flags(25, "aarch64", 16384),
            vec![
                "-Xms512M",
                "-XX:+UseZGC",
                "-XX:SoftMaxHeapSize=8192M",
                "-XX:+UseCompactObjectHeaders"
            ]
        );
    }

    #[test]
    fn a_tiny_profile_never_starts_above_its_ceiling() {
        assert_eq!(
            flags(21, "amd64", 256),
            vec![
                "-Xms256M",
                "-XX:+UseG1GC",
                "-XX:+ParallelRefProcEnabled",
                "-XX:MaxGCPauseMillis=50",
                "-XX:+ExplicitGCInvokesConcurrent",
            ],
            "a start size above the maximum is refused by the JVM outright"
        );
    }

    #[test]
    fn a_java_7_runtime_is_left_untouched() {
        assert_eq!(flags(7, "amd64", 4096), vec!["-Xms512M"]);
    }

    fn install_jars(tag: &str, jars: &[&str]) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(tag);
        for jar in jars {
            let path = dir.join(jar);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
        }
        let client = dir.join("client.jar");
        std::fs::write(&client, b"").unwrap();
        (dir, client)
    }

    #[test]
    fn a_legacy_asm_bundle_loses_to_the_split_modules() {
        let libraries: Vec<Library> = serde_json::from_str(
            r#"[
                { "name": "org.ow2.asm:asm-all:4.1" },
                { "name": "org.ow2.asm:asm:9.10.1" },
                { "name": "org.ow2.asm:asm-tree:9.10.1" },
                { "name": "net.minecraft:launchwrapper:1.5" }
            ]"#,
        )
        .unwrap();

        let (dir, client) = install_jars(
            "oneclient-classpath-asm-all",
            &[
                "org/ow2/asm/asm-all/4.1/asm-all-4.1.jar",
                "org/ow2/asm/asm/9.10.1/asm-9.10.1.jar",
                "org/ow2/asm/asm-tree/9.10.1/asm-tree-9.10.1.jar",
                "net/minecraft/launchwrapper/1.5/launchwrapper-1.5.jar",
            ],
        );

        let cp = classpaths(&dir, &libraries, &client, "x86", false).unwrap();

        assert!(
            !cp.contains("asm-all-4.1.jar"),
            "fabric aborts on two copies of org/objectweb/asm/ClassReader.class: {cp}"
        );
        assert!(cp.contains("asm-9.10.1.jar"), "{cp}");
        assert!(cp.contains("asm-tree-9.10.1.jar"), "{cp}");
        assert!(cp.contains("launchwrapper-1.5.jar"), "{cp}");
    }

    #[test]
    fn a_legacy_asm_bundle_stays_when_nothing_supersedes_it() {
        let libraries: Vec<Library> = serde_json::from_str(
            r#"[
                { "name": "org.ow2.asm:asm-all:4.1" },
                { "name": "net.minecraft:launchwrapper:1.5" }
            ]"#,
        )
        .unwrap();

        let (dir, client) = install_jars(
            "oneclient-classpath-asm-only",
            &[
                "org/ow2/asm/asm-all/4.1/asm-all-4.1.jar",
                "net/minecraft/launchwrapper/1.5/launchwrapper-1.5.jar",
            ],
        );

        let cp = classpaths(&dir, &libraries, &client, "x86", false).unwrap();

        assert!(cp.contains("asm-all-4.1.jar"), "{cp}");
    }

    #[test]
    fn a_newer_bundle_does_not_outrank_an_older_split_module() {
        let libraries: Vec<Library> = serde_json::from_str(
            r#"[
                { "name": "org.ow2.asm:asm-debug-all:5.2" },
                { "name": "org.ow2.asm:asm:5.0.3" }
            ]"#,
        )
        .unwrap();

        let (dir, client) = install_jars(
            "oneclient-classpath-asm-debug",
            &[
                "org/ow2/asm/asm-debug-all/5.2/asm-debug-all-5.2.jar",
                "org/ow2/asm/asm/5.0.3/asm-5.0.3.jar",
            ],
        );

        let cp = classpaths(&dir, &libraries, &client, "x86", false).unwrap();

        assert!(!cp.contains("asm-debug-all"), "{cp}");
        assert!(cp.contains("asm-5.0.3.jar"), "{cp}");
    }

    #[test]
    fn a_missing_classpath_jar_names_the_library_it_could_not_find() {
        let libraries: Vec<Library> = serde_json::from_str(
            r#"[
                { "name": "net.fabricmc:fabric-loader:0.19.5" },
                { "name": "net.fabricmc:intermediary:1.8.9" }
            ]"#,
        )
        .unwrap();

        let dir = std::env::temp_dir().join("oneclient-classpath-missing");
        let present = dir.join("net/fabricmc/fabric-loader/0.19.5/fabric-loader-0.19.5.jar");
        std::fs::create_dir_all(present.parent().unwrap()).unwrap();
        std::fs::write(&present, b"").unwrap();
        let client = dir.join("client.jar");
        std::fs::write(&client, b"").unwrap();

        let err = classpaths(&dir, &libraries, &client, "x86", false)
            .expect_err("a jar that never downloaded must not reach the jvm as a silent gap");
        let message = err.to_string();

        assert!(
            message.contains("net.fabricmc:intermediary:1.8.9"),
            "{message}"
        );
        assert!(message.contains("intermediary-1.8.9.jar"), "{message}");
    }

    #[test]
    fn a_tolerated_missing_library_keeps_its_expected_path() {
        let dir = std::env::temp_dir().join("oneclient-library-tolerated");
        let path = get_library(&dir, "net.fabricmc:intermediary:1.8.9", true)
            .expect("allow_missing hands back the path it would have used");

        assert!(path.ends_with("intermediary-1.8.9.jar"), "{path}");
    }

    #[test]
    fn a_natives_only_library_is_not_a_classpath_entry() {
        let libraries: Vec<Library> = serde_json::from_str(
            r#"[
                { "name": "net.fabricmc:fabric-loader:0.19.5" },
                { "name": "org.lwjgl.lwjgl:lwjgl:2.9.4+legacyfabric.15",
                  "downloads": { "artifact": { "sha1": "a", "size": 1, "url": "https://maven.legacyfabric.net/lwjgl.jar" } } },
                { "name": "org.lwjgl.lwjgl:lwjgl-platform:2.9.4+legacyfabric.15",
                  "downloads": { "classifiers": { "natives-osx": { "sha1": "b", "size": 2, "url": "https://maven.legacyfabric.net/natives-osx.jar" } } },
                  "natives": { "osx": "natives-osx" } }
            ]"#,
        )
        .unwrap();

        let dir = std::env::temp_dir().join("oneclient-classpath-test");
        let client = dir.join("client.jar");
        for lib in [
            "net/fabricmc/fabric-loader/0.19.5/fabric-loader-0.19.5.jar",
            "org/lwjgl/lwjgl/lwjgl/2.9.4+legacyfabric.15/lwjgl-2.9.4+legacyfabric.15.jar",
        ] {
            let path = dir.join(lib);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
        }
        std::fs::write(&client, b"").unwrap();

        let cp = classpaths(&dir, &libraries, &client, "x86", false)
            .expect("a jar that was never downloaded must not fail the launch");
        assert!(!cp.contains("lwjgl-platform"));
        assert!(cp.contains("fabric-loader") && cp.contains("lwjgl-2.9.4"));
    }

    #[test]
    fn custom_flags_newer_than_the_java_are_dropped() {
        assert!(!flag_supported("-XX:+UseCompactObjectHeaders", 21));
        assert!(!flag_supported("-XX:-UseCompactObjectHeaders", 23));
        assert!(flag_supported("-XX:+UseCompactObjectHeaders", 24));
        assert!(!flag_supported("-XX:+ZGenerational", 17));
        assert!(flag_supported("-XX:+ZGenerational", 21));
        assert!(flag_supported("-XX:+ZGenerational", 25));
        assert!(!flag_supported("-XX:+ZGenerational", 26));
        assert!(flag_supported("-XX:+UnlockExperimentalVMOptions", 8));
        assert!(flag_supported("-Dfoo=UseCompactObjectHeaders", 8));

        let natives = std::env::temp_dir();
        let args = java_arguments(
            None,
            &natives,
            &natives,
            "/libs/client.jar",
            "1.21.11",
            4096,
            "-XX:+UseCompactObjectHeaders".to_string(),
            "amd64",
            21,
        )
        .unwrap();
        assert!(!args.contains(&"-XX:+UseCompactObjectHeaders".to_string()));
    }

    #[test]
    fn loader_flags_newer_than_the_java_are_dropped() {
        let loader_jvm: Vec<interfrost::api::minecraft::Argument> = serde_json::from_str(
            r#"["-Dfabric.gameVersion=1.8.9", "-XX:+UnlockDiagnosticVMOptions", "-XX:-UseBASE64Intrinsics"]"#,
        )
        .unwrap();
        let natives = std::env::temp_dir();
        let launch = |java_major| {
            java_arguments(
                Some(&loader_jvm),
                &natives,
                &natives,
                "/libs/fabric-loader.jar",
                "1.8.9",
                2048,
                String::new(),
                "amd64",
                java_major,
            )
            .unwrap()
        };
        let flag = "-XX:-UseBASE64Intrinsics".to_string();

        for java_major in [8, 10] {
            let args = launch(java_major);
            assert!(!args.contains(&flag), "java {java_major}");
            assert!(args.contains(&"-Dfabric.gameVersion=1.8.9".to_string()));
            assert!(args.contains(&"-XX:+UnlockDiagnosticVMOptions".to_string()));
        }
        for java_major in [11, 25] {
            assert!(launch(java_major).contains(&flag), "java {java_major}");
        }
    }

    #[test]
    fn a_loader_on_a_legacy_version_still_gets_a_classpath() {
        // ornithe's manifest declares two -D flags and nothing else
        // 1.8.9 has no `arguments` block to supply -cp or the natives path
        let loader_jvm: Vec<interfrost::api::minecraft::Argument> = serde_json::from_str(
            r#"["-Dfabric.fixPackageAccess=true", "-Dfabric.gameVersion=1.8.9"]"#,
        )
        .unwrap();
        let natives = std::env::temp_dir();

        let args = java_arguments(
            Some(&loader_jvm),
            &natives,
            &natives,
            "/libs/fabric-loader.jar",
            "1.8.9",
            2048,
            String::new(),
            "arm64",
            21,
        )
        .unwrap();

        assert!(args.contains(&"-Dfabric.fixPackageAccess=true".to_string()));
        let cp = args.iter().position(|a| a == "-cp").expect("no classpath");
        assert_eq!(args[cp + 1], "/libs/fabric-loader.jar");
        assert!(args.iter().any(|a| a.starts_with("-Djava.library.path=")));
    }

    #[test]
    fn an_osx_ruled_loader_flag_reaches_the_jvm_only_on_macos() {
        let loader_jvm: Vec<interfrost::api::minecraft::Argument> = serde_json::from_str(
            r#"["-Dfabric.fixPackageAccess=true", "-Dfabric.gameVersion=1.8.9",
                {"rules": [{"action": "allow", "os": {"name": "osx"}}], "value": "-XstartOnFirstThread"}]"#,
        )
        .unwrap();
        let natives = std::env::temp_dir();

        let args = java_arguments(
            Some(&loader_jvm),
            &natives,
            &natives,
            "/libs/fabric-loader.jar",
            "1.8.9",
            2048,
            String::new(),
            "aarch64",
            25,
        )
        .unwrap();

        assert_eq!(
            args.contains(&"-XstartOnFirstThread".to_string()),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn a_loader_game_argument_does_not_replace_the_legacy_string() {
        let loader_game: Vec<interfrost::api::minecraft::Argument> =
            serde_json::from_str(r#"["--fabric"]"#).unwrap();
        let dir = std::env::temp_dir();

        let args = minecraft_arguments(
            Some(&loader_game),
            Some("--username ${auth_player_name} --gameDir ${game_directory}"),
            "token",
            "player",
            uuid::Uuid::nil(),
            "1.8.9",
            "1.8",
            &dir,
            &dir,
            interfrost::api::minecraft::VersionType::Release,
            Resolution::default(),
            "arm64",
        )
        .unwrap();

        assert_eq!(args.first().unwrap(), "--username");
        assert_eq!(args[1], "player");
        assert_eq!(args.last().unwrap(), "--fabric");
    }

    #[test]
    fn a_legacy_version_gets_the_profile_resolution() {
        let dir = std::env::temp_dir();

        let args = minecraft_arguments(
            None,
            Some("--username ${auth_player_name}"),
            "token",
            "player",
            uuid::Uuid::nil(),
            "1.8.9",
            "1.8",
            &dir,
            &dir,
            interfrost::api::minecraft::VersionType::Release,
            Resolution::new(1280, 720),
            "arm64",
        )
        .unwrap();

        assert_eq!(
            args,
            ["--username", "player", "--width", "1280", "--height", "720"]
        );
    }

    #[test]
    fn a_loader_repeating_the_legacy_string_is_not_passed_twice() {
        let loader_game: Vec<interfrost::api::minecraft::Argument> = serde_json::from_str(
            r#"["--username", "${auth_player_name}", "--gameDir", "${game_directory}",
                "--tweakClass", "net.minecraftforge.fml.common.launcher.FMLTweaker"]"#,
        )
        .unwrap();
        let dir = std::env::temp_dir();

        let args = minecraft_arguments(
            Some(&loader_game),
            Some(
                "--username ${auth_player_name} --gameDir ${game_directory}                  --tweakClass net.minecraftforge.fml.common.launcher.FMLTweaker",
            ),
            "token",
            "player",
            uuid::Uuid::nil(),
            "1.11",
            "1.11",
            &dir,
            &dir,
            interfrost::api::minecraft::VersionType::Release,
            Resolution::default(),
            "arm64",
        )
        .unwrap();

        assert_eq!(args.iter().filter(|a| *a == "--gameDir").count(), 1);
        assert_eq!(args.iter().filter(|a| *a == "--username").count(), 1);
        assert_eq!(args.iter().filter(|a| *a == "--tweakClass").count(), 1);
    }

    #[test]
    fn an_embedded_placeholder_keeps_its_surrounding_text() {
        let mut data = HashMap::new();
        data.insert(
            "ROOT".to_string(),
            SidedDataEntry {
                client: "/meta".to_string(),
                server: String::new(),
            },
        );
        data.insert(
            "BINPATCH".to_string(),
            SidedDataEntry {
                client: "/meta/libraries/patch.lzma".to_string(),
                server: String::new(),
            },
        );

        let args = [
            "--task",
            "PROCESS_MINECRAFT_JAR",
            "--extract-libraries-to",
            "{ROOT}/libraries/",
            "--apply-patches",
            "{BINPATCH}",
        ];

        let parsed = processor_arguments(Path::new("/libs"), &args, &data).unwrap();

        assert_eq!(parsed.len(), args.len());
        assert_eq!(parsed[3], "/meta/libraries/");
        assert_eq!(parsed[4], "--apply-patches");
        assert_eq!(parsed[5], "/meta/libraries/patch.lzma");
    }

    #[test]
    fn an_unknown_placeholder_is_left_alone_rather_than_dropped() {
        let data: HashMap<String, SidedDataEntry> = HashMap::new();
        let args = ["--flag", "{NOPE}", "--after"];

        let parsed = processor_arguments(Path::new("/libs"), &args, &data).unwrap();

        assert_eq!(parsed, vec!["--flag", "{NOPE}", "--after"]);
    }

    #[test]
    fn distinct_tweakers_both_survive() {
        let mut args = vec![
            "--tweakClass".to_string(),
            "forge.FMLTweaker".to_string(),
            "--tweakClass".to_string(),
            "optifine.OptiFineTweaker".to_string(),
            "--gameDir".to_string(),
            "/games".to_string(),
            "--gameDir".to_string(),
            "/games".to_string(),
        ];

        drop_repeated_arguments(&mut args);

        assert_eq!(args.iter().filter(|a| *a == "--tweakClass").count(), 2);
        assert_eq!(args.iter().filter(|a| *a == "--gameDir").count(), 1);
    }

    #[test]
    fn only_vanilla_pre_1_6_uses_legacy_launch() {
        let launch = "net.minecraft.launchwrapper.Launch";
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(uses_legacy_launch(
            launch,
            "pre-1.6",
            &args("Player token --gameDir /game")
        ));
        assert!(!uses_legacy_launch(
            launch,
            "pre-1.6",
            &args("Player token --gameDir /game --tweakClass custom.Tweaker")
        ));
    }

    #[test]
    fn the_classpath_keeps_the_library_order_with_the_client_last() {
        let names = ["zeta", "alpha", "mid", "beta", "omega", "gamma"];
        let libraries: Vec<Library> = names
            .iter()
            .map(|name| {
                serde_json::from_str(&format!(r#"{{ "name": "com.example:{name}:1.0" }}"#)).unwrap()
            })
            .collect();
        let dir = polyio::testing::ScratchDir::new("classpath-order");
        for name in names {
            let path = dir.join(format!("com/example/{name}/1.0/{name}-1.0.jar"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
        }
        let client = dir.join("client.jar");
        std::fs::write(&client, b"").unwrap();

        let cp = classpaths(dir.path(), &libraries, &client, "x86", false).unwrap();
        let found: Vec<String> = cp
            .split(oneclient_common::constants::CLASSPATH_SEPARATOR)
            .map(|jar| {
                let name = Path::new(jar).file_stem().unwrap().to_string_lossy();
                name.trim_end_matches("-1.0").to_string()
            })
            .collect();

        assert_eq!(
            found,
            ["zeta", "alpha", "mid", "beta", "omega", "gamma", "client"]
        );
    }

    #[test]
    fn a_ruled_argument_keeps_the_spaces_in_its_value() {
        // Both shapes are copied from Mojang's and Fabric's manifests
        let jvm: Vec<interfrost::api::minecraft::Argument> = serde_json::from_str(
            r#"[
                { "rules": [{ "action": "allow" }],
                  "value": ["-Dos.name=Windows 10", "-Dos.version=10.0"] },
                "-DFabricMcEmu= net.minecraft.client.main.Main "
            ]"#,
        )
        .unwrap();
        let dir = std::env::temp_dir();

        let args = java_arguments(
            Some(&jvm),
            &dir,
            &dir,
            "/libs/client.jar",
            "1.21",
            2048,
            String::new(),
            "amd64",
            21,
        )
        .unwrap();

        assert_eq!(
            args[..3],
            [
                "-Dos.name=Windows 10",
                "-Dos.version=10.0",
                "-DFabricMcEmu=net.minecraft.client.main.Main",
            ]
        );
    }

    #[test]
    fn a_main_class_wrapped_onto_the_next_line_is_read_whole() {
        let wrapped = "Manifest-Version: 1.0\r\n\
                       Main-Class: com.example.installer.processors.with.a.long.package.name.Co\r\n \
                       nsoleTool\r\nBuilt-By: ci\r\n";
        assert_eq!(
            manifest_main_class(wrapped).as_deref(),
            Some("com.example.installer.processors.with.a.long.package.name.ConsoleTool")
        );
        assert_eq!(
            manifest_main_class("Main-Class: a.Main\n").as_deref(),
            Some("a.Main")
        );
        assert_eq!(manifest_main_class("Manifest-Version: 1.0\n"), None);
    }
}
