use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum WebCommand {}

pub(crate) fn run(command: WebCommand) -> ExitCode {
    match command {}
}
