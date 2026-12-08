use std::process::ExitCode;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum SessionsCommand {}

pub(crate) fn run(command: SessionsCommand) -> ExitCode {
    match command {}
}
