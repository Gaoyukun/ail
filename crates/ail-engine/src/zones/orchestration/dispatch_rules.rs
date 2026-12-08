use std::collections::BTreeSet;

use ail_config::{Graph, valid_name};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::dispatch::{Caller, ScopeBudget, graph_name, scope_budget};
use super::{OrchestrationReply, PLAYBOOK, STORY, TERMINAL};
use crate::command::{Actor, Outcome, Reply};
use crate::engine::{Ctx, require};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{Note, PLAYBOOK_TOPOLOGY_FROZEN, Refs, record};

pub const GOAL_TERMINATED: &str = "GOAL_TERMINATED";
pub const EXPLORATION_NOT_CLEARED: &str = "EXPLORATION_NOT_CLEARED";
pub const INVALID_EXPLORE_BASIS: &str = "INVALID_EXPLORE_BASIS";
pub const SCOPE_WORKFLOW_BUDGET_EXCEEDED: &str = "SCOPE_WORKFLOW_BUDGET_EXCEEDED";
pub const IDEMPOTENCY_CONFLICT: &str = "IDEMPOTENCY_CONFLICT";
const IDEMPOTENCY_TTL_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Workflow,
    Module,
}

pub(super) struct NewNode<'a> {
    pub(super) project: &'a str,
    pub(super) graph: Graph,
    pub(super) budget_exempt: bool,
    pub(super) scope_module: Option<&'a str>,
    pub(super) module_name: Option<&'a str>,
    pub(super) task_id: Option<&'a str>,
    pub(super) depends_on: &'a [String],
    pub(super) basis: &'a [String],
}

pub(super) struct Raise {
    pub(super) goal_id: String,
    pub(super) module_name: Option<String>,
    pub(super) explore_limit: Option<i64>,
    pub(super) execute_limit: Option<i64>,
}

struct Peer {
    goal_id: String,
    parent: Option<String>,
    graph: String,
    state: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
enum Receipt {
    GoalCreated {
        goal_id: String,
        workflow_ids: Vec<String>,
        session_ids: Vec<String>,
    },
    Dispatched {
        workflow_id: String,
        state: String,
        session_id: Option<String>,
        budget_exempt: bool,
        scope_budget: Option<ScopeBudget>,
    },
    Sent {
        workflow_id: String,
        target_node_id: String,
        target_session_id: String,
    },
}

pub(super) fn scope_name(goal_id: &str, parent: Option<&str>) -> String {
    match parent {
        Some(parent) => format!("the children of workflow {parent} in goal {goal_id}"),
        None => format!("the top of goal {goal_id}"),
    }
}

pub(super) fn goal_manager(ctx: &Ctx<'_>, actor: &Actor, what: &str) -> Result<(), EngineError> {
    let Actor::Session(session_id) = actor else {
        return require(actor, &Actor::Human, what);
    };
    let owner: Option<String> = ctx
        .tx
        .query_row("SELECT owner FROM sessions WHERE id = ?1", params![session_id], |row| row.get(0))
        .optional()?;
    match owner.as_deref() {
        Some("server") => Ok(()),
        Some(owner) => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {session_id} is owned by {owner}; only the Router or a human can {what}"),
        )),
        None => Err(EngineError::new(NOT_FOUND, format!("no session {session_id}"))),
    }
}

