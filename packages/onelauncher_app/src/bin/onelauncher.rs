#![recursion_limit = "256"]

use oneclient_common::identity;
use onelauncher_app::ONELAUNCHER;
use std::process::ExitCode;

fn main() -> ExitCode {
    identity::set(ONELAUNCHER);
    oneclient_cli::terminal::main()
}
