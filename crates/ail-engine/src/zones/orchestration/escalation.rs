use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::dispatch_rules::GOAL_TERMINATED;
use super::events::{self, Incoming};
use super::materialize::{driverless, settle, settle_goal};
use super::{EVENT_MAX_BYTES, OrchestrationReply, PLAYBOOK, event_bytes, send};
use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::{Ctx, require};
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::sessions::{Note, Refs, TASK_STATE_CONFLICT, record};

pub const ORCHESTRATOR_UNAVAILABLE: &str = "ORCHESTRATOR_UNAVAILABLE";
pub const ORPHAN_BLOCKED_DROPPED: &str = "ORPHAN_BLOCKED_DROPPED";
pub const ORPHAN_BLOCKED_UNHANDLED: &str = "ORPHAN_BLOCKED_UNHANDLED";
const ORPHAN_BLOCKED: &str = "orphan_blocked";
const HANDOFF_FAILED: &str = "handoff_failed";
const DRIVER_LOST: &str = "driver_lost";
const BLOCKED: &str = "workflow.blocked";
const UNHANDLED: &str = "workflow.blocked_unhandled";
const STALLED: &str = "workflow.stalled";
const HANDOFF: &str = "handoff";
const ENGINE: &str = "engine";
const STALLED_SUMMARY: &str = "nothing drives this workflow any more: no child workflow is queued, running or waiting, no event is \
                               pending and you set no wake; dispatch or unblock work, push a review report and report waiting, \
                               report done, or report progress with wake_after_s. Ending the next turn the same way fails the \
                               workflow with driver_lost";

pub(crate) enum Raise {
    Blocked(String),
    Handoff(String),
}

pub(crate) struct Fault {
    pub(crate) trigger: &'static str,
    pub(crate) kind: &'static str,
    pub(crate) reason: String,
}

struct Consumed {
    id: i64,
    target: Option<String>,
    kind: String,
    goal_id: Option<String>,
    workflow_id: Option<String>,
}

impl Consumed {
    fn source(&self) -> Result<&str, EngineError> {
        self.workflow_id
            .as_deref()
            .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("{} event {} names no workflow", self.kind, self.id)))
    }
}

pub(crate) fn fits_event(what: &str, text: &str) -> Result<(), String> {
    let bytes = event_bytes(text, None);
    if bytes > EVENT_MAX_BYTES {
        return Err(format!(
            "{what} takes {bytes} bytes, over the {EVENT_MAX_BYTES}-byte event limit; put the details in a file and name it"
        ));
    }
    Ok(())
}

pub(crate) fn dispatches(ctx: &Ctx<'_>, session_id: &str) -> Result<bool, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT owner = 'workflow' AND permissions LIKE '%\"workflow_dispatch\"%' FROM sessions WHERE id = ?1",
        params![session_id],
        |row| row.get(0),
    )?)
}

fn available(ctx: &Ctx<'_>, target: Option<&str>) -> Result<bool, EngineError> {
    Ok(match target {
        Some(workflow_id) => ctx.tx.query_row(
            "SELECT state NOT IN ('done', 'terminated', 'failed') FROM workflows WHERE id = ?1",
            params![workflow_id],
            |row| row.get(0),
        )?,
        None => ctx.tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE owner = 'server' AND status <> 'failed')",
            [],
            |row| row.get(0),
        )?,
    })
}

fn pending(ctx: &Ctx<'_>, event_id: i64) -> Result<bool, EngineError> {
    Ok(ctx
        .tx
        .query_row("SELECT state = 'pending' FROM events WHERE id = ?1", params![event_id], |row| row.get(0))?)
}

fn blocked(ctx: &Ctx<'_>, workflow_id: &str) -> Result<bool, EngineError> {
    Ok(ctx
        .tx
        .query_row("SELECT state = 'blocked' FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?)
}

fn blocked_reason(ctx: &Ctx<'_>, workflow_id: &str) -> Result<String, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT summary FROM events WHERE workflow_id = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1",
        params![workflow_id, BLOCKED],
        |row| row.get(0),
    )?)
}

