use std::collections::BTreeSet;

use ail_config::{Catalog, TemplateRef};
use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use ail_engine::zones::reports::ReportNote;
use ail_engine::zones::sessions::{Note, SessionsCommand, SessionsEffect, SessionsReply};
use ail_engine::zones::tools::jobs::{JobState, JobsCommand, JobsEffect, JobsReply};
use ail_engine::zones::tools::resources::ResourcesEffect;
use ail_engine::zones::tools::seats::SeatNote;
use ail_engine::zones::tools::{ToolsCommand, ToolsEffect, ToolsReply};
use ail_engine::{Actor, Command, EffectAction, EngineError, Outcome, Reply};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use crate::push::{ChangeKind, Entity, InteractionKind as Kind, Signal};
use crate::zones::notes_of;

const DEPENDENCIES_DONE: &str = "dependencies_done";
const CLOSING_FAILED: &str = "closing_failed";

pub(crate) struct Entry {
    actor: Actor,
    act: Act,
}

enum Act {
    Dispatch,
    Replace,
    Send { interrupt: bool },
    Terminate { workflow_id: Option<String> },
    Verify,
    Message,
    Cancel,
    Takeover,
    Handback,
    Call,
    JobStarted { job_id: String },
    JobEnded { job_id: String, state: JobState, exit_code: Option<i32> },
    Other,
}

#[derive(Default)]
pub(crate) struct Projected {
    pub(crate) changed: Vec<(ChangeKind, Option<String>)>,
    pub(crate) signals: Vec<Signal>,
}

impl Projected {
    fn change(&mut self, kind: ChangeKind, id: Option<String>) {
        if !self.changed.contains(&(kind, id.clone())) {
            self.changed.push((kind, id));
        }
    }

    fn signal(&mut self, kind: Kind, from: Entity, to: Entity, goal_id: Option<String>, detail: Value) {
        self.signals.push(Signal::new(kind, from, to, goal_id, detail));
    }
}

impl Entry {
    pub(crate) fn engine() -> Entry {
        Entry {
            actor: Actor::Engine,
            act: Act::Other,
        }
    }

    pub(crate) fn of(actor: &Actor, command: &Command) -> Entry {
        let act = match command {
            Command::Orchestration(command) => match command {
                OrchestrationCommand::CreateGoal { .. }
                | OrchestrationCommand::WorkflowDispatch(_)
                | OrchestrationCommand::ModuleDispatch(_) => Act::Dispatch,
                OrchestrationCommand::ArchitectReplace { .. } | OrchestrationCommand::ReplaceWorkflow { .. } => Act::Replace,
                OrchestrationCommand::WorkflowSend { interrupt, .. } => Act::Send {
                    interrupt: interrupt.unwrap_or(false),
                },
                OrchestrationCommand::WorkflowTerminate { workflow_id, .. } => Act::Terminate {
                    workflow_id: workflow_id.clone(),
                },
                OrchestrationCommand::VerifyWorkflow { .. } => Act::Verify,
                _ => Act::Other,
            },
            Command::Sessions(command) => match command {
                SessionsCommand::Message { .. } => Act::Message,
                SessionsCommand::Cancel { .. } => Act::Cancel,
                SessionsCommand::Takeover { .. } => Act::Takeover,
                SessionsCommand::Handback { .. } => Act::Handback,
                SessionsCommand::Call { .. } => Act::Call,
                _ => Act::Other,
            },
            Command::Tools(ToolsCommand::Jobs(JobsCommand::Started { job_id, .. })) => Act::JobStarted {
                job_id: job_id.clone(),
            },
            Command::Tools(ToolsCommand::Jobs(JobsCommand::Ended {
                job_id, state, exit_code, ..
            })) => Act::JobEnded {
                job_id: job_id.clone(),
                state: *state,
                exit_code: *exit_code,
            },
            _ => Act::Other,
        };
        Entry {
            actor: actor.clone(),
            act,
        }
    }
}

pub(crate) fn journal_mark(tx: &Transaction<'_>) -> Result<i64, EngineError> {
    Ok(tx.query_row("SELECT COALESCE(MAX(id), 0) FROM journal", [], |row| row.get(0))?)
}

