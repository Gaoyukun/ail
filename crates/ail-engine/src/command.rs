use ail_store::LogBatch;

use crate::zones::{
    clients, config, harness, link, orchestration, reports, sessions, telemetry, tools, web,
    worktree,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Human,
    Session(String),
    Client(String),
    Plugin(String),
    Engine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Link(link::LinkCommand),
    Config(config::ConfigCommand),
    Web(web::WebCommand),
    Sessions(sessions::SessionsCommand),
    Orchestration(orchestration::OrchestrationCommand),
    Harness(harness::HarnessCommand),
    Tools(tools::ToolsCommand),
    Worktree(worktree::WorktreeCommand),
    Reports(reports::ReportsCommand),
    Clients(clients::ClientsCommand),
    Telemetry(telemetry::TelemetryCommand),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Link(link::LinkReply),
    Config(config::ConfigReply),
    Web(web::WebReply),
    Sessions(sessions::SessionsReply),
    Orchestration(orchestration::OrchestrationReply),
    Harness(harness::HarnessReply),
    Tools(tools::ToolsReply),
    Worktree(worktree::WorktreeReply),
    Reports(reports::ReportsReply),
    Clients(clients::ClientsReply),
    Telemetry(telemetry::TelemetryReply),
    Tick {
        notes: Vec<sessions::Note>,
        cleaned: Vec<telemetry::TtlCleanup>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Orchestration(orchestration::OrchestrationQuery),
}

pub type View = serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effect {
    pub id: String,
    pub client: String,
    pub action: EffectAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectAction {
    Link(link::LinkEffect),
    Config(config::ConfigEffect),
    Web(web::WebEffect),
    Sessions(sessions::SessionsEffect),
    Orchestration(orchestration::OrchestrationEffect),
    Harness(harness::HarnessEffect),
    Tools(tools::ToolsEffect),
    Worktree(worktree::WorktreeEffect),
    Reports(reports::ReportsEffect),
    Clients(clients::ClientsEffect),
    Telemetry(telemetry::TelemetryEffect),
}

#[derive(Debug)]
pub struct Outcome {
    pub reply: Reply,
    pub effects: Vec<Effect>,
    pub appends: Vec<LogBatch>,
}

impl Outcome {
    pub(crate) fn reply(reply: Reply) -> Outcome {
        Outcome {
            reply,
            effects: Vec::new(),
            appends: Vec::new(),
        }
    }

    pub(crate) fn with_effects(reply: Reply, effects: Vec<Effect>) -> Outcome {
        Outcome {
            reply,
            effects,
            appends: Vec::new(),
        }
    }
}
