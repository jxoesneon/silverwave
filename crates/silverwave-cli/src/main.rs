#![forbid(unsafe_code)]

use silverwave_cli::{
    CLI_HELP_TEXT, CliParseResult, SilverWaveExitCode, execute_cli_subcommand, parse_cli_args,
};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (global, sub) = match parse_cli_args(args) {
        Ok(CliParseResult::Run(global, sub)) => (global, sub),
        Ok(CliParseResult::Help) => {
            println!("{CLI_HELP_TEXT}");
            return ExitCode::SUCCESS;
        }
        Ok(CliParseResult::Version) => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(SilverWaveExitCode::UsageError as u8);
        }
    };
    let report = execute_cli_subcommand(&global, *sub);
    if !report.stdout_text.is_empty() {
        println!("{}", report.stdout_text);
    }
    if !report.stderr_text.is_empty() {
        eprintln!("{}", report.stderr_text);
    }
    report.exit_code.into()
}
