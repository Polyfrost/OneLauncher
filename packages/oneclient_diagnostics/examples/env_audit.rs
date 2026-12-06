use std::process::ExitCode;

use oneclient_diagnostics::{AuditConfig, run_environment_audit_with};

fn print_usage() {
    eprintln!(
        "Usage: cargo run -p oneclient_diagnostics --example env_audit -- [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --allocated-ram-mb <MB>   Configured Minecraft -Xmx in MiB to evaluate\n\
         \x20 --cpu-threshold <PERCENT> Background CPU % threshold (default: 10.0)\n\
         \x20 --ram-threshold-mb <MB>   Background RAM MiB threshold (default: 1024)\n\
         \x20 --json                    Output structured JSON instead of text summary\n\
         \x20 -h, --help                Show this help message"
    );
}

fn parse_args() -> Result<Option<(AuditConfig, bool)>, String> {
    let mut config = AuditConfig::default();
    let mut as_json = false;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--json" => {
                as_json = true;
            }
            "--allocated-ram-mb" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --allocated-ram-mb".to_string())?;
                let parsed = value
                    .parse::<u32>()
                    .map_err(|err| format!("invalid --allocated-ram-mb '{value}': {err}"))?;
                config.configured_mc_ram_mb = Some(parsed);
            }
            "--cpu-threshold" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --cpu-threshold".to_string())?;
                let parsed = value
                    .parse::<f32>()
                    .map_err(|err| format!("invalid --cpu-threshold '{value}': {err}"))?;
                config.process_thresholds.cpu_percent_threshold = parsed;
            }
            "--ram-threshold-mb" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --ram-threshold-mb".to_string())?;
                let parsed = value
                    .parse::<u64>()
                    .map_err(|err| format!("invalid --ram-threshold-mb '{value}': {err}"))?;
                config.process_thresholds.memory_mb_threshold = parsed;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    Ok(Some((config, as_json)))
}

fn main() -> ExitCode {
    let parsed = match parse_args() {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}\n");
            print_usage();
            return ExitCode::from(2);
        }
    };

    let (config, as_json) = parsed;
    let audit = run_environment_audit_with(&config);

    if as_json {
        match serde_json::to_string_pretty(&audit) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("failed to serialize audit report: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{audit}");
    }

    ExitCode::SUCCESS
}
