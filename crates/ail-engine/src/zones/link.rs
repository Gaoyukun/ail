use ail_store::ReadConn;

use crate::command::{Actor, Outcome};
use crate::engine::{Ctx, Ticked};
use crate::error::EngineError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCommand {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkReply {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEffect {}

pub(crate) fn apply(
    _ctx: &mut Ctx<'_>,
    _actor: Actor,
    command: LinkCommand,
) -> Result<Outcome, EngineError> {
    match command {}
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}