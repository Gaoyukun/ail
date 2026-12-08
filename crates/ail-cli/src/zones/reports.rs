use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum ReportsCommand {}

pub(crate) fn run(command: ReportsCommand) -> ExitCode {
    match command {}
}
