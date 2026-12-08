use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::zones::{
    clients, config, harness, link, orchestration, reports, sessions, telemetry, tools, web, worktree,
};

#[derive(Debug, Parser)]
#[command(name = "ail", disable_version_flag = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(flatten)]
    Link(link::LinkCommand),
    #[command(flatten)]
    Config(config::ConfigCommand),
    #[command(flatten)]
    Web(web::WebCommand),
    #[command(flatten)]
    Sessions(sessions::SessionsCommand),
    #[command(flatten)]
    Orchestration(orchestration::OrchestrationCommand),
    #[command(flatten)]
    Harness(harness::HarnessCommand),
    #[command(flatten)]
    Tools(tools::ToolsCommand),
    #[command(flatten)]
    Worktree(worktree::WorktreeCommand),
    #[command(flatten)]
    Reports(reports::ReportsCommand),
    #[command(flatten)]
    Clients(clients::ClientsCommand),
    #[command(flatten)]
    Telemetry(telemetry::TelemetryCommand),
}

impl Command {
    pub(crate) fn run(self) -> ExitCode {
        match self {
            Command::Link(command) => link::run(command),
            Command::Config(command) => config::run(command),
            Command::Web(command) => web::run(command),
            Command::Sessions(command) => sessions::run(command),
            Command::Orchestration(command) => orchestration::run(command),
            Command::Harness(command) => harness::run(command),
            Command::Tools(command) => tools::run(command),
            Command::Worktree(command) => worktree::run(command),
            Command::Reports(command) => reports::run(command),
            Command::Clients(command) => clients::run(command),
            Command::Telemetry(command) => telemetry::run(command),
        }
    }
}
