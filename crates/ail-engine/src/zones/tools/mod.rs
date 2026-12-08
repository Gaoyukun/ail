pub mod jobs;
pub mod machines;
pub mod resources;
pub mod seats;

use ail_store::ReadConn;

use crate::command::{Actor, Outcome};
use crate::engine::{Ctx, Ticked};
use crate::error::EngineError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolsCommand {
    Jobs(jobs::JobsCommand),
    Resources(resources::ResourcesCommand),
    Seats(seats::SeatsCommand),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolsReply {
    Jobs(jobs::JobsReply),
    Resources(resources::ResourcesReply),
    Seats(seats::SeatsReply),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolsEffect {
    Jobs(jobs::JobsEffect),
    Resources(resources::ResourcesEffect),
    Seats(seats::SeatsEffect),
}

pub(crate) fn apply(
    ctx: &mut Ctx<'_>,
    actor: Actor,
    command: ToolsCommand,
) -> Result<Outcome, EngineError> {
    match command {
        ToolsCommand::Jobs(command) => jobs::apply(ctx, actor, command),
        ToolsCommand::Resources(command) => resources::apply(ctx, actor, command),
        ToolsCommand::Seats(command) => seats::apply(ctx, actor, command),
    }
}

pub(crate) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    jobs::tick(ctx, ticked)
}

pub(crate) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    jobs::next_deadline(conn)
}