pub(super) fn admit(caller: &Caller, tool: Tool) -> Result<(), EngineError> {
    if caller.terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {} was terminated and takes no more workflows", caller.goal_id),
        ));
    }
    if caller.kind == PLAYBOOK {
        return Err(EngineError::new(
            PLAYBOOK_TOPOLOGY_FROZEN,
            format!(
                "goal {} is a Playbook; its workflows were laid out when it was created and no node is added later",
                caller.goal_id
            ),
        ));
    }
    let denied = |message: String| Err(EngineError::new(AUTHZ_DENIED, message));
    let Some(parent) = &caller.parent else {
        return match tool {
            Tool::Module => denied("the Router does not dispatch module owners; an Epic's architect does".to_string()),
            Tool::Workflow if caller.kind != STORY => denied(format!(
                "the Router dispatches inside Story goals only; goal {} is an {}, and its architect dispatches inside it",
                caller.goal_id, caller.kind
            )),
            Tool::Workflow => Ok(()),
        };
    };
    let id = &parent.id;
    match (parent.class.as_str(), tool) {
        ("architect", _) | ("module_owner", Tool::Workflow) if TERMINAL.contains(&parent.state.as_str()) => denied(
            format!("workflow {id} is {}; only an active orchestrator dispatches", parent.state),
        ),
        ("architect", _) | ("module_owner", Tool::Workflow) => Ok(()),
        ("module_owner", Tool::Module) => denied(format!(
            "workflow {id} is a module owner; module owners dispatch workers only, so an Epic nests two levels at most"
        )),
        (class, _) => denied(format!("workflow {id} is a {class}; a {class} does not dispatch workflows")),
    }
}

pub(super) fn check(ctx: &Ctx<'_>, caller: &Caller, node: &NewNode<'_>) -> Result<(), EngineError> {
    if let Some(task_id) = node.task_id {
        task_free(ctx, node.project, task_id)?;
    }
    if let Some(module) = node.module_name {
        single_module_owner(ctx, caller, module)?;
    }
    depends_on(ctx, caller, node)?;
    basis(ctx, caller, node)?;
    if node.graph == Graph::Execute {
        explored(ctx, caller)?;
    }
    if !node.budget_exempt {
        within_budget(ctx, caller, node)?;
    }
    Ok(())
}

pub(super) fn in_goal(mut err: EngineError, goal_id: &str) -> EngineError {
    let mut details = match err.details.take() {
        Some(Value::Object(details)) => details,
        Some(other) => Map::from_iter([("details".to_string(), other)]),
        None => Map::new(),
    };
    details.entry("goal_id").or_insert_with(|| json!(goal_id));
    err.details = Some(Value::Object(details));
    err
}

fn task_free(ctx: &Ctx<'_>, project: &str, task_id: &str) -> Result<(), EngineError> {
    if task_id.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "task_id is blank"));
    }
    let bound: Option<(String, String)> = ctx
        .tx
        .query_row(
            "SELECT id, state FROM workflows WHERE project = ?1 AND task_id = ?2 AND state NOT IN ('done', 'terminated')",
            params![project, task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match bound {
        None => Ok(()),
        Some((holder, state)) => Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "task {task_id} of project {project} is bound to workflow {holder}, which is {state}; \
                 a task binds to one live workflow, so wait until {holder} is done or terminated"
            ),
        )
        .with_details(json!({ "task_id": task_id, "project": project, "bound_workflow_id": holder, "bound_state": state }))),
    }
}

fn single_module_owner(ctx: &Ctx<'_>, caller: &Caller, module: &str) -> Result<(), EngineError> {
    let active: Option<(String, String)> = ctx
        .tx
        .query_row(
            "SELECT id, state FROM workflows WHERE goal_id = ?1 AND role_class = 'module_owner' AND module_name = ?2 \
             AND state NOT IN ('done', 'terminated')",
            params![caller.goal_id, module],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match active {
        None => Ok(()),
        Some((owner, state)) => Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "module {module} of goal {} already has the active module owner {owner} ({state}); \
                 a module has one active owner, so replace it instead of adding another",
                caller.goal_id
            ),
        )
        .with_details(json!({ "module_name": module, "active_workflow_id": owner }))),
    }
}

fn peer(ctx: &Ctx<'_>, id: &str) -> Result<Option<Peer>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT goal_id, parent_workflow_id, graph, state FROM workflows WHERE id = ?1",
            params![id],
            |row| {
                Ok(Peer {
                    goal_id: row.get(0)?,
                    parent: row.get(1)?,
                    graph: row.get(2)?,
                    state: row.get(3)?,
                })
            },
        )
        .optional()?)
}

