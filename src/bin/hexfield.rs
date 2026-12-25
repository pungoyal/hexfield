//! Hexfield terminal client binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    hexfield::cli::main_cli()
}
