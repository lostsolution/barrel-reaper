use std::process::ExitCode;

use barrel_reaper::cli::{self, Args};
use clap::Parser;

fn main() -> ExitCode {
    let mut args = Args::parse();
    match std::fs::canonicalize(&args.root_dir) {
        Ok(abs) => args.root_dir = abs,
        Err(err) => {
            let dir = args.root_dir.display();
            eprintln!("error: cannot read root directory {dir}: {err}");
            return ExitCode::FAILURE;
        }
    }

    match cli::headless::run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
