use ail_store::LogBatch;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::command::{Effect, EffectAction, Outcome, Reply};
use crate::engine::{Ctx, Ticked};
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::closing::{resend_close, send_close};
use super::config;
use super::epoch::{self, handoff_failed};
use super::inbox::{deliver, vacate};
use super::lifecycle::{resend_cold_start, resume_required};
use super::resume::{enqueue_resume, kept_turn};
use super::row::{SessionRow, TurnRow, load_session, open_turn, record, refs, set_status, settle};
use super::turn::end_interrupted;
use super::{Note, SessionsEffect, SessionsReply};

pub const RESTART_LIMIT: i64 = 5;
const DESK_RESTARTED: &str = "DESK_RESTARTED";
const TRIGGER: &str = "interrupted_restart";
const RESUME_TEXT: &str = "aiL restarted while you were working on the turn above, so it is sent again. Check the \
     workspace first, then finish or answer what is left: do not redo what is already done, and rerun an interrupted \
     command only if it is still needed.";

pub(crate) fn recover(ctx: &mut Ctx<'_>, ticked: Ticked) -> Result<Outcome, EngineError> {
    let Ticked { mut notes, mut effects, .. } = ticked;
    let mut appends = Vec::new();
    let inflight = ctx
        .tx
        .prepare(
            "SELECT s.id, EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id AND t.ended_at IS NULL) FROM sessions s \
             WHERE s.status = 'running' OR s.close_sent_at IS NOT NULL ORDER BY s.id",
        )?
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_id, turn_open) in inflight {
        if turn_open {
            interrupt(ctx, &mut notes, &mut effects, &mut appends, &session_id, DESK_RESTARTED)?;
            continue;
        }
        let s = load_session(ctx, &session_id)?;
        match s.close_sent_at {
            Some(_) => resend_close(ctx, &mut effects, &s)?,
            None => resend_open(ctx, &mut notes, &mut effects, &s)?,
        }
    }
    let configuring = ctx
        .tx
        .prepare("SELECT id FROM sessions WHERE json_extract(config_change, '$.status') = 'applying' ORDER BY id")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for session_id in configuring {
        config::resend(ctx, &mut effects, &load_session(ctx, &session_id)?)?;
    }
    Ok(Outcome {
        reply: Reply::Sessions(SessionsReply::Recovered { notes }),
        effects,
        appends,
    })
}

pub(crate) fn interrupt(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    session_id: &str,
    reason: &str,
) -> Result<(), EngineError> {
    let s = load_session(ctx, session_id)?;
    let turn = open_turn(ctx, &s.id)?.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("session {} has no open turn to interrupt", s.id))
    })?;
    interrupted(ctx, notes, effects, appends, &s, &turn, reason)
}

fn interrupted(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    appends: &mut Vec<LogBatch>,
    s: &SessionRow,
    turn: &TurnRow,
    reason: &str,
) -> Result<(), EngineError> {
    end_interrupted(ctx, notes, appends, s, turn, reason)?;
    let kept = kept_turn(ctx, s)?.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("turn {} of session {} ended without keeping its input", turn.id, s.id))
    })?;
    let count = s.restart_count + 1;
    ctx.tx.execute(
        "UPDATE sessions SET restart_count = ?2 WHERE id = ?1",
        params![s.id, count],
    )?;
    record(
        ctx,
        "session.interrupted",
        refs(s),
        &format!("turn {} of session {} was interrupted ({reason})", turn.id, s.id),
        json!({ "turn_id": turn.id, "reason": reason, "restart_count": count }),
    )?;
    let closing = s.close_sent_at.is_some();
    let stop = if closing {
        None
    } else if !s.interactive {
        Some(format!("{reason}: script turn {} was interrupted; a script turn is not resumed on its own", turn.id))
    } else if count >= RESTART_LIMIT {
        Some(format!("{reason}: session {} was interrupted {count} times in a row; it is not resumed again", s.id))
    } else {
        None
    };
    match &stop {
        Some(error) => {
            set_status(ctx, notes, s, "failed", Some(error), TRIGGER)?;
            resume_required(ctx, notes, s, error)?;
        }
        None => {
            set_status(ctx, notes, s, "ready", None, TRIGGER)?;
            match (closing, kept.input.handoff) {
                (true, _) => {}
                (false, true) => {
                    handoff_failed(ctx, notes, s, &format!("{reason}: the handoff turn {} was interrupted", turn.id))?;
                }
                (false, false) => {
                    enqueue_resume(ctx, notes, s, &kept, RESUME_TEXT, json!({ "reason": reason, "restart_count": count }))?;
                }
            }
        }
    }
    vacate(ctx, notes, effects, s)?;
    if closing {
        resend_close(ctx, effects, s)?;
    } else if !s.interactive {
        effects.push(Effect {
            id: format!("fx_cancel_{}", turn.id),
            client: s.client.clone(),
            action: EffectAction::Sessions(SessionsEffect::Cancel {
                session_id: s.id.clone(),
                turn_id: turn.id.clone(),
            }),
        });
    } else if s.process_alive {
        send_close(ctx, effects, s, TRIGGER)?;
    }
    deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, s, TRIGGER, None)
}

fn resend_open(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, s: &SessionRow) -> Result<(), EngineError> {
    let last: Option<(String, Option<String>)> = ctx
        .tx
        .query_row(
            "SELECT kind, json_extract(detail, '$.effect_id') FROM journal \
             WHERE session_id = ?1 AND kind IN ('session.cold_start', 'session.epoch_rotated', 'session.router_rebuilt') ORDER BY id DESC LIMIT 1",
            params![s.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match last {
        Some((kind, Some(effect_id))) if kind == "session.cold_start" => resend_cold_start(ctx, effects, s, effect_id),
        Some((kind, _)) if matches!(kind.as_str(), "session.epoch_rotated" | "session.router_rebuilt") => epoch::resend(ctx, effects, s),
        _ => {
            let error = format!(
                "{DESK_RESTARTED}: session {} was opening for the first time; its first open is not sent again",
                s.id
            );
            set_status(ctx, notes, s, "failed", Some(&error), TRIGGER)?;
            resume_required(ctx, notes, s, &error)?;
            vacate(ctx, notes, effects, s)?;
            settle(ctx, notes, effects, s, TRIGGER, None)
        }
    }
}
