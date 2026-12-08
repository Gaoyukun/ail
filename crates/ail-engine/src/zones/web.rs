use ail_store::ReadConn;

use crate::command::{Actor, Outcome};
use crate::engine::{Ctx, Ticked};
use crate::error::EngineError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebCommand {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebReply {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebEffect {}

pub(crate) fn apply(
    _ctx: &mut Ctx<'_>,
    _actor: Actor,
    command: WebCommand,
) -> Result<Outcome, EngineError> {
    match command {}
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}