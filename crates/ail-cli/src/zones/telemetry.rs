use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {}

pub(crate) fn run(command: TelemetryCommand) -> ExitCode {
    match command {}
}