fn outside(caller: &Caller, id: &str, peer: &Peer) -> Option<String> {
    if caller.scope() == Some(id) {
        return Some(format!("it is the orchestrator of {}, not a sibling in it", scope_name(&caller.goal_id, Some(id))));
    }
    (peer.goal_id != caller.goal_id || peer.parent.as_deref() != caller.scope()).then(|| {
        format!(
            "it belongs to {}, and this dispatch adds to {}",
            scope_name(&peer.goal_id, peer.parent.as_deref()),
            scope_name(&caller.goal_id, caller.scope())
        )
    })
}

fn depends_on(ctx: &Ctx<'_>, caller: &Caller, node: &NewNode<'_>) -> Result<(), EngineError> {
    let graph = graph_name(node.graph);
    let mut seen = BTreeSet::new();
    for id in node.depends_on {
        let refused = |why: String| {
            EngineError::new(INVALID_ARGUMENT, format!("depends_on {id}: {why}")).with_details(json!({ "depends_on": id }))
        };
        if !seen.insert(id.as_str()) {
            return Err(refused("it is listed twice".to_string()));
        }
        let Some(peer) = peer(ctx, id)? else {
            return Err(EngineError::new(NOT_FOUND, format!("depends_on {id}: no such workflow")).with_details(json!({ "depends_on": id })));
        };
        if let Some(why) = outside(caller, id, &peer) {
            return Err(refused(format!("{why}; depends_on links siblings of one scope")));
        }
        if peer.graph != graph {
            return Err(refused(format!(
                "it is on the {} graph and the new workflow is on the {graph} graph; depends_on stays within one graph",
                peer.graph
            )));
        }
        if peer.state == "terminated" {
            return Err(refused("it is terminated and will never finish".to_string()));
        }
    }
    Ok(())
}

fn basis(ctx: &Ctx<'_>, caller: &Caller, node: &NewNode<'_>) -> Result<(), EngineError> {
    let refused = |id: &str, why: String| {
        EngineError::new(INVALID_EXPLORE_BASIS, format!("basis {id}: {why}")).with_details(json!({ "basis": id }))
    };
    if node.graph == Graph::Explore
        && let Some(id) = node.basis.first()
    {
        return Err(refused(
            id,
            "the new workflow is on the explore graph; basis names the explore evidence of execute workflows".to_string(),
        ));
    }
    let mut seen = BTreeSet::new();
    for id in node.basis {
        if !seen.insert(id.as_str()) {
            return Err(refused(id, "it is listed twice".to_string()));
        }
        let Some(peer) = peer(ctx, id)? else {
            return Err(refused(id, "no such workflow".to_string()));
        };
        if let Some(why) = outside(caller, id, &peer) {
            return Err(refused(id, format!("{why}; basis names explore workflows of the same scope")));
        }
        if peer.graph != "explore" {
            return Err(refused(id, "it is on the execute graph; basis names done explore workflows".to_string()));
        }
        if peer.state != "done" {
            return Err(refused(id, format!("it is {}; basis names done explore workflows", peer.state)));
        }
    }
    Ok(())
}