fn handed(ctx: &Ctx<'_>, goal_id: &str, by: i64) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE goals SET pending_handoffs = pending_handoffs + ?2 WHERE id = ?1 AND explicitly_terminated = 0",
        params![goal_id, by],
    )?;
    Ok(())
}

fn hand_over(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    workflow_id: &str,
    source_ref: &str,
    next: &str,
) -> Result<i64, EngineError> {
    let (goal_id, role_class): (String, String) = ctx.tx.query_row(
        "SELECT goal_id, role_class FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (event_id, _) = events::insert(
        ctx,
        notes,
        &Incoming {
            target: None,
            source: "session",
            origin_kind: &role_class,
            source_ref,
            kind: HANDOFF,
            summary: next,
            payload: None,
            dedup_key: None,
            goal_id: Some(&goal_id),
            workflow_id: Some(workflow_id),
        },
    )?;
    handed(ctx, &goal_id, 1)?;
    Ok(event_id)
}

fn lose_handoff(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    event: &Consumed,
    reason: &str,
) -> Result<(), EngineError> {
    let goal_id = event
        .goal_id
        .as_deref()
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("handoff event {} names no goal", event.id)))?;
    let workflow_id = event.source()?;
    handed(ctx, goal_id, -1)?;
    settle(ctx, notes, effects, workflow_id, HANDOFF_FAILED, Some((HANDOFF_FAILED, reason)))
}

fn orphan(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, workflow_id: &str, trigger: &str) -> Result<(), EngineError> {
    let reason = blocked_reason(ctx, workflow_id)?;
    settle(ctx, notes, effects, workflow_id, trigger, Some((ORPHAN_BLOCKED, reason.as_str())))
}

