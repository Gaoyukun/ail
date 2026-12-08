use ail_store::ReadConn;
use rusqlite::params;

use crate::engine::{Ctx, Ticked};
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::closing::send_close;
use super::row::load_session;

const MINUTE_MS: u64 = 60_000;

pub(super) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(conn.query_row(
        "SELECT MIN(idle_close_at) FROM sessions WHERE idle_close_at IS NOT NULL",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let due = ctx
        .tx
        .prepare("SELECT id FROM sessions WHERE idle_close_at <= ?1 ORDER BY idle_close_at, id")?
        .query_map(params![ctx.clock.now_ms()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for session_id in due {
        let s = load_session(ctx, &session_id)?;
        send_close(ctx, &mut ticked.effects, &s, "idle")?;
    }
    Ok(())
}

pub(super) fn arm(ctx: &Ctx<'_>, session_id: &str) -> Result<(), EngineError> {
    let minutes = ctx.official.idle_close_minutes();
    let at = minutes
        .checked_mul(MINUTE_MS)
        .and_then(|ms| i64::try_from(ms).ok())
        .and_then(|ms| ctx.clock.now_ms().checked_add(ms))
        .ok_or_else(|| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("idle_close_minutes {minutes} of the official preset does not fit a timestamp"),
            )
        })?;
    ctx.tx.execute(
        "UPDATE sessions SET idle_close_at = ?2 WHERE id = ?1 AND interactive = 1 AND status IN ('ready', 'failed') \
         AND process_alive = 1 AND close_sent_at IS NULL AND close_failed = 0 \
         AND coalesce(json_extract(config_change, '$.status'), '') <> 'applying'",
        params![session_id, at],
    )?;
    Ok(())
}
