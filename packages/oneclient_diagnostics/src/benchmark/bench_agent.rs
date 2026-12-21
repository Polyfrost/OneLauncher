#![allow(deprecated)]

use std::fs;
use std::path::{Path, PathBuf};

use async_zip::base::read::seek::ZipFileReader;
use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use oneclient_common::domain::GameLoader;
use serde::{Deserialize, Serialize};

pub const BENCHMARK_AGENT_DIR_NAME: &str = ".oneclient_diag";
pub const BENCHMARK_AGENT_JAR_NAME: &str = "oneclient-diag-benchmark.jar";
pub const SPARK_JAVAAGENT_JAR_NAME: &str = "spark-premain-agent.jar";
pub const BENCHMARK_AGENT_CONFIG_FILE: &str = "oneclient_diag_bench.json";
pub const BENCHMARK_TELEMETRY_FILE: &str = "oneclient_diag_telemetry.json";

/// Compiled and packaged diagnostic helper mod / agent (`Java 17` bytecode):
/// - Auto-bypasses `BackupConfirmScreen` ("Worlds using Experimental Settings are not supported",
///   "Missing content detected!", upgrade backup confirmation) via Mixin + screen child fallback
/// - Auto-accepts `ConfirmExperimentalFeaturesScreen` and `DatapackLoadFailureScreen`
/// - Records rendered frame times (Avg FPS + 1% low FPS), IntegratedServer MSPT, peak heap,
///   and GC pause duration across a warmup + 30s capture window
/// - Triggers `/spark profiler start` + `/spark profiler stop` when Spark is present
/// - Exits cleanly via `Minecraft.getInstance().stop()` once capture finishes
pub const BENCHMARK_AGENT_JAR_BYTES: &[u8] =
    include_bytes!("../../assets/oneclient-diag-benchmark.jar");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedBenchmarkAgent {
    pub jar_path: PathBuf,
    pub spark_agent_jar_path: Option<PathBuf>,
    pub config_path: PathBuf,
    pub telemetry_path: PathBuf,
    pub jvm_args: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecordedPassTelemetry {
    #[serde(default)]
    pub pass_id: Option<String>,
    #[serde(default)]
    pub frames_sampled: Option<u64>,
    #[serde(default)]
    pub avg_fps: Option<f32>,
    #[serde(default)]
    pub one_percent_low_fps: Option<f32>,
    #[serde(default)]
    pub zero_point_one_percent_low_fps: Option<f32>,
    #[serde(default)]
    pub frame_time_p95_ms: Option<f32>,
    #[serde(default)]
    pub frame_time_p99_ms: Option<f32>,
    #[serde(default)]
    pub stutter_count_33ms: Option<u32>,
    #[serde(default)]
    pub stutter_count_50ms: Option<u32>,
    #[serde(default)]
    pub mspt_avg: Option<f32>,
    #[serde(default)]
    pub gc_pause_ms_max: Option<f32>,
    #[serde(default)]
    pub peak_heap_mb: Option<u32>,
    #[serde(default)]
    pub f3_debug_lines: Vec<String>,
}

/// Builds a lightweight `-javaagent` wrapper JAR from the active Spark JAR by extracting Spark's
/// shaded `Installer.class` (`me.lucko.spark.lib.bytebuddy.agent.Installer` or
/// `net.bytebuddy.agent.Installer`) and writing a valid `META-INF/MANIFEST.MF` with `Premain-Class`.
///
/// This prevents JVM startup crashes on raw `spark-*.jar` archives that omit `Premain-Class` while
/// pre-installing ByteBuddy's `Instrumentation` handle before mods initialize.
pub fn prepare_spark_javaagent_from_jar(
    spark_jar_path: &Path,
    staging_dir: &Path,
) -> Option<PathBuf> {
    if !spark_jar_path.is_file() {
        return None;
    }
    let spark_bytes = fs::read(spark_jar_path).ok()?;

    let (installer_entry, installer_bytes): (String, Vec<u8>) = futures_lite::future::block_on(async {
        let cursor = futures_lite::io::Cursor::new(&spark_bytes);
        let mut reader = ZipFileReader::new(cursor).await.ok()?;
        let mut target_idx: Option<(usize, String)> = None;
        let mut fallback_idx: Option<(usize, String)> = None;

        for (idx, stored) in reader.file().entries().iter().enumerate() {
            let Ok(name) = std::str::from_utf8(stored.filename().as_bytes()) else {
                continue;
            };
            if name == "me/lucko/spark/lib/bytebuddy/agent/Installer.class" {
                target_idx = Some((idx, name.to_string()));
                break;
            }
            if name.ends_with("/bytebuddy/agent/Installer.class") || name == "net/bytebuddy/agent/Installer.class" {
                fallback_idx = Some((idx, name.to_string()));
            }
        }

        let (idx, entry_name) = target_idx.or(fallback_idx)?;
        let mut entry_reader = reader.reader_with_entry(idx).await.ok()?;
        let mut class_bytes = Vec::new();
        entry_reader.read_to_end_checked(&mut class_bytes).await.ok()?;
        Some((entry_name, class_bytes))
    })?;

    let premain_class = installer_entry.strip_suffix(".class")?.replace('/', ".");
    let manifest = format!(
        "Manifest-Version: 1.0\r\n\
         Premain-Class: {premain_class}\r\n\
         Agent-Class: {premain_class}\r\n\
         Can-Redefine-Classes: true\r\n\
         Can-Retransform-Classes: true\r\n\
         Can-Set-Native-Method-Prefix: true\r\n\r\n"
    );

    let agent_jar_bytes: Vec<u8> = futures_lite::future::block_on(async {
        let mut writer = ZipFileWriter::new(Vec::new());
        let manifest_builder =
            ZipEntryBuilder::new("META-INF/MANIFEST.MF".into(), Compression::Stored);
        writer
            .write_entry_whole(manifest_builder, manifest.as_bytes())
            .await
            .ok()?;

        let class_builder = ZipEntryBuilder::new(installer_entry.into(), Compression::Deflate);
        writer
            .write_entry_whole(class_builder, &installer_bytes)
            .await
            .ok()?;

        writer.close().await.ok()
    })?;

    fs::create_dir_all(staging_dir).ok()?;
    let out_path = staging_dir.join(SPARK_JAVAAGENT_JAR_NAME);
    fs::write(&out_path, agent_jar_bytes).ok()?;
    Some(out_path)
}

/// Extracts [`BENCHMARK_AGENT_JAR_BYTES`] into `<game_dir>/.oneclient_diag/` and writes the
/// per-pass config file so the injected mod/agent runs headless for `warmup_secs + sample_duration_secs`.
pub fn prepare_pass_benchmark_agent(
    game_dir: &Path,
    loader: GameLoader,
    pass_id: &str,
    warmup_secs: u32,
    sample_duration_secs: u32,
) -> std::io::Result<PreparedBenchmarkAgent> {
    prepare_pass_benchmark_agent_with_spark(
        game_dir,
        loader,
        pass_id,
        warmup_secs,
        sample_duration_secs,
        None,
    )
}

/// Same as [`prepare_pass_benchmark_agent`], additionally staging `-javaagent:<spark_agent_jar>`
/// when `spark_jar_path` is provided and exposes ByteBuddy's `Installer.class`.
pub fn prepare_pass_benchmark_agent_with_spark(
    game_dir: &Path,
    loader: GameLoader,
    pass_id: &str,
    warmup_secs: u32,
    sample_duration_secs: u32,
    spark_jar_path: Option<&Path>,
) -> std::io::Result<PreparedBenchmarkAgent> {
    let agent_dir = game_dir.join(BENCHMARK_AGENT_DIR_NAME);
    fs::create_dir_all(&agent_dir)?;

    let jar_path = agent_dir.join(BENCHMARK_AGENT_JAR_NAME);
    fs::write(&jar_path, BENCHMARK_AGENT_JAR_BYTES)?;

    let spark_agent_jar_path =
        spark_jar_path.and_then(|spark_jar| prepare_spark_javaagent_from_jar(spark_jar, &agent_dir));

    let telemetry_path = game_dir.join(BENCHMARK_TELEMETRY_FILE);
    let _ = fs::remove_file(&telemetry_path);

    let config_dir = game_dir.join("config");
    fs::create_dir_all(&config_dir)?;
    let config_path = config_dir.join(BENCHMARK_AGENT_CONFIG_FILE);
    let config_json = serde_json::json!({
        "active": true,
        "pass_id": pass_id,
        "warmup_secs": warmup_secs,
        "sample_duration_secs": sample_duration_secs,
    });
    fs::write(&config_path, serde_json::to_vec_pretty(&config_json)?)?;

    let jar_display = strip_verbatim_prefix(&jar_path);
    let sanitized_pass = pass_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .collect::<String>();

    let mut args = Vec::new();
    match loader {
        GameLoader::Fabric | GameLoader::Ornithe => {
            args.push(format!("-Dfabric.addMods=\"{jar_display}\""));
        }
        GameLoader::Quilt => {
            args.push(format!("-Dloader.addMods=\"{jar_display}\""));
        }
        GameLoader::Forge | GameLoader::NeoForge | GameLoader::Vanilla => {
            args.push(format!("-javaagent:\"{jar_display}\""));
        }
    }

    if let Some(ref spark_agent) = spark_agent_jar_path {
        let spark_display = strip_verbatim_prefix(spark_agent);
        args.push(format!("-javaagent:\"{spark_display}\""));
        args.push("-XX:+IgnoreUnrecognizedVMOptions".to_string());
        args.push("-XX:+EnableDynamicAgentLoading".to_string());
    }

    args.push("-Doneclient.diag.active=true".to_string());
    if !sanitized_pass.is_empty() {
        args.push(format!("-Doneclient.diag.passId={sanitized_pass}"));
    }
    args.push(format!("-Doneclient.diag.warmupSecs={warmup_secs}"));
    args.push(format!(
        "-Doneclient.diag.durationSecs={}",
        sample_duration_secs.max(1)
    ));

    Ok(PreparedBenchmarkAgent {
        jar_path,
        spark_agent_jar_path,
        config_path,
        telemetry_path,
        jvm_args: args.join(" "),
    })
}

/// Reads `<game_dir>/oneclient_diag_telemetry.json` written by the in-game benchmark mod.
#[must_use]
pub fn read_pass_telemetry(game_dir: &Path) -> Option<RecordedPassTelemetry> {
    let path = game_dir.join(BENCHMARK_TELEMETRY_FILE);
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice::<RecordedPassTelemetry>(&bytes).ok()
}

/// Removes all temporary agent JARs, config files, and telemetry JSON artifacts from `<game_dir>`.
pub fn cleanup_benchmark_agent(game_dir: &Path) {
    let _ = fs::remove_dir_all(game_dir.join(BENCHMARK_AGENT_DIR_NAME));
    let _ = fs::remove_file(game_dir.join("config").join(BENCHMARK_AGENT_CONFIG_FILE));
    let _ = fs::remove_file(game_dir.join(BENCHMARK_TELEMETRY_FILE));
}

fn strip_verbatim_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

/// Lists entry names inside [`BENCHMARK_AGENT_JAR_BYTES`] (used for build & integrity verification).
pub fn inspect_embedded_agent_entries() -> Option<Vec<String>> {
    futures_lite::future::block_on(async {
        let cursor = futures_lite::io::Cursor::new(BENCHMARK_AGENT_JAR_BYTES);
        let reader = ZipFileReader::new(cursor).await.ok()?;
        Some(
            reader
                .file()
                .entries()
                .iter()
                .filter_map(|e| std::str::from_utf8(e.filename().as_bytes()).ok().map(str::to_string))
                .collect(),
        )
    })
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
                "oneclient_bench_agent_{label}_{}_{id}",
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
    fn embedded_benchmark_mod_jar_contains_mixins_manifest_and_classes() {
        assert!(
            BENCHMARK_AGENT_JAR_BYTES.len() > 4096,
            "embedded benchmark JAR unexpectedly small"
        );
        let entries = inspect_embedded_agent_entries().expect("valid zip bytes");
        assert!(entries.contains(&"META-INF/MANIFEST.MF".to_string()));
        assert!(entries.contains(&"fabric.mod.json".to_string()));
        assert!(entries.contains(&"oneclient_diag.mixins.json".to_string()));
        assert!(entries.contains(&"oneclient/diag/BenchAgentPremain.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/BenchModInit.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/BenchRuntime.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/mixin/BackupConfirmScreenMixin.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/mixin/BackupConfirmIntermediaryMixin.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/mixin/DatapackLoadFailureIntermediaryMixin.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/mixin/MinecraftBenchMixin.class".to_string()));
        assert!(entries.contains(&"oneclient/diag/mixin/MinecraftIntermediaryBenchMixin.class".to_string()));
        assert!(
            !entries.iter().any(|e| e.starts_with("net/minecraft/")),
            "compile-time stubs must never be packaged into the runtime JAR"
        );

        let (manifest, premain_major, runtime_major) = futures_lite::future::block_on(async {
            let mut reader = ZipFileReader::new(futures_lite::io::Cursor::new(BENCHMARK_AGENT_JAR_BYTES))
                .await
                .unwrap();
            let read_entry = |reader: &mut ZipFileReader<futures_lite::io::Cursor<&[u8]>>, name: &str| {
                reader
                    .file()
                    .entries()
                    .iter()
                    .position(|e| e.filename().as_bytes() == name.as_bytes())
                    .unwrap_or_else(|| panic!("missing entry {name}"))
            };
            let manifest_idx = read_entry(&mut reader, "META-INF/MANIFEST.MF");
            let mut er = reader.reader_with_entry(manifest_idx).await.unwrap();
            let mut manifest_bytes = Vec::new();
            er.read_to_end_checked(&mut manifest_bytes).await.unwrap();
            drop(er);

            let premain_idx = read_entry(&mut reader, "oneclient/diag/BenchAgentPremain.class");
            let mut er = reader.reader_with_entry(premain_idx).await.unwrap();
            let mut premain_bytes = Vec::new();
            er.read_to_end_checked(&mut premain_bytes).await.unwrap();
            drop(er);

            let runtime_idx = read_entry(&mut reader, "oneclient/diag/BenchRuntime.class");
            let mut er = reader.reader_with_entry(runtime_idx).await.unwrap();
            let mut runtime_bytes = Vec::new();
            er.read_to_end_checked(&mut runtime_bytes).await.unwrap();

            (
                String::from_utf8(manifest_bytes).unwrap(),
                u16::from_be_bytes([premain_bytes[6], premain_bytes[7]]),
                u16::from_be_bytes([runtime_bytes[6], runtime_bytes[7]]),
            )
        });
        assert!(manifest.contains("Premain-Class: oneclient.diag.BenchAgentPremain"));
        assert_eq!(premain_major, 52, "BenchAgentPremain must target Java 8 (classfile v52)");
        assert_eq!(runtime_major, 61, "BenchRuntime must target Java 17 (classfile v61)");
    }

    #[test]
    fn prepares_reads_and_cleans_up_benchmark_agent_and_telemetry() {
        let scratch = Scratch::new("roundtrip");
        let game_dir = scratch.path().join("My Fabric 26.3");
        fs::create_dir_all(&game_dir).unwrap();

        let prepared = prepare_pass_benchmark_agent(
            &game_dir,
            GameLoader::Fabric,
            "standard_pass_2_vanilla",
            3,
            30,
        )
        .expect("prepare agent");

        assert!(prepared.jar_path.is_file());
        assert!(prepared.config_path.is_file());
        assert!(prepared.jvm_args.contains("-Dfabric.addMods=\""));
        assert!(prepared.jvm_args.contains("-Doneclient.diag.durationSecs=30"));
        assert!(read_pass_telemetry(&game_dir).is_none());

        fs::write(
            &prepared.telemetry_path,
            br#"{
              "pass_id": "standard_pass_2_vanilla",
              "frames_sampled": 7200,
              "avg_fps": 240.0,
              "one_percent_low_fps": 175.5,
              "mspt_avg": 4.2,
              "gc_pause_ms_max": 9.0,
              "peak_heap_mb": 1024
            }"#,
        )
        .unwrap();

        let telemetry = read_pass_telemetry(&game_dir).expect("read telemetry");
        assert_eq!(telemetry.pass_id.as_deref(), Some("standard_pass_2_vanilla"));
        assert_eq!(telemetry.avg_fps, Some(240.0));
        assert_eq!(telemetry.one_percent_low_fps, Some(175.5));
        assert_eq!(telemetry.mspt_avg, Some(4.2));
        assert_eq!(telemetry.peak_heap_mb, Some(1024));

        cleanup_benchmark_agent(&game_dir);
        assert!(!prepared.jar_path.exists());
        assert!(!prepared.config_path.exists());
        assert!(!prepared.telemetry_path.exists());
    }

    #[test]
    fn prepares_valid_spark_premain_javaagent_wrapper_from_spark_jar() {
        let scratch = Scratch::new("spark_agent");
        let game_dir = scratch.path().join("Instance263");
        let mods_dir = game_dir.join("mods");
        fs::create_dir_all(&mods_dir).unwrap();

        let fake_spark_jar = mods_dir.join("spark-1.10.187-fabric.jar");
        let fake_spark_bytes: Vec<u8> = futures_lite::future::block_on(async {
            let mut writer = ZipFileWriter::new(Vec::new());
            writer
                .write_entry_whole(
                    ZipEntryBuilder::new("META-INF/MANIFEST.MF".into(), Compression::Stored),
                    b"Manifest-Version: 1.0\r\n\r\n",
                )
                .await
                .unwrap();
            writer
                .write_entry_whole(
                    ZipEntryBuilder::new(
                        "me/lucko/spark/lib/bytebuddy/agent/Installer.class".into(),
                        Compression::Stored,
                    ),
                    b"\xCA\xFE\xBA\xBEtest-installer-bytecode",
                )
                .await
                .unwrap();
            writer.close().await.unwrap()
        });
        fs::write(&fake_spark_jar, fake_spark_bytes).unwrap();

        let prepared = prepare_pass_benchmark_agent_with_spark(
            &game_dir,
            GameLoader::Fabric,
            "standard_pass_1_current",
            3,
            30,
            Some(&fake_spark_jar),
        )
        .expect("prepare with spark");

        let agent_jar = prepared
            .spark_agent_jar_path
            .as_ref()
            .expect("staged spark premain agent");
        assert!(agent_jar.is_file());
        assert!(prepared.jvm_args.contains("-javaagent:\""));
        assert!(prepared.jvm_args.contains("spark-premain-agent.jar"));

        let agent_bytes = fs::read(agent_jar).unwrap();
        let manifest_text: String = futures_lite::future::block_on(async {
            let mut reader = ZipFileReader::new(futures_lite::io::Cursor::new(&agent_bytes))
                .await
                .unwrap();
            let idx = reader
                .file()
                .entries()
                .iter()
                .position(|e| e.filename().as_bytes() == b"META-INF/MANIFEST.MF")
                .unwrap();
            let mut er = reader.reader_with_entry(idx).await.unwrap();
            let mut out = Vec::new();
            er.read_to_end_checked(&mut out).await.unwrap();
            String::from_utf8(out).unwrap()
        });
        assert!(manifest_text.contains("Premain-Class: me.lucko.spark.lib.bytebuddy.agent.Installer"));
        assert!(manifest_text.contains("Can-Retransform-Classes: true"));
    }
}
