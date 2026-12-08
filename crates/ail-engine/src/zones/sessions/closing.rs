use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::command::{Effect, EffectAction};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::config::abandon;
use super::epoch;
use super::inbox::{deliver, dequeue, vacate};
use super::row::{SessionRow, attempt_id, load_session, note_state, open_turn, record, refs, settle};
use super::{CLOSE_FAILED, Note, SessionsEffect};

pub(super) fn close(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} already failed to close; confirm the process tree with confirm-close-failed", s.id),
        ));
    }
    let turn = open_turn(ctx, &s.id)?;
    if s.status == "running" && turn.is_none() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is still opening; close it once it is open", s.id),
        ));
    }
    dequeue(ctx, notes, s, "close")?;
    if s.close_sent_at.is_none() && (s.process_alive || turn.is_some()) {
        send_close(ctx, effects, s, "human")?;
    }
    Ok(())
}

pub(super) fn confirm_close_failed(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    if !s.close_failed {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} has no failed close to confirm", s.id),
        ));
    }
    if s.close_sent_at.is_none() {
        send_close(ctx, effects, s, "confirm_close_failed")?;
    }
    Ok(())
}

pub(super) fn send_close(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow, trigger: &str) -> Result<(), EngineError> {
    let effect_id = attempt_id(ctx, s, "close", "session.close_sent")?;
    if s.process_alive {
        ctx.tx.execute(
            "UPDATE sessions SET close_sent_at = ?2, idle_close_at = NULL WHERE id = ?1",
            params![s.id, ctx.clock.now_ms()],
        )?;
    }
    record(
        ctx,
        "session.close_sent",
        refs(s),
        &format!("session {} is closing ({trigger})", s.id),
        json!({ "effect_id": effect_id, "trigger": trigger }),
    )?;
    effects.push(Effect {
        id: effect_id,
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Close {
            session_id: s.id.clone(),
        }),
    });
    Ok(())
}

pub(super) fn resend_close(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    let sent_at = s.close_sent_at.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("session {} has no close in flight to send again", s.id))
    })?;
    let effect_id: String = ctx
        .tx
        .query_row(
            "SELECT json_extract(detail, '$.effect_id') FROM journal \
             WHERE at >= ?2 AND session_id = ?1 AND kind = 'session.close_sent' ORDER BY id DESC LIMIT 1",
            params![s.id, sent_at],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("session {} has a close in flight since {sent_at} but the journal names no close effect", s.id),
            )
        })?;
    effects.push(Effect {
        id: effect_id,
        client: s.client.clone(),
        action: EffectAction::Sessions(SessionsEffect::Close {
            session_id: s.id.clone(),
        }),
    });
    Ok(())
}

pub(super) fn closed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    killed_pids: Vec<u32>,
) -> Result<Option<String>, EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET process_alive = 0, close_sent_at = NULL, idle_close_at = NULL, close_failed = 0, \
         status = CASE WHEN close_failed = 1 THEN 'ready' ELSE status END, \
         error = CASE WHEN close_failed = 1 THEN NULL ELSE error END \
         WHERE id = ?1",
        params![s.id],
    )?;
    if s.close_failed {
        note_state(notes, s, "status", &s.status, "ready", "close_confirmed");
    }
    note_state(notes, s, "process_alive", &s.process_alive.to_string(), "false", "closed");
    record(
        ctx,
        "session.closed",
        refs(s),
        &format!("session {} closed", s.id),
        json!({ "killed_pids": killed_pids }),
    )?;
    epoch::closed(ctx, notes, effects, &s.id)?;
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, s, "closed", None)?;
    Ok(turn_id)
}

pub(super) fn close_failed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    message: &str,
    surviving_pids: Vec<u32>,
) -> Result<(), EngineError> {
    let error = format!("{CLOSE_FAILED}: {message}");
    let dequeued;
    let s = if dequeue(ctx, notes, s, "close_failed")? {
        dequeued = load_session(ctx, &s.id)?;
        &dequeued
    } else {
        s
    };
    ctx.tx.execute(
        "UPDATE sessions SET status = 'failed', close_failed = 1, process_alive = 1, close_sent_at = NULL, \
         idle_close_at = NULL, quota_retry_at = NULL, error = ?2 WHERE id = ?1",
        params![s.id, error],
    )?;
    abandon(ctx, notes, s)?;
    vacate(ctx, notes, effects, s)?;
    note_state(notes, s, "status", &s.status, "failed", "close_failed");
    note_state(notes, s, "process_alive", &s.process_alive.to_string(), "true", "close_failed");
    notes.push(Note::CloseFailed {
        session_id: s.id.clone(),
        surviving_pids: surviving_pids.clone(),
    });
    record(
        ctx,
        "session.close_failed",
        refs(s),
        &format!("session {} left processes behind", s.id),
        json!({ "surviving_pids": surviving_pids, "message": message }),
    )?;
    settle(ctx, notes, effects, s, "close_failed", None)
}
