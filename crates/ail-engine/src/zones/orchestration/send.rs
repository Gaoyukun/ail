use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::chain::took_token;
use super::dispatch_rules::{GOAL_TERMINATED, idempotent};
use super::materialize::{LIVE, fault_noted, settle};
use super::{OrchestrationReply, TERMINAL, dispatch};
use crate::command::{Actor, Outcome, Reply};
use crate::engine::{Ctx, require};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{Note, Refs, TASK_STATE_CONFLICT, record, retry_failed, send_instruction};

pub(super) struct Send {
    pub(super) workflow_id: String,
    pub(super) message: String,
    pub(super) node_id: Option<String>,
    pub(super) interrupt: bool,
    pub(super) images: Vec<String>,
    pub(super) idempotency_key: Option<String>,
}

pub(super) struct Workflow {
    pub(super) id: String,
    pub(super) goal_id: String,
    pub(super) project: String,
    pub(super) parent: Option<String>,
    role_class: String,
    module_name: Option<String>,
    template: String,
    task_id: Option<String>,
    pub(super) state: String,
    replaced: bool,
    pub(super) fault: Option<(String, String)>,
    created_at: i64,
    pub(super) goal_terminated: bool,
}

struct Node {
    session_id: String,
    node_id: String,
    task_state: Option<String>,
    status: String,
    permissions: String,
}

impl Node {
    fn live(&self) -> bool {
        self.task_state.as_deref().is_some_and(|state| LIVE.contains(&state))
    }

    fn writes(&self) -> Result<bool, EngineError> {
        let permissions: Vec<String> = serde_json::from_str(&self.permissions).map_err(|e| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("session {} keeps permissions that are not a JSON list ({e}): {}", self.session_id, self.permissions),
            )
        })?;
        Ok(permissions.iter().any(|permission| permission == "workspace_write"))
    }
}

fn conflict(message: String) -> EngineError {
    EngineError::new(TASK_STATE_CONFLICT, message)
}

fn denied(message: String) -> EngineError {
    EngineError::new(AUTHZ_DENIED, message)
}