pub(crate) fn project(
    tx: &Transaction<'_>,
    catalog: Option<&Catalog>,
    mark: i64,
    entry: &Entry,
    outcome: &Outcome,
) -> Result<Projected, EngineError> {
    let mut out = Projected::default();
    journaled(tx, mark, &mut out)?;
    effects(tx, outcome, &mut out)?;
    acted(tx, entry, &outcome.reply, &mut out)?;
    let notes = notes_of(&outcome.reply);
    let done: BTreeSet<&str> = notes
        .iter()
        .filter_map(|note| match note {
            Note::WorkflowTransition { workflow_id, to, .. } if to == "done" => Some(workflow_id.as_str()),
            _ => None,
        })
        .collect();
    for note in notes {
        noted(tx, catalog, entry, note, &done, &mut out)?;
    }
    Ok(out)
}

fn journaled(tx: &Transaction<'_>, mark: i64, out: &mut Projected) -> Result<(), EngineError> {
    if journal_mark(tx)? == mark {
        return Ok(());
    }
    out.change(ChangeKind::Journal, None);
    let goals = distinct(tx, "SELECT DISTINCT goal_id FROM journal WHERE id > ?1 AND goal_id IS NOT NULL ORDER BY goal_id", mark)?;
    if !goals.is_empty() {
        out.change(ChangeKind::Goals, None);
    }
    for goal in goals {
        out.change(ChangeKind::Goal, Some(goal));
    }
    let workflows = distinct(
        tx,
        "SELECT DISTINCT workflow_id FROM journal WHERE id > ?1 AND workflow_id IS NOT NULL ORDER BY workflow_id",
        mark,
    )?;
    for workflow in workflows {
        out.change(ChangeKind::Workflow, Some(workflow));
    }
    Ok(())
}

