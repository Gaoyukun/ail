use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum WorktreeCommand {}

pub(crate) fn run(command: WorktreeCommand) -> ExitCode {
    match command {}
}
