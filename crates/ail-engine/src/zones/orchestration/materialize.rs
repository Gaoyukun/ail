use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::{EPIC, PLAYBOOK, STORY, TERMINAL, dispatch, escalation, escalation_ratio, events, replace};
use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::reports;
use crate::zones::sessions::{Note, Refs, record};

pub(super) const LIVE: [&str; 3] = ["active", "waiting", "blocked"];

const SESSION_ASYNC: [(&str, &str); 2] = [
    (
        "background_job",
        "SELECT EXISTS (SELECT 1 FROM background_jobs WHERE session_id = ?1 AND state IN ('queued', 'running'))",
    ),
    (
        "sub_session_call",
        "SELECT EXISTS (SELECT 1 FROM sub_session_calls WHERE parent_session_id = ?1 AND state = 'pending')",
    ),
];

const SESSION_HELD: [(&str, &str); 2] = [
    (
        "wake_at",
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND wake_at IS NOT NULL)",
    ),
    (
        "held_input",
        "SELECT EXISTS (SELECT 1 FROM sessions s WHERE s.id = ?1 AND s.status = 'ready' \
                        AND EXISTS (SELECT 1 FROM session_inbox i WHERE i.session_id = s.id) \
                        AND (s.close_sent_at IS NOT NULL \
                             OR EXISTS (SELECT 1 FROM version_switches v WHERE v.client = s.client AND v.ended_at IS NULL)))",
    ),
];

const WORKFLOW_ADVANCES: [(&str, &str); 3] = [
    (
        "review_report",
        "SELECT EXISTS (SELECT 1 FROM reports r JOIN report_versions v ON v.report_id = r.id \
                        WHERE r.kind = 'R' AND v.state = 'waiting' \
                        AND (r.workflow_id = ?1 OR r.session_id IN (SELECT s.id FROM sessions s WHERE s.workflow_id = ?1 \
                                                                    AND s.task_state IN ('active', 'waiting', 'blocked'))))",
    ),
    (
        "child_workflow",
        "SELECT EXISTS (SELECT 1 FROM workflows c WHERE c.parent_workflow_id = ?1 \
                        AND c.state IN ('queued', 'running', 'waiting'))",
    ),
    (
        "pending_event",
        "SELECT EXISTS (SELECT 1 FROM events e WHERE e.target_workflow_id = ?1 AND e.state = 'pending' \
                        AND EXISTS (SELECT 1 FROM sessions s WHERE s.workflow_id = ?1 \
                                    AND s.task_state IN ('active', 'waiting', 'blocked') \
                                    AND s.permissions LIKE '%\"workflow_dispatch\"%'))",
    ),
];

struct SessionFacts {
    id: String,
    status: String,
    task_state: Option<String>,
    schedulable: bool,
}

impl SessionFacts {
    fn live(&self) -> bool {
        self.task_state.as_deref().is_some_and(|state| LIVE.contains(&state))
    }
}

struct WorkflowFacts {
    terminated: bool,
    faulted: bool,
    preparing: bool,
    closing_state: String,
    sessions: Vec<SessionFacts>,
    advance: Option<&'static str>,
}

struct GoalWorkflow {
    state: String,
    leaf: bool,
    path_queued: bool,
}

struct GoalFacts {
    kind: String,
    terminated: bool,
    pending_handoffs: i64,
    workflows: Vec<GoalWorkflow>,
    architect: Option<String>,
}

fn derive_workflow(facts: &WorkflowFacts) -> &'static str {
    if facts.terminated {
        return "terminated";
    }
    if facts.sessions.is_empty() {
        return match (facts.faulted, facts.preparing) {
            (true, _) => "failed",
            (false, true) => "queued",
            (false, false) => "pending",
        };
    }
    let live: Vec<&SessionFacts> = facts.sessions.iter().filter(|s| s.live()).collect();
    if live.is_empty() {
        return match (facts.faulted, facts.closing_state.as_str()) {
            (true, _) => "failed",
            (false, "running") => "running",
            (false, "done") => "done",
            _ => "terminated",
        };
    }
    if facts.faulted || live.iter().any(|s| s.status == "failed") {
        "failed"
    } else if live.iter().any(|s| s.task_state.as_deref() == Some("blocked")) {
        "blocked"
    } else if live.iter().any(|s| s.task_state.as_deref() == Some("waiting") || !s.schedulable) {
        "waiting"
    } else if facts.advance.is_some() || live.iter().any(|s| s.status == "running") {
        "running"
    } else if live.iter().any(|s| s.status == "queued") {
        "queued"
    } else {
        "failed"
    }
}

