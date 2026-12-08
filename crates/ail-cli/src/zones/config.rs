use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {}

pub(crate) fn run(command: ConfigCommand) -> ExitCode {
    match command {}
}
