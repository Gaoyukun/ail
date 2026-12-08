use std::process::ExitCode;

use clap::Subcommand;

use crate::mcp;

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    Mcp,
}

pub(crate) fn run(command: ToolsCommand) -> ExitCode {
    match command {
        ToolsCommand::Mcp => mcp::run(),
    }
}
