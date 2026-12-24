#![windows_subsystem = "windows"]

use std::process::ExitCode;

fn main() -> ExitCode {
    silverwave_desktop::app::run_app()
}
