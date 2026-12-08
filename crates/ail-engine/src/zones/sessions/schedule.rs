use rusqlite::{OptionalExtension, params};

use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::inbox::{backlog, deliver};
use super::row::{SessionRow, note_state, settle};
use super::{HANDBACK_NO_DRIVER, NOT_FOUND, Note};

const DRIVERS: &str = "SELECT \
     EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND wake_at IS NOT NULL) \
     OR EXISTS (SELECT 1 FROM background_jobs WHERE session_id = ?1 AND state IN ('queued', 'running')) \
     OR EXISTS (SELECT 1 FROM sub_session_calls WHERE parent_session_id = ?1 AND state = 'pending') \
     OR EXISTS (SELECT 1 FROM reports r JOIN report_versions v ON v.report_id = r.id \
                WHERE r.kind = 'R' AND v.state = 'waiting' AND (r.session_id = ?1 OR r.workflow_id = ?2)) \
     OR EXISTS (SELECT 1 FROM workflows WHERE parent_workflow_id = ?2 AND state IN ('queued', 'running', 'waiting')) \
     OR EXISTS (SELECT 1 FROM events WHERE target_workflow_id = ?2 AND state = 'pending' \
                AND EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND permissions LIKE '%\"workflow_dispatch\"%'))";

fn driven(ctx: &Ctx<'_>, session_id: &str, workflow_id: Option<&str>) -> Result<bool, EngineError> {
    Ok(ctx.tx.query_row(DRIVERS, params![session_id, workflow_id], |row| row.get(0))?)
}

pub(super) fn scheduled(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    match s.owner.as_str() {
        "workflow" => Ok(matches!(s.task_state.as_deref(), Some("active" | "waiting" | "blocked"))),
        "session" => {
            let state: String = ctx
                .tx
                .query_row(
                    "SELECT state FROM sub_session_calls WHERE child_session_id = ?1",
                    params![s.id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| {
                    EngineError::new(
                        NOT_FOUND,
                        format!("session {} belongs to a session, but no sub-session call has it as the child", s.id),
                    )
                })?;
            Ok(state == "pending")
        }
        _ => Ok(false),
    }
}

pub(super) fn postmortem(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    Ok(matches!(s.owner.as_str(), "workflow" | "session") && !scheduled(ctx, s)?)
}

pub(super) fn held(s: &SessionRow) -> bool {
    s.owner != "user" && !s.schedulable
}

fn set_schedulable(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, to: bool, trigger: &str) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET schedulable = ?2 WHERE id = ?1",
        params![s.id, to],
    )?;
    note_state(notes, s, "schedulable", &s.schedulable.to_string(), &to.to_string(), trigger);
    Ok(())
}

pub(super) fn seize(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    trigger: &str,
) -> Result<(), EngineError> {
    if s.schedulable && scheduled(ctx, s)? {
        set_schedulable(ctx, notes, s, false, trigger)?;
        settle(ctx, notes, effects, s, trigger, None)?;
    }
    Ok(())
}

fn refuse_user(s: &SessionRow, what: &str) -> Result<(), EngineError> {
    if s.owner == "user" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is an owner = user session, which is never scheduled; there is nothing to {what}", s.id),
        ));
    }
    Ok(())
}

pub(super) fn takeover(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
) -> Result<(), EngineError> {
    refuse_user(s, "take over")?;
    if !s.schedulable {
        return Ok(());
    }
    if s.owner != "server" && !scheduled(ctx, s)? {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} has left scheduling; there is nothing to take over", s.id),
        ));
    }
    set_schedulable(ctx, notes, s, false, "takeover")?;
    settle(ctx, notes, effects, s, "takeover", None)
}

pub(super) fn handback(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
) -> Result<Option<String>, EngineError> {
    refuse_user(s, "hand back")?;
    if s.schedulable {
        return Ok(None);
    }
    let stranded = backlog(ctx, &s.id)? == 0
        && s.task_state.as_deref() == Some("active")
        && !driven(ctx, &s.id, s.workflow_id.as_deref())?;
    if stranded {
        return Err(EngineError::new(
            HANDBACK_NO_DRIVER,
            format!(
                "handing session {} back would leave its active workflow node with nothing to drive it: no queued input, \
                 background job, waiting review report, wake, sub-session call, child workflow or pending event; \
                 send the workflow an instruction first, or terminate it",
                s.id
            ),
        ));
    }
    set_schedulable(ctx, notes, s, true, "handback")?;
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, s, "handback", None)?;
    Ok(turn_id)
}

pub(super) fn restore(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow) -> Result<(), EngineError> {
    if !s.schedulable && s.status != "failed" && scheduled(ctx, s)? {
        set_schedulable(ctx, notes, s, true, "report_reply")?;
    }
    Ok(())
}