pub(super) fn load(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Workflow, EngineError> {
    ctx.tx
        .query_row(
            "SELECT w.goal_id, w.project, w.parent_workflow_id, w.role_class, w.module_name, w.template, w.task_id, w.state, \
             w.replaced, w.fault_kind, w.fault_reason, w.created_at, g.explicitly_terminated \
             FROM workflows w JOIN goals g ON g.id = w.goal_id WHERE w.id = ?1",
            params![workflow_id],
            |row| {
                let kind: Option<String> = row.get(9)?;
                let reason: Option<String> = row.get(10)?;
                Ok(Workflow {
                    id: workflow_id.to_string(),
                    goal_id: row.get(0)?,
                    project: row.get(1)?,
                    parent: row.get(2)?,
                    role_class: row.get(3)?,
                    module_name: row.get(4)?,
                    template: row.get(5)?,
                    task_id: row.get(6)?,
                    state: row.get(7)?,
                    replaced: row.get(8)?,
                    fault: kind.zip(reason),
                    created_at: row.get(11)?,
                    goal_terminated: row.get(12)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))
}

fn nodes(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Vec<Node>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT id, node_id, task_state, status, permissions FROM sessions \
             WHERE workflow_id = ?1 AND owner = 'workflow' ORDER BY created_at, id",
        )?
        .query_map(params![workflow_id], |row| {
            Ok(Node {
                session_id: row.get(0)?,
                node_id: row.get(1)?,
                task_state: row.get(2)?,
                status: row.get(3)?,
                permissions: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?)
}

pub(super) fn origin(ctx: &Ctx<'_>, actor: &Actor, w: &Workflow, verb: &str) -> Result<&'static str, EngineError> {
    let session_id = match actor {
        Actor::Human => return Ok("engine"),
        Actor::Session(session_id) => session_id,
        other => return Err(denied(format!("{other:?} cannot {verb} workflows; people, the Router and orchestrators do"))),
    };
    let (owner, own): (String, Option<String>) = ctx
        .tx
        .query_row(
            "SELECT owner, workflow_id FROM sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no session {session_id}")))?;
    match (owner.as_str(), own) {
        ("server", _) => match &w.parent {
            None => Ok("router"),
            Some(parent) => Err(denied(format!(
                "session {session_id} is the Router; it can {verb} top-level workflows only, and workflow {} is a child of {parent}",
                w.id
            ))),
        },
        ("workflow", Some(own)) => {
            let class: String = ctx
                .tx
                .query_row("SELECT role_class FROM workflows WHERE id = ?1", params![own], |row| row.get(0))?;
            let origin = match class.as_str() {
                "architect" => "architect",
                "module_owner" => "module_owner",
                class => {
                    return Err(denied(format!(
                        "session {session_id} runs a {class} workflow; a {class} cannot {verb} workflows"
                    )));
                }
            };
            if w.parent.as_deref() != Some(own.as_str()) {
                return Err(denied(format!(
                    "workflow {} is not a child of workflow {own}; an orchestrator can {verb} its own children only",
                    w.id
                )));
            }
            Ok(origin)
        }
        (owner, _) => Err(denied(format!(
            "session {session_id} is owned by {owner}; people, the Router and orchestrators {verb} workflows"
        ))),
    }
}

fn admit(w: &Workflow, nodes: &[Node]) -> Result<(), EngineError> {
    if w.goal_terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {} was terminated; its workflows take no more messages", w.goal_id),
        ));
    }
    if nodes.is_empty() {
        return Err(conflict(format!(
            "workflow {} is {}; no node has a session yet, so there is nobody to send to",
            w.id, w.state
        )));
    }
    if w.state == "terminated" {
        let replaced = if w.replaced { " (it was replaced)" } else { "" };
        return Err(conflict(format!(
            "workflow {} is terminated{replaced}, which is final; replace it or dispatch a new workflow",
            w.id
        )));
    }
    Ok(())
}

fn rework_scope(ctx: &Ctx<'_>, w: &Workflow) -> Result<(), EngineError> {
    if !["done", "failed"].contains(&w.state.as_str()) {
        return Err(conflict(format!(
            "workflow {} is {} with no node holding the token; only a done or failed workflow is sent back to work",
            w.id, w.state
        )));
    }
    if w.role_class != "worker" {
        let rival: Option<(String, String)> = ctx
            .tx
            .query_row(
                "SELECT id, state FROM workflows WHERE goal_id = ?1 AND role_class = ?2 AND module_name IS ?3 AND id <> ?4 \
                 AND (state NOT IN ('done', 'terminated') OR created_at > ?5) ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![w.goal_id, w.role_class, w.module_name, w.id, w.created_at],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((rival, state)) = rival {
            return Err(conflict(format!(
                "workflow {rival} ({state}) is a newer or active {} of the same scope; only the latest {} of a scope is sent back to work",
                w.role_class, w.role_class
            )));
        }
    }
    if let Some(task_id) = &w.task_id {
        let holder: Option<String> = ctx
            .tx
            .query_row(
                "SELECT id FROM workflows WHERE project = ?1 AND task_id = ?2 AND id <> ?3 AND state NOT IN ('done', 'terminated')",
                params![w.project, task_id, w.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(holder) = holder {
            return Err(conflict(format!(
                "task {task_id} of project {} is now bound to workflow {holder}; workflow {} cannot take it back",
                w.project, w.id
            )));
        }
    }
    Ok(())
}

fn rework_node<'n>(ctx: &Ctx<'_>, w: &Workflow, nodes: &'n [Node], named: Option<&str>) -> Result<&'n Node, EngineError> {
    let catalog = dispatch::catalog(ctx)?;
    let template = dispatch::frozen(&catalog, &w.id, &w.template)?;
    let ran = |node: &str| nodes.iter().find(|n| n.node_id == node);
    if let Some(named) = named {
        if !template.chain.iter().any(|node| node.node == named) {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("workflow {} runs {}, which has no node {named:?}", w.id, template.reference()),
            ));
        }
        return ran(named).ok_or_else(|| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("node {named:?} of workflow {} never ran; only a node that ran is sent back to work", w.id),
            )
        });
    }
    let executed: Vec<&Node> = template.chain.iter().filter_map(|node| ran(node.node.as_str())).collect();
    for node in executed.iter().rev() {
        if node.writes()? {
            return Ok(*node);
        }
    }
    executed
        .last()
        .copied()
        .ok_or_else(|| conflict(format!("no node of workflow {} ran", w.id)))
}

fn target<'n>(ctx: &Ctx<'_>, w: &Workflow, nodes: &'n [Node], named: Option<&str>) -> Result<(&'n Node, bool), EngineError> {
    let live: Vec<&Node> = nodes.iter().filter(|node| node.live()).collect();
    match live.as_slice() {
        [] => {
            rework_scope(ctx, w)?;
            Ok((rework_node(ctx, w, nodes, named)?, true))
        }
        [node] => match named {
            Some(named) if named != node.node_id => Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "node {:?} of workflow {} holds the token; a message goes to it, not to node {named:?}",
                    node.node_id, w.id
                ),
            )),
            _ => Ok((*node, false)),
        },
        more => Err(conflict(format!(
            "workflow {} has {} live nodes; a workflow passes one token",
            w.id,
            more.len()
        ))),
    }
}