fn consumed_in(ctx: &Ctx<'_>, turn_id: &str) -> Result<Vec<Consumed>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT id, target_workflow_id, kind, goal_id, workflow_id FROM events \
             WHERE consumed_turn_id = ?1 AND kind IN (?2, ?3, ?4) ORDER BY id",
        )?
        .query_map(params![turn_id, HANDOFF, BLOCKED, UNHANDLED], |row| {
            Ok(Consumed {
                id: row.get(0)?,
                target: row.get(1)?,
                kind: row.get(2)?,
                goal_id: row.get(3)?,
                workflow_id: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?)
}

pub(super) fn judge(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str) -> Result<Option<(String, String)>, EngineError> {
    let Some(snapshot) = driverless(ctx.tx, workflow_id)? else {
        return Ok(None);
    };
    let (goal_id, project): (String, String) = ctx.tx.query_row(
        "SELECT goal_id, project FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    notes.push(Note::DriverLost {
        workflow_id: workflow_id.to_string(),
        snapshot: snapshot.clone(),
    });
    record(
        ctx,
        "workflow.driver_lost",
        Refs {
            goal: Some(&goal_id),
            project: Some(&project),
            workflow: Some(workflow_id),
            ..Refs::default()
        },
        &format!("workflow {workflow_id} lost its driver"),
        snapshot,
    )?;
    let reason = format!(
        "workflow {workflow_id} has a live node that nothing drives: no running turn, queued input, session wait or orchestration advance"
    );
    Ok(Some((DRIVER_LOST.to_string(), reason)))
}

pub(crate) fn raise(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    session_id: &str,
    workflow_id: &str,
    raised: Raise,
) -> Result<Option<Fault>, EngineError> {
    match raised {
        Raise::Blocked(reason) => escalate(ctx, notes, workflow_id, &reason),
        Raise::Handoff(next) => {
            let open = available(ctx, None)?;
            let event_id = hand_over(ctx, notes, workflow_id, session_id, &next)?;
            if open {
                return Ok(None);
            }
            events::discard(ctx, notes, event_id, None, ORCHESTRATOR_UNAVAILABLE)?;
            let goal_id: String = ctx
                .tx
                .query_row("SELECT goal_id FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?;
            handed(ctx, &goal_id, -1)?;
            Ok(Some(Fault {
                trigger: HANDOFF_FAILED,
                kind: HANDOFF_FAILED,
                reason: format!("the Router is missing or failed, so handoff event {event_id} reached nobody"),
            }))
        }
    }
}

fn escalate(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str, reason: &str) -> Result<Option<Fault>, EngineError> {
    let (goal_id, kind, role_class, target): (String, String, String, Option<String>) = ctx.tx.query_row(
        "SELECT w.goal_id, g.kind, w.role_class, w.parent_workflow_id FROM workflows w JOIN goals g ON g.id = w.goal_id \
         WHERE w.id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if kind == PLAYBOOK {
        return Ok(Some(Fault {
            trigger: "report",
            kind: ORPHAN_BLOCKED,
            reason: reason.to_string(),
        }));
    }
    let open = available(ctx, target.as_deref())?;
    let (event_id, _) = events::insert(
        ctx,
        notes,
        &Incoming {
            target: target.clone(),
            source: ENGINE,
            origin_kind: &role_class,
            source_ref: workflow_id,
            kind: BLOCKED,
            summary: reason,
            payload: None,
            dedup_key: None,
            goal_id: Some(&goal_id),
            workflow_id: Some(workflow_id),
        },
    )?;
    if open {
        return Ok(None);
    }
    if pending(ctx, event_id)? {
        events::discard(ctx, notes, event_id, target, ORCHESTRATOR_UNAVAILABLE)?;
    }
    Ok(Some(Fault {
        trigger: ORCHESTRATOR_UNAVAILABLE,
        kind: ORPHAN_BLOCKED,
        reason: reason.to_string(),
    }))
}

pub(crate) fn turn_over(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    turn_id: &str,
) -> Result<(), EngineError> {
    let consumed = consumed_in(ctx, turn_id)?;
    if consumed.is_empty() {
        return Ok(());
    }
    for event in consumed.iter().filter(|event| event.kind == HANDOFF) {
        let goal_id = event
            .goal_id
            .as_deref()
            .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("handoff event {} names no goal", event.id)))?;
        handed(ctx, goal_id, -1)?;
        settle_goal(ctx, notes, goal_id, &format!("handoff event {} read", event.id))?;
    }
    let attentive: bool = ctx.tx.query_row(
        "SELECT status = 'ready' AND (owner = 'server' OR task_state = 'active') FROM sessions WHERE id = ?1",
        params![session_id],
        |row| row.get(0),
    )?;
    if !attentive {
        return Ok(());
    }
    for event in consumed.iter().filter(|event| event.kind != HANDOFF) {
        let workflow_id = event.source()?;
        if !blocked(ctx, workflow_id)? {
            continue;
        }
        if event.kind == UNHANDLED {
            orphan(ctx, notes, effects, workflow_id, ORPHAN_BLOCKED_UNHANDLED)?;
            continue;
        }
        let summary = format!(
            "workflow {workflow_id} is still blocked after you read its workflow.blocked event {}; unblock it with workflow_send, \
             replace or terminate it, or escalate by reporting waiting or blocked yourself. If it is still blocked after your next \
             turn, it fails as orphan_blocked",
            event.id
        );
        let payload = json!({ "blocked_event": event.id });
        let dedup_key = format!("{UNHANDLED}:{}", event.id);
        events::insert(
            ctx,
            notes,
            &Incoming {
                target: event.target.clone(),
                source: ENGINE,
                origin_kind: ENGINE,
                source_ref: workflow_id,
                kind: UNHANDLED,
                summary: &summary,
                payload: Some(&payload),
                dedup_key: Some(&dedup_key),
                goal_id: event.goal_id.as_deref(),
                workflow_id: Some(workflow_id),
            },
        )?;
    }
    Ok(())
}

pub(crate) fn turn_lost(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    turn_id: &str,
    error: &str,
) -> Result<(), EngineError> {
    for event in consumed_in(ctx, turn_id)? {
        if event.kind == HANDOFF {
            let reason = format!("the Router turn {turn_id} that read handoff event {} failed: {error}", event.id);
            lose_handoff(ctx, notes, effects, &event, &reason)?;
            continue;
        }
        let workflow_id = event.source()?;
        if blocked(ctx, workflow_id)? {
            orphan(ctx, notes, effects, workflow_id, ORCHESTRATOR_UNAVAILABLE)?;
        }
    }
    Ok(())
}

