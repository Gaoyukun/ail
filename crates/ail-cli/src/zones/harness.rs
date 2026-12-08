use std::io;
use std::process::ExitCode;

use clap::Subcommand;

use crate::hook_deny;

#[derive(Debug, Subcommand)]
pub enum HarnessCommand {
    HookDeny,
}

pub(crate) fn run(command: HarnessCommand) -> ExitCode {
    match command {
        HarnessCommand::HookDeny => match hook_deny::run(io::stdin().lock(), io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(reason) => {
                eprintln!("error: {reason}");
                ExitCode::FAILURE
            }
        },
    }
}