fn derive_goal(facts: &GoalFacts) -> (&'static str, bool) {
    if facts.terminated {
        return ("terminated", false);
    }
    let any = |states: &[&str]| facts.workflows.iter().any(|w| states.contains(&w.state.as_str()));
    if facts.workflows.iter().any(|w| !TERMINAL.contains(&w.state.as_str())) {
        return if any(&["failed"]) {
            ("failed", false)
        } else if any(&["waiting"]) {
            ("waiting", false)
        } else if any(&["running", "queued", "blocked"]) || facts.workflows.iter().any(|w| w.path_queued) {
            ("running", false)
        } else {
            ("failed", true)
        };
    }
    let to = match facts.kind.as_str() {
        EPIC if facts.architect.as_deref() == Some("done") => "completed",
        EPIC => "terminated",
        PLAYBOOK if facts.workflows.iter().filter(|w| w.leaf).all(|w| w.state == "done") => "completed",
        PLAYBOOK => "terminated",
        _ if facts.pending_handoffs > 0 => "running",
        _ if any(&["done"]) => "completed",
        _ => "terminated",
    };
    (to, false)
}

fn workflow_facts(conn: &Connection, workflow_id: &str) -> Result<WorkflowFacts, EngineError> {
    let (terminated, faulted, preparing, closing_state): (bool, bool, bool, String) = conn.query_row(
        "SELECT state = 'terminated', fault_kind IS NOT NULL, \
         EXISTS (SELECT 1 FROM worktrees t WHERE t.workflow_id = w.id AND t.state = 'active'), closing_state \
         FROM workflows w WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let sessions = conn
        .prepare("SELECT id, status, task_state, schedulable FROM sessions WHERE workflow_id = ?1")?
        .query_map(params![workflow_id], |row| {
            Ok(SessionFacts {
                id: row.get(0)?,
                status: row.get(1)?,
                task_state: row.get(2)?,
                schedulable: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut advance = None;
    for s in sessions.iter().filter(|s| s.live()) {
        advance = advance
            .or(session_async(conn, &s.id)?)
            .or(first_true(conn, &SESSION_HELD, &s.id)?);
    }
    if advance.is_none() {
        advance = first_true(conn, &WORKFLOW_ADVANCES, workflow_id)?;
    }
    Ok(WorkflowFacts {
        terminated,
        faulted,
        preparing,
        closing_state,
        sessions,
        advance,
    })
}

fn first_true(conn: &Connection, checks: &[(&'static str, &str)], id: &str) -> Result<Option<&'static str>, EngineError> {
    for (name, sql) in checks {
        if conn.query_row(sql, params![id], |row| row.get::<_, bool>(0))? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

pub(crate) fn session_async(conn: &Connection, session_id: &str) -> Result<Option<&'static str>, EngineError> {
    first_true(conn, &SESSION_ASYNC, session_id)
}

fn goal_facts(conn: &Connection, goal_id: &str) -> Result<GoalFacts, EngineError> {
    let (kind, terminated, pending_handoffs): (String, bool, i64) = conn.query_row(
        "SELECT kind, explicitly_terminated, pending_handoffs FROM goals WHERE id = ?1",
        params![goal_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if ![STORY, EPIC, PLAYBOOK].contains(&kind.as_str()) {
        return Err(EngineError::new(INVALID_ARGUMENT, format!("goal {goal_id} has kind {kind:?}")));
    }
    let raw_workflows = conn
        .prepare(
            "SELECT w.id, w.state, \
             NOT EXISTS (SELECT 1 FROM workflow_edges e WHERE e.from_id = w.id AND e.kind = 'depends_on'), \
             w.verified = 1 AND w.target_paths <> '[]' \
             AND NOT EXISTS (SELECT 1 FROM workflow_edges d JOIN workflows p ON p.id = d.from_id \
                             WHERE d.to_id = w.id AND d.kind = 'depends_on' AND p.state <> 'done') \
             FROM workflows w WHERE w.goal_id = ?1",
        )?
        .query_map(params![goal_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut workflows = Vec::with_capacity(raw_workflows.len());
    for (wid, state, leaf, check_path) in raw_workflows {
        let path_queued = state == "pending" && check_path && dispatch::target_paths_busy_on_conn(conn, &wid)?;
        workflows.push(GoalWorkflow {
            state,
            leaf,
            path_queued,
        });
    }
    let architect: Option<String> = conn
        .query_row(
            "SELECT state FROM workflows WHERE goal_id = ?1 AND role_class = 'architect' AND replaced = 0 \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![goal_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(GoalFacts {
        kind,
        terminated,
        pending_handoffs,
        workflows,
        architect,
    })
}

pub(super) fn driverless(conn: &Connection, workflow_id: &str) -> Result<Option<Value>, EngineError> {
    let facts = workflow_facts(conn, workflow_id)?;
    let live: Vec<&SessionFacts> = facts.sessions.iter().filter(|s| s.live()).collect();
    if facts.faulted || live.is_empty() || live.iter().any(|s| s.status == "failed") || derive_workflow(&facts) != "failed" {
        return Ok(None);
    }
    let children = conn
        .prepare("SELECT state, COUNT(*) FROM workflows WHERE parent_workflow_id = ?1 GROUP BY state ORDER BY state")?
        .query_map(params![workflow_id], |row| Ok((row.get::<_, String>(0)?, json!(row.get::<_, i64>(1)?))))?
        .collect::<Result<Map<String, Value>, _>>()?;
    let pending_events: i64 = conn.query_row(
        "SELECT COUNT(*) FROM events WHERE target_workflow_id = ?1 AND state = 'pending'",
        params![workflow_id],
        |row| row.get(0),
    )?;
    let live: Vec<Value> = live
        .iter()
        .map(|s| json!({ "session_id": s.id, "status": s.status, "task_state": s.task_state, "schedulable": s.schedulable }))
        .collect();
    Ok(Some(json!({ "live": live, "children": children, "pending_events": pending_events })))
}

pub fn workflow_state(conn: &Connection, workflow_id: &str) -> Result<&'static str, EngineError> {
    Ok(derive_workflow(&workflow_facts(conn, workflow_id)?))
}

pub fn workflow_subtitle(conn: &Connection, workflow_id: &str) -> Result<Option<&'static str>, EngineError> {
    let facts = workflow_facts(conn, workflow_id)?;
    if derive_workflow(&facts) != "running" {
        return Ok(None);
    }
    let live: Vec<&SessionFacts> = facts.sessions.iter().filter(|s| s.live()).collect();
    Ok(match live.as_slice() {
        [] => Some("closing"),
        live if live.iter().any(|s| s.status == "running") => None,
        _ => facts.advance,
    })
}

pub fn goal_state(conn: &Connection, goal_id: &str) -> Result<&'static str, EngineError> {
    Ok(derive_goal(&goal_facts(conn, goal_id)?).0)
}

pub(crate) fn settle(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    trigger: &str,
    fault: Option<(&str, &str)>,
) -> Result<(), EngineError> {
    let (from, has_fault): (String, bool) = ctx.tx.query_row(
        "SELECT state, fault_kind IS NOT NULL FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if from == "terminated" {
        return Ok(());
    }
    let judged = match fault {
        Some(_) => None,
        None => escalation::judge(ctx, notes, workflow_id)?,
    };
    let fault = fault.or(judged.as_ref().map(|(kind, reason)| (kind.as_str(), reason.as_str())));
    let mut facts = workflow_facts(ctx.tx, workflow_id)?;
    facts.faulted |= fault.is_some();
    let to = derive_workflow(&facts);
    let now = ctx.clock.now_ms();
    let finished_at = TERMINAL.contains(&to).then_some(now);
    match fault.filter(|_| !has_fault) {
        Some((kind, reason)) => {
            ctx.tx.execute(
                "UPDATE workflows SET state = ?2, finished_at = ?3, fault_kind = ?4, fault_reason = ?5, fault_at = ?6 WHERE id = ?1",
                params![workflow_id, to, finished_at, kind, reason, now],
            )?;
            fault_noted(ctx, notes, workflow_id, kind, reason, "set")?;
        }
        None if from != to => {
            ctx.tx.execute(
                "UPDATE workflows SET state = ?2, finished_at = ?3 WHERE id = ?1",
                params![workflow_id, to, finished_at],
            )?;
        }
        None => {}
    }
    if from == to {
        return Ok(());
    }
    moved(ctx, notes, effects, workflow_id, &from, to, trigger)
}

pub(super) fn noted(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str, from: &str, to: &str, trigger: &str) -> Result<(), EngineError> {
    let (goal_id, project): (String, String) = ctx.tx.query_row(
        "SELECT goal_id, project FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    notes.push(Note::WorkflowTransition {
        workflow_id: workflow_id.to_string(),
        from: from.to_string(),
        to: to.to_string(),
        trigger: trigger.to_string(),
    });
    record(
        ctx,
        "workflow.transition",
        Refs {
            goal: Some(&goal_id),
            project: Some(&project),
            workflow: Some(workflow_id),
            ..Refs::default()
        },
        &format!("workflow {workflow_id} {from} -> {to}"),
        json!({ "from": from, "to": to, "trigger": trigger }),
    )
}

pub(super) fn moved(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    from: &str,
    to: &str,
    trigger: &str,
) -> Result<(), EngineError> {
    noted(ctx, notes, workflow_id, from, to, trigger)?;
    let (goal_id, parent): (String, Option<String>) = ctx.tx.query_row(
        "SELECT goal_id, parent_workflow_id FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if TERMINAL.contains(&to) {
        events::close_queue(ctx, notes, workflow_id)?;
        reports::workflow_ended(ctx, notes, workflow_id, &format!("workflow_{to}"))?;
    }
    if TERMINAL.contains(&to) || to == "failed" {
        events::workflow_ended(ctx, notes, workflow_id, to, trigger)?;
    }
    if to == "done" {
        start_successors(ctx, notes, effects, workflow_id)?;
    }
    if TERMINAL.contains(&to) {
        start_path_waiters(ctx, notes, effects, workflow_id)?;
    }
    if let Some(parent) = &parent {
        settle(ctx, notes, effects, parent, &format!("child {workflow_id} {to}"), None)?;
    }
    settle_goal(ctx, notes, &goal_id, &format!("workflow {workflow_id} {to}"))
}

pub(super) fn fault_noted(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    workflow_id: &str,
    kind: &str,
    reason: &str,
    action: &str,
) -> Result<(), EngineError> {
    let (goal_id, project): (String, String) = ctx.tx.query_row(
        "SELECT goal_id, project FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    notes.push(Note::WorkflowFault {
        workflow_id: workflow_id.to_string(),
        kind: kind.to_string(),
        reason: reason.to_string(),
        action: action.to_string(),
    });
    record(
        ctx,
        "workflow.fault",
        Refs {
            goal: Some(&goal_id),
            project: Some(&project),
            workflow: Some(workflow_id),
            ..Refs::default()
        },
        &format!("workflow {workflow_id} fault {kind} {action}"),
        json!({ "kind": kind, "reason": reason, "action": action }),
    )
}

fn start_successors(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, workflow_id: &str) -> Result<(), EngineError> {
    let ready = ctx
        .tx
        .prepare(
            "SELECT w.id FROM workflow_edges e JOIN workflows w ON w.id = e.to_id \
             WHERE e.from_id = ?1 AND e.kind = 'depends_on' AND w.state = 'pending' AND w.verified = 1 \
             AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.workflow_id = w.id) \
             AND NOT EXISTS (SELECT 1 FROM workflow_edges d JOIN workflows p ON p.id = d.from_id \
                             WHERE d.to_id = w.id AND d.kind = 'depends_on' AND p.state <> 'done') \
             ORDER BY w.created_at, w.id",
        )?
        .query_map(params![workflow_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for successor in ready {
        dispatch::start(ctx, notes, effects, &successor, "dependencies_done")?;
    }
    Ok(())
}

pub(super) fn settle_goal(ctx: &Ctx<'_>, notes: &mut Vec<Note>, goal_id: &str, trigger: &str) -> Result<(), EngineError> {
    let from: String = ctx
        .tx
        .query_row("SELECT state FROM goals WHERE id = ?1", params![goal_id], |row| row.get(0))?;
    let (to, deadlock) = derive_goal(&goal_facts(ctx.tx, goal_id)?);
    if from == to {
        return Ok(());
    }
    if deadlock {
        replace::deadlocked(ctx, notes, goal_id)?;
    }
    let finished_at = matches!(to, "completed" | "terminated").then(|| ctx.clock.now_ms());
    ctx.tx.execute(
        "UPDATE goals SET state = ?2, finished_at = ?3 WHERE id = ?1",
        params![goal_id, to, finished_at],
    )?;
    goal_noted(ctx, notes, goal_id, &from, to, trigger)
}

pub(super) fn goal_noted(ctx: &Ctx<'_>, notes: &mut Vec<Note>, goal_id: &str, from: &str, to: &str, trigger: &str) -> Result<(), EngineError> {
    notes.push(Note::GoalTransition {
        goal_id: goal_id.to_string(),
        from: from.to_string(),
        to: to.to_string(),
        trigger: trigger.to_string(),
    });
    record(
        ctx,
        "goal.transition",
        Refs {
            goal: Some(goal_id),
            ..Refs::default()
        },
        &format!("goal {goal_id} {from} -> {to}"),
        json!({ "from": from, "to": to, "trigger": trigger }),
    )?;
    escalation_ratio::finished(ctx, notes, goal_id, to)
}

fn start_path_waiters(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, workflow_id: &str) -> Result<(), EngineError> {
    let (project, raw): (String, String) = ctx.tx.query_row(
        "SELECT project, target_paths FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if raw == "[]" {
        return Ok(());
    }
    let candidates = ctx
        .tx
        .prepare(
            "SELECT w.id FROM workflows w \
             WHERE w.project = ?1 AND w.id <> ?2 AND w.state = 'pending' AND w.verified = 1 AND w.target_paths <> '[]' \
             AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.workflow_id = w.id) \
             AND NOT EXISTS (SELECT 1 FROM worktrees t WHERE t.workflow_id = w.id AND t.state = 'active') \
             ORDER BY w.created_at, w.id",
        )?
        .query_map(params![project, workflow_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for waiter in candidates {
        if dispatch::startable(ctx, &waiter)? {
            dispatch::start(ctx, notes, effects, &waiter, "target_paths_free")?;
        }
    }
    Ok(())
}
