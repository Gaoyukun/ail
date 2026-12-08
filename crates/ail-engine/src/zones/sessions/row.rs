use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::command::{Actor, Effect};
use crate::engine::{Ctx, require};
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::orchestration;

use super::subcall::{self, SESSION};
use super::{NOT_FOUND, Note};

pub(crate) struct SessionRow {
    pub(crate) id: String,
    pub(crate) owner: String,
    pub(crate) workflow_id: Option<String>,
    pub(crate) node_id: Option<String>,
    pub(crate) goal_id: Option<String>,
    pub(crate) role: String,
    pub(crate) harness: String,
    pub(crate) client: String,
    pub(crate) interactive: bool,
    pub(crate) project: Option<String>,
    pub(crate) status: String,
    pub(crate) schedulable: bool,
    pub(crate) process_alive: bool,
    pub(crate) close_failed: bool,
    pub(crate) close_sent_at: Option<i64>,
    pub(crate) external_session_id: Option<String>,
    pub(crate) task_state: Option<String>,
    pub(crate) rounds: i64,
    pub(crate) context_epoch: i64,
    pub(crate) block_seq_hwm: i64,
    pub(crate) restart_count: i64,
    pub(crate) quota_retries: i64,
}

pub(super) struct TurnRow {
    pub(super) id: String,
    pub(super) seq: i64,
    pub(super) trigger: String,
    pub(super) is_postmortem: bool,
    pub(super) started_at: i64,
}

#[derive(Default)]
pub(crate) struct Refs<'a> {
    pub(crate) goal: Option<&'a str>,
    pub(crate) project: Option<&'a str>,
    pub(crate) workflow: Option<&'a str>,
    pub(crate) session: Option<&'a str>,
    pub(crate) client: Option<&'a str>,
}

pub(crate) fn new_id(ctx: &Ctx<'_>, table: &str, prefix: &str) -> Result<String, EngineError> {
    let count: i64 = ctx
        .tx
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))?;
    Ok(format!("{prefix}_{}-{}", count + 1, ctx.clock.now_ms()))
}

pub(super) fn attempt_id(ctx: &Ctx<'_>, s: &SessionRow, effect: &str, kind: &str) -> Result<String, EngineError> {
    let now = ctx.clock.now_ms();
    let earlier: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM journal WHERE at = ?1 AND kind = ?2 AND session_id = ?3",
        params![now, kind, s.id],
        |row| row.get(0),
    )?;
    Ok(match earlier {
        0 => format!("fx_{effect}_{}-{now}", s.id),
        n => format!("fx_{effect}_{}-{now}-{n}", s.id),
    })
}

pub(crate) fn record(ctx: &Ctx<'_>, kind: &str, refs: Refs<'_>, summary: &str, detail: Value) -> Result<(), EngineError> {
    ctx.tx.execute(
        "INSERT INTO journal (at, kind, goal_id, project, workflow_id, session_id, client, summary, detail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            ctx.clock.now_ms(),
            kind,
            refs.goal,
            refs.project,
            refs.workflow,
            refs.session,
            refs.client,
            summary,
            detail.to_string()
        ],
    )?;
    Ok(())
}

pub(super) fn refs(s: &SessionRow) -> Refs<'_> {
    Refs {
        goal: s.goal_id.as_deref(),
        project: s.project.as_deref(),
        workflow: s.workflow_id.as_deref(),
        session: Some(&s.id),
        client: Some(&s.client),
    }
}

pub(super) fn int(value: u64, what: &str) -> Result<i64, EngineError> {
    i64::try_from(value).map_err(|_| EngineError::new(INVALID_ARGUMENT, format!("{what} {value} does not fit in 64 signed bits")))
}

