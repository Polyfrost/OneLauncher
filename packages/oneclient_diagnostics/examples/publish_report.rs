use std::process::ExitCode;

use oneclient_diagnostics::{
    BenchmarkMode, BenchmarkRunConfig, DiagnosticPayload, GraphicsApiTestToggle, PayloadFormat,
    build_benchmark_plan, publish_diagnostic_report_blocking, run_environment_audit,
    sample_diagnostic_mod_set, scan_standard_launchers,
};

struct CliArgs {
    allocated_ram_mb: Option<u32>,
    mode: BenchmarkMode,
    api_toggle: GraphicsApiTestToggle,
    mc_version: Option<String>,
    format: PayloadFormat,
    spark_urls: Vec<String>,
    upload: bool,
    copy_to_clipboard: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            allocated_ram_mb: None,
            mode: BenchmarkMode::Standard,
            api_toggle: GraphicsApiTestToggle::Auto,
            mc_version: None,
            format: PayloadFormat::Markdown,
            spark_urls: Vec::new(),
            upload: false,
            copy_to_clipboard: true,
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage: cargo run -p oneclient_diagnostics --example publish_report -- [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --allocated-ram-mb <MB>     Configured Minecraft -Xmx in MiB to evaluate\n\
         \x20 --mode <standard|advanced>  Benchmark sequence mode (default: standard)\n\
         \x20 --api <auto|opengl|vulkan>  Graphics API toggle (default: auto)\n\
         \x20 --mc-version <VERSION>      Target Minecraft version (optional)\n\
         \x20 --format <markdown|json>    Payload output format (default: markdown)\n\
         \x20 --spark-url <URL>           Attach a Spark telemetry URL (repeatable)\n\
         \x20 --upload                    POST payload to https://api.mclo.gs/1/log\n\
         \x20 --no-clipboard              Skip copying the uploaded URL to clipboard\n\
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
            "--upload" => cli.upload = true,
            "--no-clipboard" => cli.copy_to_clipboard = false,
            "--allocated-ram-mb" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --allocated-ram-mb".to_string())?;
                let parsed = value
                    .parse::<u32>()
                    .map_err(|err| format!("invalid --allocated-ram-mb '{value}': {err}"))?;
                cli.allocated_ram_mb = Some(parsed);
            }
            "--mode" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --mode".to_string())?;
                cli.mode = match value.to_ascii_lowercase().as_str() {
                    "standard" => BenchmarkMode::Standard,
                    "advanced" => BenchmarkMode::AdvancedDiagnostics,
                    other => {
                        return Err(format!(
                            "invalid --mode '{other}' (expected standard|advanced)"
                        ));
                    }
                };
            }
            "--api" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --api".to_string())?;
                cli.api_toggle = match value.to_ascii_lowercase().as_str() {
                    "auto" => GraphicsApiTestToggle::Auto,
                    "opengl" | "gl" => GraphicsApiTestToggle::ForceOpenGlOnly,
                    "vulkan" | "vk" => GraphicsApiTestToggle::ForceEnableVulkanComparison,
                    other => {
                        return Err(format!(
                            "invalid --api '{other}' (expected auto|opengl|vulkan)"
                        ));
                    }
                };
            }
            "--mc-version" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --mc-version".to_string())?;
                cli.mc_version = Some(value);
            }
            "--format" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --format".to_string())?;
                cli.format = match value.to_ascii_lowercase().as_str() {
                    "markdown" | "md" => PayloadFormat::Markdown,
                    "json" => PayloadFormat::Json,
                    other => {
                        return Err(format!(
                            "invalid --format '{other}' (expected markdown|json)"
                        ));
                    }
                };
            }
            "--spark-url" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --spark-url".to_string())?;
                cli.spark_urls.push(value);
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

    let environment = run_environment_audit(cli.allocated_ram_mb);
    let configs = scan_standard_launchers();
    let mc_version = cli
        .mc_version
        .or_else(|| configs.instances.iter().find_map(|i| i.mc_version.clone()));

    let benchmark_plan = build_benchmark_plan(
        &environment.hardware,
        &sample_diagnostic_mod_set(),
        &BenchmarkRunConfig {
            mode: cli.mode,
            api_toggle: cli.api_toggle,
            mc_version,
            ..BenchmarkRunConfig::default()
        },
    );

    let mut payload = DiagnosticPayload::new(environment, configs).with_benchmark_plan(benchmark_plan);
    for url in cli.spark_urls {
        payload = payload.with_spark_url(url);
    }

    if !cli.upload {
        match payload.render(cli.format) {
            Ok(rendered) => {
                println!("{rendered}");
                eprintln!(
                    "\n[Dry-run preview: {} bytes. Re-run with --upload to POST to api.mclo.gs/1/log and copy the URL to your clipboard.]",
                    rendered.len()
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("failed to render diagnostic payload: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    match publish_diagnostic_report_blocking(&payload, cli.format, cli.copy_to_clipboard) {
        Ok(outcome) => {
            println!("Uploaded diagnostic report to mclo.gs!");
            println!("  URL:      {}", outcome.upload.url);
            println!("  Raw URL:  {}", outcome.upload.raw_url);
            println!("  Log ID:   {}", outcome.upload.id);
            println!("  Format:   {:?} ({} bytes)", outcome.format, outcome.payload_bytes);
            if outcome.upload.truncated {
                println!("  Notice:   Payload was trimmed to fit mclo.gs size limits.");
            }
            if outcome.copied_to_clipboard {
                println!("  Clipboard: Copied URL to system clipboard!");
            } else if let Some(err) = outcome.clipboard_error {
                eprintln!("  Clipboard: Copy failed ({err})");
            } else {
                println!("  Clipboard: Skipped (--no-clipboard)");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("failed to publish diagnostic report: {err}");
            ExitCode::FAILURE
        }
    }
}