pub(super) fn clear(ctx: &Ctx<'_>, notes: &mut Vec<Note>, w: &Workflow) -> Result<(), EngineError> {
    let Some((kind, reason)) = &w.fault else {
        return Ok(());
    };
    ctx.tx.execute(
        "UPDATE workflows SET fault_kind = NULL, fault_reason = NULL, fault_at = NULL WHERE id = ?1",
        params![w.id],
    )?;
    fault_noted(ctx, notes, &w.id, kind, reason, "cleared")
}

fn deliver(ctx: &Ctx<'_>, actor: &Actor, send: &Send) -> Result<Outcome, EngineError> {
    let w = load(ctx, &send.workflow_id)?;
    let origin = origin(ctx, actor, &w, "send to")?;
    let nodes = nodes(ctx, &w.id)?;
    admit(&w, &nodes)?;
    let (target, rework) = target(ctx, &w, &nodes, send.node_id.as_deref())?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    clear(ctx, &mut notes, &w)?;
    if rework {
        ctx.tx.execute("UPDATE workflows SET verified_commit = NULL WHERE id = ?1", params![w.id])?;
        ctx.tx.execute("UPDATE sessions SET rounds = 0 WHERE workflow_id = ?1", params![w.id])?;
    }
    let mut body = json!({ "text": send.message });
    if !send.images.is_empty() {
        body["images"] = json!(send.images);
    }
    let interrupted = send_instruction(ctx, &mut notes, &mut effects, &target.session_id, origin, &body, send.interrupt)?;
    if rework {
        took_token(ctx, &w.id, &target.node_id, &target.session_id)?;
        ctx.tx.execute("UPDATE workflows SET closing_state = 'none' WHERE id = ?1", params![w.id])?;
    }
    notes.push(Note::SendResolved {
        workflow_id: w.id.clone(),
        target_node_id: target.node_id.clone(),
        target_session_id: target.session_id.clone(),
    });
    record(
        ctx,
        "workflow.send_resolved",
        Refs {
            goal: Some(&w.goal_id),
            project: Some(&w.project),
            workflow: Some(&w.id),
            session: Some(&target.session_id),
            ..Refs::default()
        },
        &format!("a message to workflow {} went to node {}", w.id, target.node_id),
        json!({
            "target_node_id": target.node_id,
            "target_session_id": target.session_id,
            "origin_kind": origin,
            "interrupt": send.interrupt,
            "interrupted": interrupted,
            "rework": rework,
        }),
    )?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Sent {
            workflow_id: w.id,
            target_node_id: target.node_id.clone(),
            target_session_id: target.session_id.clone(),
            notes,
        }),
        effects,
    ))
}

pub(super) fn workflow_send(ctx: &Ctx<'_>, actor: &Actor, send: Send) -> Result<Outcome, EngineError> {
    if send.message.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the message is empty"));
    }
    let request: Value = json!({
        "workflow_id": send.workflow_id,
        "message": send.message,
        "node_id": send.node_id,
        "interrupt": send.interrupt,
        "images": send.images,
    });
    idempotent(ctx, actor, "workflow_send", send.idempotency_key.as_deref(), request, || {
        deliver(ctx, actor, &send)
    })
}

pub(super) fn clear_fault(ctx: &Ctx<'_>, actor: &Actor, workflow_id: &str) -> Result<Outcome, EngineError> {
    require(actor, &Actor::Human, "clear a workflow fault")?;
    let w = load(ctx, workflow_id)?;
    if w.goal_terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {} was terminated; its workflows stay as they are", w.goal_id),
        ));
    }
    if TERMINAL.contains(&w.state.as_str()) {
        return Err(conflict(format!("workflow {} is {}; there is no fault to clear", w.id, w.state)));
    }
    let nodes = nodes(ctx, &w.id)?;
    let failed = nodes.iter().find(|node| node.live() && node.status == "failed");
    match (&w.fault, failed) {
        (Some((kind, _)), _) if kind == "closing_failed" => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "workflow {} failed its closing; retry the closing, or send it back to work with workflow_send",
                    w.id
                ),
            ));
        }
        (None, None) => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("workflow {} has no fault and no failed live node; there is nothing to clear", w.id),
            ));
        }
        _ => {}
    }
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    clear(ctx, &mut notes, &w)?;
    if let Some(node) = failed {
        retry_failed(ctx, &mut notes, &mut effects, &node.session_id)?;
    }
    settle(ctx, &mut notes, &mut effects, &w.id, "clear_fault", None)?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Settled { notes }),
        effects,
    ))
}