pub(crate) fn turn_resumed(ctx: &Ctx<'_>, interrupted: &str, turn_id: &str) -> Result<(), EngineError> {
    ctx.tx.execute(
        "UPDATE events SET consumed_turn_id = ?2 WHERE consumed_turn_id = ?1",
        params![interrupted, turn_id],
    )?;
    Ok(())
}

pub(crate) fn stalled(ctx: &Ctx<'_>, notes: &mut Vec<Note>, session_id: &str, turn_id: &str) -> Result<(), EngineError> {
    if !dispatches(ctx, session_id)? {
        return Ok(());
    }
    let (workflow_id, goal_id): (String, String) = ctx.tx.query_row(
        "SELECT w.id, w.goal_id FROM sessions s JOIN workflows w ON w.id = s.workflow_id WHERE s.id = ?1",
        params![session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if driverless(ctx.tx, &workflow_id)?.is_none() {
        return Ok(());
    }
    let reminded: bool = ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE consumed_turn_id = ?1 AND kind = ?2)",
        params![turn_id, STALLED],
        |row| row.get(0),
    )?;
    if reminded {
        return Ok(());
    }
    events::insert(
        ctx,
        notes,
        &Incoming {
            target: Some(workflow_id.clone()),
            source: ENGINE,
            origin_kind: ENGINE,
            source_ref: &workflow_id,
            kind: STALLED,
            summary: STALLED_SUMMARY,
            payload: None,
            dedup_key: None,
            goal_id: Some(&goal_id),
            workflow_id: Some(&workflow_id),
        },
    )?;
    Ok(())
}

pub(super) fn dropped(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, event_id: i64, why: &str) -> Result<(), EngineError> {
    let event: Consumed = ctx.tx.query_row(
        "SELECT id, target_workflow_id, kind, goal_id, workflow_id FROM events WHERE id = ?1",
        params![event_id],
        |row| {
            Ok(Consumed {
                id: row.get(0)?,
                target: row.get(1)?,
                kind: row.get(2)?,
                goal_id: row.get(3)?,
                workflow_id: row.get(4)?,
            })
        },
    )?;
    match (event.kind.as_str(), event.workflow_id.as_deref()) {
        (HANDOFF, _) => {
            let reason = format!("handoff event {event_id} was dropped: {why}");
            lose_handoff(ctx, notes, effects, &event, &reason)?;
        }
        (BLOCKED | UNHANDLED, Some(workflow_id)) if blocked(ctx, workflow_id)? => {
            let more: bool = ctx.tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM events WHERE COALESCE(target_workflow_id, '') = COALESCE(?1, '') \
                 AND workflow_id = ?2 AND state = 'pending')",
                params![event.target, workflow_id],
                |row| row.get(0),
            )?;
            if !more {
                orphan(ctx, notes, effects, workflow_id, ORPHAN_BLOCKED_DROPPED)?;
            }
        }
        _ => {}
    }
    match &event.target {
        Some(target) => settle(ctx, notes, effects, target, "event_dropped", None),
        None => Ok(()),
    }
}

pub(super) fn retry_handoff(ctx: &Ctx<'_>, actor: &Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
    require(actor, &Actor::Human, "retry a handoff")?;
    let w = send::load(ctx, workflow_id)?;
    if w.goal_terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {} was terminated; its handoffs stay as they are", w.goal_id),
        ));
    }
    if w.fault.as_ref().is_none_or(|(kind, _)| kind != HANDOFF_FAILED) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {} has no handoff_failed fault; only a failed handoff is retried", w.id),
        ));
    }
    if !available(ctx, None)? {
        return Err(EngineError::new(
            TASK_STATE_CONFLICT,
            "the Router is missing or failed; open or recover the Router, then retry the handoff",
        ));
    }
    let (next, source_ref): (String, String) = ctx
        .tx
        .query_row(
            "SELECT summary, source_ref FROM events WHERE workflow_id = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1",
            params![w.id, HANDOFF],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("workflow {} never handed off", w.id)))?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    send::clear(ctx, &mut notes, &w)?;
    hand_over(ctx, &mut notes, &w.id, &source_ref, &next)?;
    settle(ctx, &mut notes, &mut effects, &w.id, "retry_handoff", None)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Settled { notes }),
        effects,
    ))
}
