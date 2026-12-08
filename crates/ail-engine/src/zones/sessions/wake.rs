use ail_store::ReadConn;
use rusqlite::params;
use serde_json::{Value, json};

use crate::command::Effect;
use crate::engine::{Ctx, Ticked};
use crate::error::EngineError;

use super::Note;
use super::inbox::{deliver, enqueue};
use super::row::{SessionRow, load_session, settle};
use super::task_state::TERMINATED;

pub(crate) fn post_wake(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    body: &Value,
) -> Result<bool, EngineError> {
    let s = load_session(ctx, session_id)?;
    if s.task_state.as_deref() == Some(TERMINATED) {
        return Ok(false);
    }
    enqueue(ctx, notes, &s, "wake", "engine", body)?;
    deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, &s, "wake", None)?;
    Ok(true)
}

pub(super) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(conn.query_row(
        "SELECT MIN(wake_at) FROM sessions WHERE wake_at IS NOT NULL",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    let due = ctx
        .tx
        .prepare("SELECT id, wake_at FROM sessions WHERE wake_at <= ?1 ORDER BY wake_at, id")?
        .query_map(params![ctx.clock.now_ms()], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_id, wake_at) in &due {
        let s = load_session(ctx, session_id)?;
        clear_wake(ctx, &s)?;
        enqueue(ctx, &mut ticked.notes, &s, "wake", "engine", &json!({ "wake_at": wake_at }))?;
        deliver(ctx, &mut ticked.notes, &mut ticked.effects, &s.id)?;
    }
    for (session_id, _) in &due {
        settle(ctx, &mut ticked.notes, &mut ticked.effects, &load_session(ctx, session_id)?, "wake", None)?;
    }
    Ok(())
}

pub(super) fn set_wake(ctx: &Ctx<'_>, s: &SessionRow, wake_at: i64) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET wake_at = ?2 WHERE id = ?1",
        params![s.id, wake_at],
    )?;
    Ok(())
}

pub(super) fn clear_wake(ctx: &Ctx<'_>, s: &SessionRow) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET wake_at = NULL WHERE id = ?1",
        params![s.id],
    )?;
    Ok(())
}
