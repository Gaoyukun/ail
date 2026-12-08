mod cli;
mod daemon_run;
mod desk_run;
mod hook_deny;
mod join_code;
pub mod logging;
mod mcp;
mod resident;
mod runner;
mod shell_ui;
mod zones;

use std::process::ExitCode;

use clap::Parser;

pub use cli::{Cli, Command};
pub use daemon_run::embedded_harness_programs;
pub use desk_run::embedded_ui;
pub use zones::link::{DaemonCommand, DeskCommand, LinkCommand, UiCommand};

pub fn version_line() -> String {
    format!(
        "ail {} ({}) {}",
        env!("CARGO_PKG_VERSION"),
        env!("AIL_COMMIT"),
        env!("AIL_TARGET")
    )
}

pub fn run() -> ExitCode {
    match Cli::parse().command {
        Some(command) => command.run(),
        None => mcp::run(),
    }
}
