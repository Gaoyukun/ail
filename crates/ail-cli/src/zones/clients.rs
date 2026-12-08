use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum ClientsCommand {}

pub(crate) fn run(command: ClientsCommand) -> ExitCode {
    match command {}
}