pub(crate) fn load_session(ctx: &Ctx<'_>, id: &str) -> Result<SessionRow, EngineError> {
    ctx.tx
        .query_row(
            "SELECT id, owner, workflow_id, node_id, goal_id, harness, client, interactive, project, status, schedulable, \
             process_alive, close_failed, close_sent_at, external_session_id, task_state, rounds, context_epoch, \
             block_seq_hwm, restart_count, quota_retries, role \
             FROM sessions WHERE id = ?1",
            params![id],
            |row| {
                Ok(SessionRow {
                    id: row.get(0)?,
                    owner: row.get(1)?,
                    workflow_id: row.get(2)?,
                    node_id: row.get(3)?,
                    goal_id: row.get(4)?,
                    role: row.get(21)?,
                    harness: row.get(5)?,
                    client: row.get(6)?,
                    interactive: row.get(7)?,
                    project: row.get(8)?,
                    status: row.get(9)?,
                    schedulable: row.get(10)?,
                    process_alive: row.get(11)?,
                    close_failed: row.get(12)?,
                    close_sent_at: row.get(13)?,
                    external_session_id: row.get(14)?,
                    task_state: row.get(15)?,
                    rounds: row.get(16)?,
                    context_epoch: row.get(17)?,
                    block_seq_hwm: row.get(18)?,
                    restart_count: row.get(19)?,
                    quota_retries: row.get(20)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no session {id}")))
}

pub(super) fn from_client(ctx: &Ctx<'_>, actor: &Actor, id: &str) -> Result<SessionRow, EngineError> {
    let s = load_session(ctx, id)?;
    require(actor, &Actor::Client(s.client.clone()), &format!("report on session {id}"))?;
    Ok(s)
}

pub(super) fn open_turn(ctx: &Ctx<'_>, session_id: &str) -> Result<Option<TurnRow>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT id, seq, trigger, is_postmortem, started_at FROM turns WHERE session_id = ?1 AND ended_at IS NULL",
            params![session_id],
            |row| {
                Ok(TurnRow {
                    id: row.get(0)?,
                    seq: row.get(1)?,
                    trigger: row.get(2)?,
                    is_postmortem: row.get(3)?,
                    started_at: row.get(4)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn running_turn(ctx: &Ctx<'_>, s: &SessionRow, turn_id: &str) -> Result<TurnRow, EngineError> {
    open_turn(ctx, &s.id)?
        .filter(|turn| turn.id == turn_id)
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("turn {turn_id} of session {} is not running", s.id)))
}

pub(super) fn note_state(notes: &mut Vec<Note>, s: &SessionRow, field: &str, from: &str, to: &str, trigger: &str) {
    if from != to {
        notes.push(Note::SessionState {
            session_id: s.id.clone(),
            field: field.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            trigger: trigger.to_string(),
        });
    }
}

pub(super) fn set_status(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    to: &str,
    error: Option<&str>,
    trigger: &str,
) -> Result<(), EngineError> {
    let queued_at = (to == "queued").then(|| ctx.clock.now_ms());
    ctx.tx.execute(
        "UPDATE sessions SET status = ?2, error = ?3, queued_at = ?4, \
         idle_close_at = CASE WHEN ?2 IN ('ready', 'failed') THEN idle_close_at END, \
         quota_retry_at = CASE WHEN ?2 = 'failed' THEN quota_retry_at END WHERE id = ?1",
        params![s.id, to, error, queued_at],
    )?;
    note_state(notes, s, "status", &s.status, to, trigger);
    Ok(())
}

pub(super) fn set_alive(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, alive: bool, trigger: &str) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET process_alive = ?2, \
         close_sent_at = CASE WHEN ?2 THEN close_sent_at END, idle_close_at = CASE WHEN ?2 THEN idle_close_at END \
         WHERE id = ?1",
        params![s.id, alive],
    )?;
    note_state(notes, s, "process_alive", &s.process_alive.to_string(), &alive.to_string(), trigger);
    Ok(())
}

pub(super) fn set_task_state(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, to: &str, trigger: &str) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE sessions SET task_state = ?2 WHERE id = ?1",
        params![s.id, to],
    )?;
    if let Some(from) = &s.task_state {
        note_state(notes, s, "task_state", from, to, trigger);
    }
    Ok(())
}

pub(crate) fn settle(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    s: &SessionRow,
    trigger: &str,
    fault: Option<(&str, &str)>,
) -> Result<(), EngineError> {
    match &s.workflow_id {
        Some(workflow_id) => orchestration::settle(ctx, notes, effects, workflow_id, trigger, fault),
        None if s.owner == SESSION => subcall::settle(ctx, notes, effects, &s.id),
        None => Ok(()),
    }
}
