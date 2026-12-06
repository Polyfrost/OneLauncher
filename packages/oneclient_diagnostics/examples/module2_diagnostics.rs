use std::path::PathBuf;
use std::process::ExitCode;

use oneclient_diagnostics::env_audit::hardware::collect_hardware_profile;
use oneclient_diagnostics::{
    ApiComparisonScope, BenchmarkMode, BenchmarkRunConfig, ConfigScanReport, GraphicsApiTestToggle,
    build_benchmark_plan, discover_mods_in_dir, sample_diagnostic_mod_set, scan_lunar_root,
    scan_prism_root, scan_standard_launchers,
};
use serde::Serialize;

#[derive(Serialize)]
struct Module2Preview {
    configs: ConfigScanReport,
    benchmark_plan: oneclient_diagnostics::BenchmarkPlan,
}

struct CliArgs {
    mode: BenchmarkMode,
    api_toggle: GraphicsApiTestToggle,
    api_scope: ApiComparisonScope,
    mc_version: Option<String>,
    prism_dir: Option<PathBuf>,
    lunar_dir: Option<PathBuf>,
    mods_dir: Option<PathBuf>,
    as_json: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            api_scope: ApiComparisonScope::BaselineOnly,
            mc_version: None,
            prism_dir: None,
            lunar_dir: None,
            mods_dir: None,
            as_json: false,
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage: cargo run -p oneclient_diagnostics --example module2_diagnostics -- [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --mode <standard|advanced>  Benchmark sequence mode (default: standard)\n\
         \x20 --api <auto|opengl|vulkan>  Graphics API testing toggle (default: auto)\n\
         \x20 --mc-version <VERSION>      Target Minecraft version (e.g. 26.2 or 1.21.1)\n\
         \x20 --mirror-api-passes         Run every pass under both OpenGL and Vulkan\n\
         \x20 --prism-dir <PATH>          Scan an explicit Prism Launcher root\n\
         \x20 --lunar-dir <PATH>          Scan an explicit Lunar Client root\n\
         \x20 --mods-dir <PATH>           Discover mods from a specific mods/ directory\n\
         \x20 --json                      Output structured JSON\n\
         \x20 -h, --help                  Show this help message"
    );
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut cli = CliArgs::default();
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--json" => cli.as_json = true,
            "--mirror-api-passes" => cli.api_scope = ApiComparisonScope::MirrorAllPasses,
            "--mode" => {
                let value = args.next().ok_or_else(|| "missing value for --mode".to_string())?;
                cli.mode = match value.to_ascii_lowercase().as_str() {
                    "standard" => BenchmarkMode::Standard,
                    "advanced" => BenchmarkMode::AdvancedDiagnostics,
                    other => return Err(format!("invalid --mode '{other}' (expected standard|advanced)")),
                };
            }
            "--api" => {
                let value = args.next().ok_or_else(|| "missing value for --api".to_string())?;
                cli.api_toggle = match value.to_ascii_lowercase().as_str() {
                    "auto" => GraphicsApiTestToggle::Auto,
                    "opengl" | "gl" => GraphicsApiTestToggle::ForceOpenGlOnly,
                    "vulkan" | "vk" => GraphicsApiTestToggle::ForceEnableVulkanComparison,
                    other => return Err(format!("invalid --api '{other}' (expected auto|opengl|vulkan)")),
                };
            }
            "--mc-version" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --mc-version".to_string())?;
                cli.mc_version = Some(value);
            }
            "--prism-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --prism-dir".to_string())?;
                cli.prism_dir = Some(PathBuf::from(value));
            }
            "--lunar-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --lunar-dir".to_string())?;
                cli.lunar_dir = Some(PathBuf::from(value));
            }
            "--mods-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --mods-dir".to_string())?;
                cli.mods_dir = Some(PathBuf::from(value));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Some(cli))
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(Some(cli)) => cli,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}\n");
            print_usage();
            return ExitCode::from(2);
        }
    };

    let configs = if cli.prism_dir.is_some() || cli.lunar_dir.is_some() {
        let mut scanned_roots = Vec::new();
        let mut instances = Vec::new();
        if let Some(prism) = &cli.prism_dir {
            scanned_roots.push(prism.clone());
            instances.extend(scan_prism_root(prism));
        }
        if let Some(lunar) = &cli.lunar_dir {
            scanned_roots.push(lunar.clone());
            instances.extend(scan_lunar_root(lunar));
        }
        ConfigScanReport {
            scanned_roots,
            instances,
        }
    } else {
        scan_standard_launchers()
    };

    let inferred_mc_version = cli
        .mc_version
        .or_else(|| configs.instances.iter().find_map(|i| i.mc_version.clone()));

    let mods = match &cli.mods_dir {
        Some(dir) => {
            let discovered = discover_mods_in_dir(dir);
            if discovered.is_empty() {
                eprintln!(
                    "note: no .jar mods found in {}; falling back to sample mod set",
                    dir.display()
                );
                sample_diagnostic_mod_set()
            } else {
                discovered
            }
        }
        None => sample_diagnostic_mod_set(),
    };

    let hardware = collect_hardware_profile();
    let run_config = BenchmarkRunConfig {
        mode: cli.mode,
        api_toggle: cli.api_toggle,
        api_scope: cli.api_scope,
        mc_version: inferred_mc_version,
        ..BenchmarkRunConfig::default()
    };

    let benchmark_plan = build_benchmark_plan(&hardware, &mods, &run_config);

    if cli.as_json {
        let payload = Module2Preview {
            configs,
            benchmark_plan,
        };
        match serde_json::to_string_pretty(&payload) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("failed to serialize output: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{configs}");
        println!();
        print!("{benchmark_plan}");
    }

    ExitCode::SUCCESS
}