fn distinct(tx: &Transaction<'_>, sql: &str, mark: i64) -> Result<Vec<String>, EngineError> {
    let mut statement = tx.prepare(sql)?;
    let rows = statement
        .query_map(params![mark], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn effects(tx: &Transaction<'_>, outcome: &Outcome, out: &mut Projected) -> Result<(), EngineError> {
    for effect in &outcome.effects {
        match &effect.action {
            EffectAction::Sessions(SessionsEffect::Close { session_id }) => {
                out.change(ChangeKind::Sessions, None);
                out.change(ChangeKind::Session, Some(session_id.clone()));
            }
            EffectAction::Tools(ToolsEffect::Jobs(JobsEffect::Kill { job_id, session_id })) => {
                let session = (!session_id.is_empty()).then(|| session_id.clone());
                out.change(ChangeKind::Jobs, session);
                let state: String =
                    tx.query_row("SELECT state FROM background_jobs WHERE id = ?1", params![job_id], |row| row.get(0))?;
                if state == "killed" && !session_id.is_empty() {
                    job_ended(tx, out, job_id, session_id, "killed", None)?;
                }
            }
            EffectAction::Tools(ToolsEffect::Resources(ResourcesEffect::Grant { job_id })) => {
                let session: Option<String> =
                    tx.query_row("SELECT session_id FROM background_jobs WHERE id = ?1", params![job_id], |row| row.get(0))?;
                out.change(ChangeKind::Jobs, session);
            }
            _ => {}
        }
    }
    Ok(())
}

fn acted(tx: &Transaction<'_>, entry: &Entry, reply: &Reply, out: &mut Projected) -> Result<(), EngineError> {
    match (&entry.act, reply) {
        (
            Act::Message | Act::Cancel | Act::Takeover | Act::Handback,
            Reply::Sessions(SessionsReply::Applied { session_id, turn_id, .. }),
        ) => {
            let (kind, detail) = match entry.act {
                Act::Message => (Kind::SessionMessage, json!({ "queued": turn_id.is_none() })),
                Act::Cancel => (Kind::SessionCancel, json!({})),
                Act::Takeover => (Kind::SessionTakeover, json!({})),
                _ => (Kind::SessionHandback, json!({})),
            };
            let (workflow_id, goal_id): (Option<String>, Option<String>) = tx.query_row(
                "SELECT workflow_id, goal_id FROM sessions WHERE id = ?1",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if matches!(entry.act, Act::Takeover | Act::Handback) {
                if let Some(workflow_id) = &workflow_id {
                    out.change(ChangeKind::Workflow, Some(workflow_id.clone()));
                }
                if let Some(goal_id) = &goal_id {
                    out.change(ChangeKind::Goal, Some(goal_id.clone()));
                }
            }
            let from = origin(tx, &entry.actor)?;
            out.signal(kind, from, Entity::Session { id: session_id.clone() }, goal_id, detail);
        }
        (
            Act::Terminate { workflow_id: target },
            Reply::Orchestration(OrchestrationReply::Terminated {
                goal_id, workflow_ids, ..
            }),
        ) => {
            let from = origin(tx, &entry.actor)?;
            for workflow_id in workflow_ids {
                let cascade = target.as_ref() != Some(workflow_id);
                out.signal(
                    Kind::WorkflowTerminated,
                    from.clone(),
                    Entity::Workflow { id: workflow_id.clone() },
                    Some(goal_id.clone()),
                    json!({ "cascade": cascade }),
                );
            }
        }
        (Act::Verify, Reply::Orchestration(OrchestrationReply::Verified { workflow_id, .. })) => {
            out.change(ChangeKind::Workflow, Some(workflow_id.clone()));
            let from = origin(tx, &entry.actor)?;
            let goal_id = goal_of(tx, workflow_id)?;
            out.signal(
                Kind::WorkflowVerified,
                from,
                Entity::Workflow { id: workflow_id.clone() },
                Some(goal_id),
                json!({}),
            );
        }
        (Act::Call, Reply::Sessions(SessionsReply::Called { call_id, .. })) => {
            let (parent, child, preset): (String, String, String) = tx.query_row(
                "SELECT parent_session_id, child_session_id, preset FROM sub_session_calls WHERE id = ?1",
                params![call_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let goal_id = session_goal(tx, &parent)?;
            out.signal(
                Kind::SubcallStarted,
                Entity::Session { id: parent },
                Entity::Session { id: child },
                goal_id,
                json!({ "call_id": call_id, "preset": preset }),
            );
        }
        (
            Act::JobStarted { job_id },
            Reply::Tools(ToolsReply::Jobs(JobsReply::Recorded {
                session_id: Some(session_id),
                changed: true,
                ..
            })),
        ) => {
            let client: String =
                tx.query_row("SELECT client FROM background_jobs WHERE id = ?1", params![job_id], |row| row.get(0))?;
            let goal_id = session_goal(tx, session_id)?;
            out.signal(
                Kind::JobStarted,
                Entity::Session { id: session_id.clone() },
                Entity::Job { id: job_id.clone() },
                goal_id,
                json!({ "client": client }),
            );
        }
        (
            Act::JobEnded {
                job_id,
                state,
                exit_code,
            },
            Reply::Tools(ToolsReply::Jobs(JobsReply::Recorded {
                session_id: Some(session_id),
                changed: true,
                ..
            })),
        ) => job_ended(tx, out, job_id, session_id, job_state(*state), *exit_code)?,
        _ => {}
    }
    Ok(())
}

fn job_ended(
    tx: &Transaction<'_>,
    out: &mut Projected,
    job_id: &str,
    session_id: &str,
    state: &str,
    exit_code: Option<i32>,
) -> Result<(), EngineError> {
    let goal_id = session_goal(tx, session_id)?;
    out.signal(
        Kind::JobEnded,
        Entity::Job { id: job_id.to_string() },
        Entity::Session { id: session_id.to_string() },
        goal_id,
        json!({ "state": state, "exit_code": exit_code }),
    );
    Ok(())
}

fn job_state(state: JobState) -> &'static str {
    match state {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Exited => "exited",
        JobState::Killed => "killed",
        JobState::Lost => "lost",
    }
}

fn noted(
    tx: &Transaction<'_>,
    catalog: Option<&Catalog>,
    entry: &Entry,
    note: &Note,
    done: &BTreeSet<&str>,
    out: &mut Projected,
) -> Result<(), EngineError> {
    match note {
        Note::EventIngested {
            event_id,
            dedup_hit: false,
            target: None,
            kind,
            ..
        } => {
            let (source, source_ref, goal_id): (String, String, Option<String>) = tx.query_row(
                "SELECT source, source_ref, goal_id FROM events WHERE id = ?1",
                params![event_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let from = match source.as_str() {
                "user" => Entity::Human,
                "plugin" => Entity::Plugin { id: source_ref },
                "session" => party(tx, &source_ref)?,
                _ => Entity::Desk,
            };
            let to = router(tx)?;
            out.signal(Kind::EventEnqueued, from, to, goal_id, json!({ "event_id": event_id, "event_kind": kind }));
        }
        Note::EventDropped {
            event_ids,
            reason,
            target: None,
        } => {
            let from = origin(tx, &entry.actor)?;
            for event_id in event_ids {
                let goal_id: Option<String> =
                    tx.query_row("SELECT goal_id FROM events WHERE id = ?1", params![event_id], |row| row.get(0))?;
                out.signal(
                    Kind::EventDropped,
                    from.clone(),
                    router(tx)?,
                    goal_id,
                    json!({ "event_id": event_id, "reason": reason }),
                );
            }
        }
        Note::EventBatch {
            target: None,
            session_id,
            turn_id,
            event_ids,
            ..
        } => out.signal(
            Kind::EventDelivered,
            Entity::Desk,
            Entity::Router {
                session_id: Some(session_id.clone()),
            },
            None,
            json!({ "count": event_ids.len(), "turn_id": turn_id }),
        ),
        Note::WorkflowCreated {
            workflow_id,
            graph,
            parent_workflow_id,
            ..
        } => match entry.act {
            Act::Dispatch => {
                let (goal_id, template): (String, String) = tx.query_row(
                    "SELECT goal_id, template FROM workflows WHERE id = ?1",
                    params![workflow_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                out.signal(
                    Kind::WorkflowDispatched,
                    origin(tx, &entry.actor)?,
                    Entity::Workflow { id: workflow_id.clone() },
                    Some(goal_id),
                    json!({ "graph": graph, "template": template, "parent_workflow_id": parent_workflow_id }),
                );
            }
            Act::Replace => replaced(tx, entry, workflow_id, out)?,
            _ => {}
        },
        Note::SendResolved { workflow_id, .. } => {
            if let Act::Send { interrupt } = entry.act {
                out.signal(
                    Kind::WorkflowSent,
                    origin(tx, &entry.actor)?,
                    Entity::Workflow { id: workflow_id.clone() },
                    Some(goal_of(tx, workflow_id)?),
                    json!({ "interrupt": interrupt }),
                );
            }
        }
        Note::WorkflowTransition {
            workflow_id, trigger, ..
        } if trigger == DEPENDENCIES_DONE => {
            let mut statement =
                tx.prepare("SELECT from_id FROM workflow_edges WHERE to_id = ?1 AND kind = 'depends_on' ORDER BY from_id")?;
            let predecessors = statement
                .query_map(params![workflow_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let goal_id = goal_of(tx, workflow_id)?;
            for predecessor in predecessors.into_iter().filter(|p| done.contains(p.as_str())) {
                out.signal(
                    Kind::WorkflowUnlocked,
                    Entity::Workflow { id: predecessor },
                    Entity::Workflow { id: workflow_id.clone() },
                    Some(goal_id.clone()),
                    json!({}),
                );
            }
        }
        Note::ChainMoved {
            workflow_id,
            from_node,
            to_node,
            rounds,
            ..
        } => {
            let session: Option<String> = tx
                .query_row(
                    "SELECT id FROM sessions WHERE workflow_id = ?1 AND node_id = ?2 AND owner = 'workflow'",
                    params![workflow_id, from_node],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(session) = session else {
                return Err(EngineError::new(
                    "IO",
                    format!("workflow {workflow_id} moved from node {from_node}, which has no session"),
                ));
            };
            let (goal_id, template): (String, String) = tx.query_row(
                "SELECT goal_id, template FROM workflows WHERE id = ?1",
                params![workflow_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let back = *rounds > 0 && earlier(catalog, &template, from_node, to_node)?;
            out.signal(
                Kind::ChainMoved,
                Entity::Session { id: session },
                Entity::Workflow { id: workflow_id.clone() },
                Some(goal_id),
                json!({ "from_node": from_node, "to_node": to_node, "move": if back { "rollback" } else { "next" } }),
            );
        }
        Note::WorkflowClosing {
            workflow_id,
            closing_state,
        } => {
            let phase = match closing_state.as_str() {
                "running" => "started",
                "done" => "landed",
                _ => return Ok(()),
            };
            closing(tx, out, workflow_id, phase)?;
        }
        Note::WorkflowFault {
            workflow_id, kind, action, ..
        } if kind == CLOSING_FAILED && action == "set" => closing(tx, out, workflow_id, "failed")?,
        Note::Report(note) => reported(tx, note, out)?,
        Note::SubCall {
            call_id,
            parent_session_id,
            to,
            ..
        } if matches!(to.as_str(), "returned" | "failed" | "cancelled") => {
            let child: String = tx.query_row(
                "SELECT child_session_id FROM sub_session_calls WHERE id = ?1",
                params![call_id],
                |row| row.get(0),
            )?;
            let goal_id = session_goal(tx, parent_session_id)?;
            out.signal(
                Kind::SubcallEnded,
                Entity::Session { id: child },
                Entity::Session {
                    id: parent_session_id.clone(),
                },
                goal_id,
                json!({ "call_id": call_id, "outcome": to }),
            );
        }
        Note::Seat(note) => seated(tx, note, out)?,
        Note::TurnEnded { turn_id, .. } => {
            let mut statement = tx.prepare(
                "SELECT DISTINCT goal_id FROM events WHERE consumed_turn_id = ?1 AND kind = 'handoff' AND goal_id IS NOT NULL",
            )?;
            let goals = statement
                .query_map(params![turn_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if !goals.is_empty() {
                out.change(ChangeKind::Goals, None);
            }
            for goal in goals {
                out.change(ChangeKind::Goal, Some(goal));
            }
        }
        _ => {}
    }
    Ok(())
}

fn replaced(tx: &Transaction<'_>, entry: &Entry, workflow_id: &str, out: &mut Projected) -> Result<(), EngineError> {
    let (goal_id, old): (String, Option<String>) = tx.query_row(
        "SELECT goal_id, replaces_workflow_id FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut statement = tx.prepare(
        "SELECT id FROM workflows WHERE parent_workflow_id = ?1 \
         UNION SELECT to_id FROM workflow_edges WHERE from_id = ?1 AND kind = 'depends_on' ORDER BY 1",
    )?;
    let related = statement
        .query_map(params![workflow_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in old.iter().cloned().chain(related) {
        out.change(ChangeKind::Workflow, Some(id));
    }
    out.change(ChangeKind::Workflow, Some(workflow_id.to_string()));
    out.signal(
        Kind::WorkflowReplaced,
        origin(tx, &entry.actor)?,
        Entity::Workflow {
            id: workflow_id.to_string(),
        },
        Some(goal_id),
        json!({ "replaced": old }),
    );
    Ok(())
}

fn closing(tx: &Transaction<'_>, out: &mut Projected, workflow_id: &str, phase: &str) -> Result<(), EngineError> {
    let (goal_id, project): (String, String) = tx.query_row(
        "SELECT goal_id, project FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    out.signal(
        Kind::WorkflowClosing,
        Entity::Workflow {
            id: workflow_id.to_string(),
        },
        Entity::Project { name: project },
        Some(goal_id),
        json!({ "phase": phase }),
    );
    Ok(())
}

fn reported(tx: &Transaction<'_>, note: &ReportNote, out: &mut Projected) -> Result<(), EngineError> {
    let (kind, report_id, detail) = match note {
        ReportNote::Pushed {
            report_id,
            kind,
            version,
            dedup_hit: false,
            ..
        } => (
            Kind::ReportPushed,
            report_id,
            json!({ "report_id": report_id, "report_kind": report_kind(kind), "version": version }),
        ),
        ReportNote::Withdrawn { report_id, version, .. } => (
            Kind::ReportWithdrawn,
            report_id,
            json!({ "report_id": report_id, "version": version }),
        ),
        ReportNote::Answered {
            report_id,
            version,
            action,
            ..
        } => (
            Kind::ReportReplied,
            report_id,
            json!({ "report_id": report_id, "version": version, "action": action }),
        ),
        _ => return Ok(()),
    };
    let (workflow_id, session_id): (Option<String>, Option<String>) = tx.query_row(
        "SELECT workflow_id, session_id FROM reports WHERE id = ?1",
        params![report_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (owner, goal_id) = match (workflow_id, session_id) {
        (Some(workflow_id), _) => {
            let goal_id = goal_of(tx, &workflow_id)?;
            (Entity::Workflow { id: workflow_id }, Some(goal_id))
        }
        (None, Some(session_id)) => {
            let goal_id = session_goal(tx, &session_id)?;
            (Entity::Session { id: session_id }, goal_id)
        }
        (None, None) => {
            return Err(EngineError::new("IO", format!("report {report_id} belongs to no workflow or session")));
        }
    };
    let (from, to) = match kind {
        Kind::ReportReplied => (Entity::Human, owner),
        _ => (owner, Entity::Human),
    };
    out.signal(kind, from, to, goal_id, detail);
    Ok(())
}

fn report_kind(kind: &str) -> &str {
    match kind {
        "R" => "review",
        "P" => "presentation",
        other => other,
    }
}

fn seated(tx: &Transaction<'_>, note: &SeatNote, out: &mut Projected) -> Result<(), EngineError> {
    let (kind, key, client, session_id) = match note {
        SeatNote::Queued {
            key, client, session_id, ..
        } => (Kind::ResourceQueued, key, client, session_id),
        SeatNote::Granted { key, client, session_id } => (Kind::ResourceGranted, key, client, session_id),
        SeatNote::Released {
            key, client, session_id, ..
        } => (Kind::ResourceReleased, key, client, session_id),
        SeatNote::Cancelled {
            key, client, session_id, ..
        } => (Kind::ResourceCancelled, key, client, session_id),
        SeatNote::Hit { .. } => return Ok(()),
    };
    if session_id.is_empty() {
        return Ok(());
    }
    let resource = Entity::Resource {
        key: key.clone(),
        client: client.clone(),
    };
    let session = Entity::Session { id: session_id.clone() };
    let (from, to) = match kind {
        Kind::ResourceGranted => (resource, session),
        _ => (session, resource),
    };
    let goal_id = session_goal(tx, session_id)?;
    out.signal(kind, from, to, goal_id, json!({}));
    Ok(())
}

fn earlier(catalog: Option<&Catalog>, template: &str, from_node: &str, to_node: &str) -> Result<bool, EngineError> {
    let chain = TemplateRef::parse(template)
        .and_then(|reference| catalog?.workflow(&reference))
        .map(|template| &template.chain)
        .ok_or_else(|| EngineError::new("IO", format!("the catalog has no workflow template {template}")))?;
    let at = |node: &str| chain.iter().position(|step| step.node == node);
    match (at(from_node), at(to_node)) {
        (Some(from), Some(to)) => Ok(to < from),
        _ => Err(EngineError::new(
            "IO",
            format!("workflow template {template} has no chain node {from_node} or {to_node}"),
        )),
    }
}

fn origin(tx: &Transaction<'_>, actor: &Actor) -> Result<Entity, EngineError> {
    Ok(match actor {
        Actor::Human => Entity::Human,
        Actor::Engine => Entity::Desk,
        Actor::Plugin(id) => Entity::Plugin { id: id.clone() },
        Actor::Client(name) => Entity::Client { name: name.clone() },
        Actor::Session(id) => party(tx, id)?,
    })
}

fn party(tx: &Transaction<'_>, session_id: &str) -> Result<Entity, EngineError> {
    let (owner, workflow_id): (String, Option<String>) = tx.query_row(
        "SELECT owner, workflow_id FROM sessions WHERE id = ?1",
        params![session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(match (owner.as_str(), workflow_id) {
        ("server", _) => Entity::Router {
            session_id: Some(session_id.to_string()),
        },
        (_, Some(id)) => Entity::Workflow { id },
        (_, None) => Entity::Session {
            id: session_id.to_string(),
        },
    })
}

fn router(tx: &Transaction<'_>) -> Result<Entity, EngineError> {
    let session_id: Option<String> = tx
        .query_row("SELECT id FROM sessions WHERE owner = 'server'", [], |row| row.get(0))
        .optional()?;
    Ok(Entity::Router { session_id })
}

fn goal_of(tx: &Transaction<'_>, workflow_id: &str) -> Result<String, EngineError> {
    Ok(tx.query_row("SELECT goal_id FROM workflows WHERE id = ?1", params![workflow_id], |row| row.get(0))?)
}

fn session_goal(tx: &Transaction<'_>, session_id: &str) -> Result<Option<String>, EngineError> {
    Ok(tx.query_row("SELECT goal_id FROM sessions WHERE id = ?1", params![session_id], |row| row.get(0))?)
}
