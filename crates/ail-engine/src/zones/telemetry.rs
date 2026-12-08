use ail_store::ReadConn;
use rusqlite::params;

use crate::command::{Actor, Outcome};
use crate::engine::{Ctx, Ticked};
use crate::error::EngineError;

pub const TTL_BATCH: usize = 500;
pub const JOIN_CODE_USED_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const LOW_PEAK_FROM_MS: i64 = 19 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryCommand {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryReply {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryEffect {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtlCleanup {
    pub table: &'static str,
    pub rows: usize,
}

pub fn in_low_peak(now_ms: i64) -> bool {
    now_ms.rem_euclid(DAY_MS) >= LOW_PEAK_FROM_MS
}

pub(crate) fn apply(
    _ctx: &mut Ctx<'_>,
    _actor: Actor,
    command: TelemetryCommand,
) -> Result<Outcome, EngineError> {
    match command {}
}

pub(crate) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let now = ctx.clock.now_ms();
    if !in_low_peak(now) {
        return Ok(());
    }
    let keys = ctx.tx.execute(
        "DELETE FROM idempotency_keys WHERE (scope, key) IN (
           SELECT scope, key FROM idempotency_keys WHERE expires_at <= ?1 ORDER BY expires_at LIMIT ?2)",
        params![now, TTL_BATCH as i64],
    )?;
    let codes = ctx.tx.execute(
        "DELETE FROM join_codes WHERE code_hash IN (
           SELECT code_hash FROM join_codes WHERE expires_at <= ?1 OR used_at <= ?2 LIMIT ?3)",
        params![now, now - JOIN_CODE_USED_TTL_MS, TTL_BATCH as i64],
    )?;
    ticked.cleaned.push(TtlCleanup {
        table: "idempotency_keys",
        rows: keys,
    });
    ticked.cleaned.push(TtlCleanup {
        table: "join_codes",
        rows: codes,
    });
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}