fn explored(ctx: &Ctx<'_>, caller: &Caller) -> Result<(), EngineError> {
    let mut statement = ctx.tx.prepare(
        "SELECT id, state FROM workflows WHERE goal_id = ?1 AND parent_workflow_id IS ?2 AND graph = 'explore' \
         AND state NOT IN ('done', 'terminated') ORDER BY created_at, id",
    )?;
    let open = statement
        .query_map(params![caller.goal_id, caller.scope()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if open.is_empty() {
        return Ok(());
    }
    let listed: Vec<String> = open.iter().map(|(id, state)| format!("{id} ({state})")).collect();
    Err(EngineError::new(
        EXPLORATION_NOT_CLEARED,
        format!(
            "{} still has unfinished explore workflows: {}; execute work is dispatched once they are done or terminated",
            scope_name(&caller.goal_id, caller.scope()),
            listed.join(", ")
        ),
    )
    .with_details(json!({
        "unfinished": open
            .iter()
            .map(|(id, state)| json!({ "workflow_id": id, "state": state }))
            .collect::<Vec<_>>(),
    })))
}

fn within_budget(ctx: &Ctx<'_>, caller: &Caller, node: &NewNode<'_>) -> Result<(), EngineError> {
    let budget = scope_budget(ctx.tx, &caller.goal_id, node.scope_module)?;
    let graph = graph_name(node.graph);
    let spent = match node.graph {
        Graph::Explore => &budget.explore,
        Graph::Execute => &budget.execute,
    };
    if spent.used < spent.limit {
        return Ok(());
    }
    Err(EngineError::new(
        SCOPE_WORKFLOW_BUDGET_EXCEEDED,
        format!(
            "the {graph} graph of scope {} has used {} of its {} workflows; fold the work into fewer workflows, \
             rework a done workflow with workflow_send, or ask a human (-R) to raise the budget on the control plane",
            budget.scope_id, spent.used, spent.limit
        ),
    )
    .with_details(json!({
        "scope_id": budget.scope_id,
        "module_name": budget.module_name,
        "graph": graph,
        "used": spent.used,
        "limit": spent.limit,
    })))
}

pub(super) fn raise_budget(ctx: &Ctx<'_>, actor: &Actor, raise: Raise) -> Result<Outcome, EngineError> {
    require(actor, &Actor::Human, "raise a goal budget")?;
    if raise.explore_limit.is_none() && raise.execute_limit.is_none() {
        return Err(EngineError::new(INVALID_ARGUMENT, "a budget raise names explore_limit, execute_limit or both"));
    }
    if let Some(module) = raise.module_name.as_deref().filter(|module| !valid_name(module)) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("module name {module:?} must be 1-64 letters, digits, '.', '_' or '-'"),
        ));
    }
    let goal_id = raise.goal_id.as_str();
    let terminated: bool = ctx
        .tx
        .query_row("SELECT explicitly_terminated FROM goals WHERE id = ?1", params![goal_id], |row| row.get(0))
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no goal {goal_id}")))?;
    if terminated {
        return Err(EngineError::new(GOAL_TERMINATED, format!("goal {goal_id} was terminated; its budget is closed")));
    }
    let module = raise.module_name.as_deref();
    let before = scope_budget(ctx.tx, goal_id, module)?;
    let wanted = [
        ("explore", "explore_limit", raise.explore_limit, before.explore.limit),
        ("execute", "execute_limit", raise.execute_limit, before.execute.limit),
    ];
    for (graph, _, to, from) in wanted {
        if let Some(to) = to.filter(|to| *to <= from) {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "the {graph} limit of scope {} is {from}; a raise goes above it, and {to} does not",
                    before.scope_id
                ),
            ));
        }
    }
    let mut notes = Vec::new();
    for (graph, column, to, from) in wanted {
        let Some(to) = to else { continue };
        ctx.tx.execute(
            &format!("UPDATE budget_scopes SET {column} = ?2 WHERE id = ?1"),
            params![before.scope_id, to],
        )?;
        record(
            ctx,
            "goal.budget_raised",
            Refs {
                goal: Some(goal_id),
                ..Refs::default()
            },
            &format!("{graph} budget of scope {} raised from {from} to {to}", before.scope_id),
            json!({ "module_name": module, "graph": graph, "from": from, "to": to }),
        )?;
        notes.push(Note::BudgetRaised {
            goal_id: goal_id.to_string(),
            module_name: module.map(str::to_string),
            graph: graph.to_string(),
            from,
            to,
        });
    }
    let budget = scope_budget(ctx.tx, goal_id, module)?;
    Ok(Outcome::reply(Reply::Orchestration(OrchestrationReply::BudgetRaised { budget, notes })))
}

fn actor_scope(actor: &Actor) -> String {
    match actor {
        Actor::Human => "human".to_string(),
        Actor::Session(id) => format!("session:{id}"),
        Actor::Client(name) => format!("client:{name}"),
        Actor::Plugin(name) => format!("plugin:{name}"),
        Actor::Engine => "engine".to_string(),
    }
}

fn digest(value: &Value) -> String {
    Sha256::digest(value.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn receipt(reply: &Reply) -> Result<String, EngineError> {
    let receipt = match reply {
        Reply::Orchestration(OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
            ..
        }) => Receipt::GoalCreated {
            goal_id: goal_id.clone(),
            workflow_ids: workflow_ids.clone(),
            session_ids: session_ids.clone(),
        },
        Reply::Orchestration(OrchestrationReply::Dispatched {
            workflow_id,
            state,
            session_id,
            budget_exempt,
            scope_budget,
            ..
        }) => Receipt::Dispatched {
            workflow_id: workflow_id.clone(),
            state: state.clone(),
            session_id: session_id.clone(),
            budget_exempt: *budget_exempt,
            scope_budget: scope_budget.clone(),
        },
        Reply::Orchestration(OrchestrationReply::Sent {
            workflow_id,
            target_node_id,
            target_session_id,
            ..
        }) => Receipt::Sent {
            workflow_id: workflow_id.clone(),
            target_node_id: target_node_id.clone(),
            target_session_id: target_session_id.clone(),
        },
        other => {
            return Err(EngineError::new(
                "IO",
                format!("an idempotent command answered {other:?}, which has no receipt"),
            ));
        }
    };
    Ok(json!(receipt).to_string())
}

fn replay(scope: &str, key: &str, response: &str) -> Result<Outcome, EngineError> {
    let receipt: Receipt = serde_json::from_str(response).map_err(|e| {
        EngineError::new(
            "IO",
            format!("idempotency_keys ({scope}, {key}) keeps a response that is not a receipt ({e}): {response}"),
        )
    })?;
    let reply = match receipt {
        Receipt::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
        } => OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
            notes: Vec::new(),
        },
        Receipt::Dispatched {
            workflow_id,
            state,
            session_id,
            budget_exempt,
            scope_budget,
        } => OrchestrationReply::Dispatched {
            workflow_id,
            state,
            session_id,
            budget_exempt,
            scope_budget,
            notes: Vec::new(),
        },
        Receipt::Sent {
            workflow_id,
            target_node_id,
            target_session_id,
        } => OrchestrationReply::Sent {
            workflow_id,
            target_node_id,
            target_session_id,
            notes: Vec::new(),
        },
    };
    Ok(Outcome::reply(Reply::Orchestration(reply)))
}

pub(super) fn idempotent(
    ctx: &Ctx<'_>,
    actor: &Actor,
    op: &str,
    key: Option<&str>,
    request: Value,
    run: impl FnOnce() -> Result<Outcome, EngineError>,
) -> Result<Outcome, EngineError> {
    let Some(key) = key else {
        return run();
    };
    if key.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "idempotency_key is blank"));
    }
    let scope = actor_scope(actor);
    let hash = digest(&json!({ "op": op, "request": request }));
    let now = ctx.clock.now_ms();
    let kept: Option<(String, String, String, i64)> = ctx
        .tx
        .query_row(
            "SELECT op, request_hash, response, expires_at FROM idempotency_keys WHERE scope = ?1 AND key = ?2",
            params![scope, key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    match kept {
        Some((kept_op, kept_hash, response, expires_at)) if expires_at > now => {
            if kept_op == op && kept_hash == hash {
                return replay(&scope, key, &response);
            }
            return Err(EngineError::new(
                IDEMPOTENCY_CONFLICT,
                format!("idempotency_key {key:?} was already used for a different {kept_op} request; a new request takes a new key"),
            )
            .with_details(json!({ "idempotency_key": key, "op": kept_op })));
        }
        Some(_) => {
            ctx.tx.execute(
                "DELETE FROM idempotency_keys WHERE scope = ?1 AND key = ?2",
                params![scope, key],
            )?;
        }
        None => {}
    }
    let outcome = run()?;
    ctx.tx.execute(
        "INSERT INTO idempotency_keys (scope, key, op, request_hash, response, created_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![scope, key, op, hash, receipt(&outcome.reply)?, now, now + IDEMPOTENCY_TTL_MS],
    )?;
    Ok(outcome)
}
