use std::collections::{BTreeMap, BTreeSet};

use ail_config::{Graph, RoleClass};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use super::dispatch::{
    self, Caller, NewWorkflow, Parent, catalog, graph_name, insert_workflow, project_client, resolve,
    role_class_name, runnable,
};
use super::dispatch_rules::{GOAL_TERMINATED, goal_manager, idempotent, in_goal, scope_name};
use super::materialize::{LIVE, fault_noted, goal_noted, moved, noted};
use super::{Dispatch, EPIC, ModuleDispatch, OrchestrationReply, TERMINAL, closing, events, send};
use crate::command::{Actor, Effect, EffectAction, Outcome, Reply};
use crate::engine::{Ctx, require};
use crate::error::{EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::reports;
use crate::zones::sessions::{Note, Refs, record, terminate};
use crate::zones::tools::ToolsEffect;
use crate::zones::tools::jobs::JobsEffect;

pub const WORKFLOW_ALREADY_DONE: &str = "WORKFLOW_ALREADY_DONE";
const TERMINATE: &str = "workflow_terminate";
const REPLACED: &str = "replaced";
const CASCADE: &str = "cascade_terminated";

pub(super) struct Plan<'a> {
    pub(super) replaces: &'a str,
    pub(super) goal_id: &'a str,
    pub(super) scope: Option<&'a str>,
    pub(super) role_class: RoleClass,
    pub(super) module_name: Option<&'a str>,
    pub(super) graph: Graph,
    pub(super) project: &'a str,
    pub(super) task_id: Option<&'a str>,
    pub(super) depends_on: &'a [String],
    pub(super) adopt: bool,
}

pub(super) struct Swap {
    old: String,
    task_id: Option<String>,
    successors: Vec<String>,
    adopt: bool,
    cascaded: Vec<String>,
}

impl Swap {
    pub(super) fn task_id(&self) -> Option<&str> {
        self.task_id.as_deref()
    }
}

#[derive(Serialize)]
pub(super) struct ArchitectSwap {
    pub(super) goal_id: String,
    pub(super) request: String,
    pub(super) project: Option<String>,
    pub(super) template: Option<String>,
    pub(super) adopt_children: Option<bool>,
    pub(super) idempotency_key: Option<String>,
}

struct Old {
    id: String,
    goal_id: String,
    project: String,
    parent: Option<String>,
    role_class: String,
    module_name: Option<String>,
    graph: String,
    intent: String,
    task_id: Option<String>,
    title: String,
    request: String,
    closing_state: String,
    replaced: bool,
    worktree: Option<i64>,
}

fn old(ctx: &Ctx<'_>, workflow_id: &str) -> Result<Old, EngineError> {
    ctx.tx
        .query_row(
            "SELECT goal_id, project, parent_workflow_id, role_class, module_name, graph, intent, task_id, title, request, \
             closing_state, replaced, (SELECT MIN(t.id) FROM worktrees t WHERE t.workflow_id = w.id AND t.state = 'active') \
             FROM workflows w WHERE w.id = ?1",
            params![workflow_id],
            |row| {
                Ok(Old {
                    id: workflow_id.to_string(),
                    goal_id: row.get(0)?,
                    project: row.get(1)?,
                    parent: row.get(2)?,
                    role_class: row.get(3)?,
                    module_name: row.get(4)?,
                    graph: row.get(5)?,
                    intent: row.get(6)?,
                    task_id: row.get(7)?,
                    title: row.get(8)?,
                    request: row.get(9)?,
                    closing_state: row.get(10)?,
                    replaced: row.get(11)?,
                    worktree: row.get(12)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))
}

fn ids(ctx: &Ctx<'_>, sql: &str, id: &str) -> Result<Vec<String>, EngineError> {
    Ok(ctx
        .tx
        .prepare(sql)?
        .query_map(params![id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn already_done(workflow_id: &str) -> EngineError {
    EngineError::new(
        WORKFLOW_ALREADY_DONE,
        format!("workflow {workflow_id} is done; send it back to work with workflow_send instead"),
    )
    .with_details(json!({ "workflow_id": workflow_id }))
}

fn halt(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    workflow_id: &str,
    replaced: bool,
) -> Result<Option<String>, EngineError> {
    let (from, closing_state, kind, reason): (String, String, Option<String>, Option<String>) = ctx.tx.query_row(
        "SELECT state, closing_state, fault_kind, fault_reason FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    ctx.tx.execute(
        "UPDATE workflows SET state = 'terminated', replaced = MAX(replaced, ?2), finished_at = COALESCE(finished_at, ?3), \
         fault_kind = NULL, fault_reason = NULL, fault_at = NULL WHERE id = ?1",
        params![workflow_id, replaced, ctx.clock.now_ms()],
    )?;
    if let Some((kind, reason)) = kind.zip(reason) {
        fault_noted(ctx, notes, workflow_id, &kind, &reason, "cleared")?;
    }
    let live = ctx
        .tx
        .prepare(
            "SELECT id FROM sessions WHERE workflow_id = ?1 AND owner = 'workflow' AND task_state IN (?2, ?3, ?4) \
             ORDER BY created_at, id",
        )?
        .query_map(params![workflow_id, LIVE[0], LIVE[1], LIVE[2]], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for session_id in live {
        terminate(ctx, notes, effects, &session_id)?;
    }
    reports::workflow_ended(ctx, notes, workflow_id, "workflow_terminated")?;
    closing::halted(ctx, notes, effects, workflow_id, &closing_state, replaced)?;
    Ok((from != "terminated").then_some(from))
}

fn kill_jobs(ctx: &Ctx<'_>, effects: &mut Vec<Effect>, workflow_id: &str) -> Result<(), EngineError> {
    let jobs = ctx
        .tx
        .prepare(
            "SELECT j.id, j.session_id, j.client FROM background_jobs j JOIN sessions s ON s.id = j.session_id \
             WHERE s.workflow_id = ?1 AND j.state IN ('queued', 'running') ORDER BY j.created_at, j.id",
        )?
        .query_map(params![workflow_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (job_id, session_id, client) in jobs {
        effects.push(Effect {
            id: format!("fx_job_kill_{job_id}"),
            client,
            action: EffectAction::Tools(ToolsEffect::Jobs(JobsEffect::Kill { job_id, session_id })),
        });
    }
    Ok(())
}

fn cascade(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, root: &str) -> Result<Vec<String>, EngineError> {
    let mut ended = Vec::new();
    let children = ctx
        .tx
        .prepare("SELECT id, state FROM workflows WHERE parent_workflow_id = ?1 ORDER BY created_at, id")?
        .query_map(params![root], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (child, state) in children {
        ended.extend(cascade(ctx, notes, effects, &child)?);
        if TERMINAL.contains(&state.as_str()) {
            continue;
        }
        if let Some(from) = halt(ctx, notes, effects, &child, false)? {
            noted(ctx, notes, &child, &from, "terminated", CASCADE)?;
        }
        events::close_queue(ctx, notes, &child)?;
        ended.push(child);
    }
    Ok(ended)
}

fn closes_cycle(ctx: &Ctx<'_>, depends_on: &[String], successors: &[String]) -> Result<Option<String>, EngineError> {
    let mut seen = BTreeSet::new();
    let mut frontier = depends_on.to_vec();
    while let Some(id) = frontier.pop() {
        if successors.contains(&id) {
            return Ok(Some(id));
        }
        if seen.insert(id.clone()) {
            frontier.extend(ids(
                ctx,
                "SELECT from_id FROM workflow_edges WHERE to_id = ?1 AND kind = 'depends_on'",
                &id,
            )?);
        }
    }
    Ok(None)
}

pub(super) fn prepare(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    plan: &Plan<'_>,
) -> Result<Swap, EngineError> {
    let old = old(ctx, plan.replaces)?;
    let refused = |why: String| {
        EngineError::new(INVALID_ARGUMENT, format!("replaces {}: {why}", old.id)).with_details(json!({ "replaces": old.id }))
    };
    if old.goal_id != plan.goal_id || old.parent.as_deref() != plan.scope {
        return Err(refused(format!(
            "it belongs to {}, and the replacement goes to {}; a replacement stays in the scope it replaces",
            scope_name(&old.goal_id, old.parent.as_deref()),
            scope_name(plan.goal_id, plan.scope)
        )));
    }
    let role_class = role_class_name(plan.role_class);
    if old.role_class != role_class {
        return Err(refused(format!(
            "it is a {} and the replacement is a {role_class}; a replacement keeps the role_class",
            old.role_class
        )));
    }
    if old.module_name.as_deref() != plan.module_name {
        return Err(refused(format!(
            "it owns module {:?} and the replacement owns module {:?}; a module owner is replaced within its module",
            old.module_name, plan.module_name
        )));
    }
    let graph = graph_name(plan.graph);
    if old.graph != graph {
        return Err(refused(format!(
            "it is on the {} graph and the replacement is on the {graph} graph; a replacement keeps the graph",
            old.graph
        )));
    }
    let held = match (&old.task_id, old.worktree) {
        (Some(task_id), _) => Some(format!("task {task_id}")),
        (None, Some(worktree)) => Some(format!("worktree {worktree}")),
        (None, None) => None,
    };
    if let Some(held) = &held
        && old.project != plan.project
    {
        return Err(refused(format!(
            "it holds {held} in project {}, and the replacement is in project {}; the replacement takes over {held}, so it stays in project {}",
            old.project, plan.project, old.project
        )));
    }
    if let (Some(task_id), Some(asked)) = (&old.task_id, plan.task_id)
        && task_id != asked
    {
        return Err(refused(format!(
            "it holds task {task_id}, which passes to the replacement; the replacement cannot bind task {asked} instead"
        )));
    }
    if old.replaced {
        let by: Option<String> = ctx
            .tx
            .query_row(
                "SELECT id FROM workflows WHERE replaces_workflow_id = ?1",
                params![old.id],
                |row| row.get(0),
            )
            .optional()?;
        return Err(refused(format!(
            "it was already replaced by {}; a replaced workflow stays terminated, so replace the latest one",
            by.as_deref().unwrap_or("another workflow")
        )));
    }
    if old.closing_state == "done" {
        return Err(already_done(&old.id));
    }
    if plan.depends_on.contains(&old.id) {
        return Err(refused("the replacement cannot depend on the workflow it replaces".to_string()));
    }
    let successors = ids(
        ctx,
        "SELECT e.to_id FROM workflow_edges e JOIN workflows w ON w.id = e.to_id \
         WHERE e.from_id = ?1 AND e.kind = 'depends_on' AND w.state = 'pending' ORDER BY w.created_at, w.id",
        &old.id,
    )?;
    if let Some(waiting) = closes_cycle(ctx, plan.depends_on, &successors)? {
        return Err(refused(format!(
            "workflow {waiting} waits on it and the replacement would wait on {waiting} through depends_on; the rewired graph would have a cycle"
        )));
    }
    let adopt = plan.adopt && plan.role_class != RoleClass::Worker;
    if adopt {
        let mut unfinished = Vec::new();
        for id in plan.depends_on {
            let state: Option<String> = ctx
                .tx
                .query_row("SELECT state FROM workflows WHERE id = ?1", params![id], |row| row.get(0))
                .optional()?;
            if state.as_deref() != Some("done") {
                unfinished.push(id.as_str());
            }
        }
        if !unfinished.is_empty() {
            return Err(refused(format!(
                "the replacement would wait in pending on {} and leave the adopted children without an orchestrator; \
                 adopt_children needs a replacement that starts at once",
                unfinished.join(", ")
            )));
        }
    }
    kill_jobs(ctx, effects, &old.id)?;
    if let Some(from) = halt(ctx, notes, effects, &old.id, true)? {
        noted(ctx, notes, &old.id, &from, "terminated", REPLACED)?;
    }
    let mut cascaded = Vec::new();
    if plan.role_class != RoleClass::Worker && !adopt {
        cascaded = cascade(ctx, notes, effects, &old.id)?;
        events::close_queue(ctx, notes, &old.id)?;
    }
    Ok(Swap {
        old: old.id,
        task_id: old.task_id,
        successors,
        adopt,
        cascaded,
    })
}

pub(super) fn hand_over(ctx: &Ctx<'_>, notes: &mut Vec<Note>, swap: &Swap, workflow_id: &str) -> Result<(), EngineError> {
    for successor in &swap.successors {
        ctx.tx.execute(
            "UPDATE workflow_edges SET from_id = ?2 WHERE from_id = ?1 AND to_id = ?3 AND kind = 'depends_on'",
            params![swap.old, workflow_id, successor],
        )?;
    }
    let mut adopted = Vec::new();
    if swap.adopt {
        adopted = ids(
            ctx,
            "SELECT id FROM workflows WHERE parent_workflow_id = ?1 ORDER BY created_at, id",
            &swap.old,
        )?;
        ctx.tx.execute(
            "UPDATE workflows SET parent_workflow_id = ?2 WHERE parent_workflow_id = ?1",
            params![swap.old, workflow_id],
        )?;
        events::migrate_queue(ctx, notes, &swap.old, workflow_id)?;
    }
    let (goal_id, project, closing_mode): (String, String, String) = ctx.tx.query_row(
        "SELECT goal_id, project, closing_mode FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let worktree: Option<i64> = ctx
        .tx
        .query_row(
            "SELECT id FROM worktrees WHERE workflow_id = ?1 AND state = 'active'",
            params![swap.old],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(worktree) = worktree {
        if closing_mode != "git_archive" {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!(
                    "replaces {}: it holds worktree {worktree}, and replacement {workflow_id} closes by {closing_mode}; only a git_archive workflow takes the worktree over",
                    swap.old
                ),
            )
            .with_details(json!({ "replaces": swap.old })));
        }
        ctx.tx.execute(
            "UPDATE worktrees SET workflow_id = ?2 WHERE id = ?1",
            params![worktree, workflow_id],
        )?;
    }
    record(
        ctx,
        "workflow.replaced",
        Refs {
            goal: Some(&goal_id),
            project: Some(&project),
            workflow: Some(workflow_id),
            ..Refs::default()
        },
        &format!("workflow {workflow_id} replaces {}", swap.old),
        json!({
            "replaces": swap.old,
            "adopt_children": swap.adopt,
            "rewired": swap.successors,
            "adopted": adopted,
            "cascaded": swap.cascaded,
            "worktree_id": worktree,
        }),
    )
}

pub(super) fn architect_replace(ctx: &Ctx<'_>, actor: &Actor, swap: ArchitectSwap) -> Result<Outcome, EngineError> {
    goal_manager(ctx, actor, "replace an architect")?;
    let key = swap.idempotency_key.clone();
    idempotent(ctx, actor, "architect_replace", key.as_deref(), json!(swap), || {
        replace_architect(ctx, &swap, None)
    })
    .map_err(|err| in_goal(err, &swap.goal_id))
}

fn replace_architect(ctx: &Ctx<'_>, swap: &ArchitectSwap, named: Option<&str>) -> Result<Outcome, EngineError> {
    let goal_id = swap.goal_id.as_str();
    let (kind, terminated): (String, bool) = ctx
        .tx
        .query_row(
            "SELECT kind, explicitly_terminated FROM goals WHERE id = ?1",
            params![goal_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no goal {goal_id}")))?;
    if terminated {
        return Err(EngineError::new(
            GOAL_TERMINATED,
            format!("goal {goal_id} was terminated; its architect is not replaced"),
        ));
    }
    if kind != EPIC {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("goal {goal_id} is a {kind}; only an Epic goal has an architect to replace"),
        ));
    }
    let latest: String = ctx
        .tx
        .query_row(
            "SELECT id FROM workflows WHERE goal_id = ?1 AND role_class = 'architect' AND replaced = 0 \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![goal_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("goal {goal_id} has no architect to replace")))?;
    if let Some(named) = named.filter(|named| *named != latest) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("workflow {named} is not the latest architect of goal {goal_id}; {latest} is, and only it is replaced"),
        ));
    }
    let old = old(ctx, &latest)?;
    let project = swap.project.as_deref().unwrap_or(&old.project);
    let catalog = catalog(ctx)?;
    let intent = swap.template.as_deref().unwrap_or(&old.intent);
    let template = resolve(&catalog, project, intent)?;
    if template.role_class != RoleClass::Architect {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!(
                "architect_replace starts architect templates, and {} is {}",
                template.reference(),
                role_class_name(template.role_class)
            ),
        ));
    }
    runnable(ctx, &catalog, project, template)?;
    project_client(ctx, project)?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let handed = prepare(
        ctx,
        &mut notes,
        &mut effects,
        &Plan {
            replaces: &old.id,
            goal_id,
            scope: None,
            role_class: RoleClass::Architect,
            module_name: None,
            graph: template.graph,
            project,
            task_id: None,
            depends_on: &[],
            adopt: swap.adopt_children.unwrap_or(true),
        },
    )?;
    let workflow_id = insert_workflow(
        ctx,
        &mut notes,
        NewWorkflow {
            goal_id,
            project,
            parent: None,
            module_name: None,
            intent,
            template,
            scope: None,
            task_id: handed.task_id(),
            title: &old.title,
            request: &swap.request,
            depends_on: &[],
            basis: &[],
            target_paths: &[],
            replaces: Some(&old.id),
        },
    )?;
    hand_over(ctx, &mut notes, &handed, &workflow_id)?;
    let caller = Caller {
        goal_id: goal_id.to_string(),
        kind,
        terminated,
        parent: None,
    };
    dispatch::dispatched(ctx, notes, effects, &caller, workflow_id, None, false)
}

fn owner(ctx: &Ctx<'_>, old: &Old) -> Result<Caller, EngineError> {
    let (kind, terminated): (String, bool) = ctx.tx.query_row(
        "SELECT kind, explicitly_terminated FROM goals WHERE id = ?1",
        params![old.goal_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let parent = match &old.parent {
        Some(id) => Some(ctx.tx.query_row(
            "SELECT role_class, state, module_name FROM workflows WHERE id = ?1",
            params![id],
            |row| {
                Ok(Parent {
                    id: id.clone(),
                    class: row.get(0)?,
                    state: row.get(1)?,
                    module: row.get(2)?,
                })
            },
        )?),
        None => None,
    };
    Ok(Caller {
        goal_id: old.goal_id.clone(),
        kind,
        terminated,
        parent,
    })
}

pub(super) fn replace_workflow(
    ctx: &Ctx<'_>,
    actor: &Actor,
    workflow_id: &str,
    request: Option<String>,
    template: Option<String>,
    adopt_children: Option<bool>,
) -> Result<Outcome, EngineError> {
    require(actor, &Actor::Human, "replace a workflow through the control plane")?;
    let old = old(ctx, workflow_id)?;
    let request = request.unwrap_or_else(|| old.request.clone());
    let replaced = match (old.role_class.as_str(), old.module_name.clone()) {
        ("architect", _) => replace_architect(
            ctx,
            &ArchitectSwap {
                goal_id: old.goal_id.clone(),
                request,
                project: None,
                template,
                adopt_children,
                idempotency_key: None,
            },
            Some(&old.id),
        ),
        (class, module_name) => {
            let caller = owner(ctx, &old)?;
            let depends_on = ids(
                ctx,
                "SELECT from_id FROM workflow_edges WHERE to_id = ?1 AND kind = 'depends_on' ORDER BY from_id",
                &old.id,
            )?;
            let basis = ids(
                ctx,
                "SELECT from_id FROM workflow_edges WHERE to_id = ?1 AND kind = 'basis' ORDER BY from_id",
                &old.id,
            )?;
            let template = template.unwrap_or_else(|| old.intent.clone());
            match (class, module_name) {
                ("module_owner", Some(module_name)) => dispatch::dispatch_module_owner(
                    ctx,
                    &caller,
                    &ModuleDispatch {
                        project: old.project.clone(),
                        module_name,
                        title: old.title.clone(),
                        request,
                        template: Some(template),
                        task_id: old.task_id.clone(),
                        depends_on,
                        basis,
                        replaces: Some(old.id.clone()),
                        adopt_children,
                        idempotency_key: None,
                    },
                ),
                ("worker", _) if adopt_children.is_some() => Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("workflow {} is a worker; a worker has no children to adopt", old.id),
                )),
                ("worker", _) => {
                    let old_paths_raw: String = ctx.tx.query_row(
                        "SELECT target_paths FROM workflows WHERE id = ?1",
                        params![old.id],
                        |row| row.get(0),
                    )?;
                    let target_paths: Vec<String> = serde_json::from_str(&old_paths_raw).unwrap_or_default();
                    dispatch::dispatch_worker(
                        ctx,
                        &caller,
                        &Dispatch {
                            project: old.project.clone(),
                            template,
                            title: old.title.clone(),
                            request,
                            goal_id: Some(old.goal_id.clone()),
                            task_id: old.task_id.clone(),
                            depends_on,
                            basis,
                            target_paths,
                            replaces: Some(old.id.clone()),
                            idempotency_key: None,
                        },
                    )
                }
                (class, module_name) => Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("workflow {} is a {class} with module {module_name:?}, which has no replacement path", old.id),
                )),
            }
        }
    };
    replaced.map_err(|err| in_goal(err, &old.goal_id))
}

struct Ended {
    goal_id: String,
    workflow_id: Option<String>,
    workflow_ids: Vec<String>,
}

fn terminated(ended: Ended, notes: Vec<Note>, effects: Vec<Effect>) -> Outcome {
    Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::Terminated {
            goal_id: ended.goal_id,
            workflow_id: ended.workflow_id,
            workflow_ids: ended.workflow_ids,
            notes,
        }),
        effects,
    )
}

fn by(actor: &Actor) -> String {
    format!("{actor:?}")
}

pub(super) fn workflow_terminate(
    ctx: &Ctx<'_>,
    actor: &Actor,
    workflow_id: Option<&str>,
    goal_id: Option<&str>,
    reason: &str,
) -> Result<Outcome, EngineError> {
    if reason.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "workflow_terminate needs a reason"));
    }
    match (workflow_id, goal_id) {
        (Some(workflow_id), None) => terminate_workflow(ctx, actor, workflow_id, reason),
        (None, Some(goal_id)) => terminate_goal(ctx, actor, goal_id, reason),
        _ => Err(EngineError::new(
            INVALID_ARGUMENT,
            "workflow_terminate names a workflow_id or a goal_id, exactly one of the two",
        )),
    }
}

fn terminate_workflow(ctx: &Ctx<'_>, actor: &Actor, workflow_id: &str, reason: &str) -> Result<Outcome, EngineError> {
    let w = send::load(ctx, workflow_id)?;
    send::origin(ctx, actor, &w, "terminate")?;
    let ended = |workflow_ids: Vec<String>| Ended {
        goal_id: w.goal_id.clone(),
        workflow_id: Some(w.id.clone()),
        workflow_ids,
    };
    if w.state == "terminated" {
        return Ok(terminated(ended(Vec::new()), Vec::new(), Vec::new()));
    }
    let closing_state: String = ctx.tx.query_row(
        "SELECT closing_state FROM workflows WHERE id = ?1",
        params![w.id],
        |row| row.get(0),
    )?;
    if closing_state == "done" {
        return Err(already_done(&w.id));
    }
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let Some(from) = halt(ctx, &mut notes, &mut effects, &w.id, false)? else {
        return Ok(terminated(ended(Vec::new()), notes, effects));
    };
    record(
        ctx,
        "workflow.terminated",
        Refs {
            goal: Some(&w.goal_id),
            project: Some(&w.project),
            workflow: Some(&w.id),
            ..Refs::default()
        },
        &format!("workflow {} terminated: {reason}", w.id),
        json!({ "reason": reason, "by": by(actor) }),
    )?;
    moved(ctx, &mut notes, &mut effects, &w.id, &from, "terminated", TERMINATE)?;
    Ok(terminated(ended(vec![w.id.clone()]), notes, effects))
}

fn terminate_goal(ctx: &Ctx<'_>, actor: &Actor, goal_id: &str, reason: &str) -> Result<Outcome, EngineError> {
    goal_manager(ctx, actor, "terminate a whole goal")?;
    let (state, explicitly): (String, bool) = ctx
        .tx
        .query_row(
            "SELECT state, explicitly_terminated FROM goals WHERE id = ?1",
            params![goal_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no goal {goal_id}")))?;
    let ended = |workflow_ids: Vec<String>| Ended {
        goal_id: goal_id.to_string(),
        workflow_id: None,
        workflow_ids,
    };
    if explicitly {
        return Ok(terminated(ended(Vec::new()), Vec::new(), Vec::new()));
    }
    if state == "completed" {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("goal {goal_id} is completed; a completed goal has nothing left to terminate"),
        ));
    }
    ctx.tx.execute(
        "UPDATE goals SET explicitly_terminated = 1, state = 'terminated', pending_handoffs = 0, \
         finished_at = COALESCE(finished_at, ?2) WHERE id = ?1",
        params![goal_id, ctx.clock.now_ms()],
    )?;
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    if state != "terminated" {
        goal_noted(ctx, &mut notes, goal_id, &state, "terminated", TERMINATE)?;
    }
    let live = ids(
        ctx,
        "SELECT id FROM workflows WHERE goal_id = ?1 AND state NOT IN ('done', 'terminated') ORDER BY created_at, rowid",
        goal_id,
    )?;
    for workflow_id in &live {
        if let Some(from) = halt(ctx, &mut notes, &mut effects, workflow_id, false)? {
            noted(ctx, &mut notes, workflow_id, &from, "terminated", CASCADE)?;
        }
    }
    drop_events(ctx, &mut notes, goal_id)?;
    notes.push(Note::GoalCascadeTerminated {
        goal_id: goal_id.to_string(),
        workflows: live.clone(),
    });
    record(
        ctx,
        "goal.cascade_terminated",
        Refs {
            goal: Some(goal_id),
            ..Refs::default()
        },
        &format!("goal {goal_id} terminated with {} unfinished workflows: {reason}", live.len()),
        json!({ "workflows": live, "reason": reason, "by": by(actor) }),
    )?;
    Ok(terminated(ended(live), notes, effects))
}

fn drop_events(ctx: &Ctx<'_>, notes: &mut Vec<Note>, goal_id: &str) -> Result<(), EngineError> {
    const PENDING: &str = "state = 'pending' AND (goal_id = ?1 OR target_workflow_id IN (SELECT id FROM workflows WHERE goal_id = ?1))";
    let mut by_target: BTreeMap<Option<String>, Vec<i64>> = BTreeMap::new();
    let pending = ctx
        .tx
        .prepare(&format!("SELECT id, target_workflow_id FROM events WHERE {PENDING} ORDER BY id"))?
        .query_map(params![goal_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, target) in pending {
        by_target.entry(target).or_default().push(id);
    }
    ctx.tx.execute(
        &format!("UPDATE events SET state = 'dropped', drop_reason = ?2, resolved_at = ?3 WHERE {PENDING}"),
        params![goal_id, GOAL_TERMINATED, ctx.clock.now_ms()],
    )?;
    for (target, event_ids) in by_target {
        notes.push(Note::EventDropped {
            event_ids,
            reason: GOAL_TERMINATED.to_string(),
            target,
        });
    }
    Ok(())
}

pub(super) fn deadlocked(ctx: &Ctx<'_>, notes: &mut Vec<Note>, goal_id: &str) -> Result<(), EngineError> {
    let workflows = ids(
        ctx,
        "SELECT id FROM workflows WHERE goal_id = ?1 AND state = 'pending' ORDER BY created_at, rowid",
        goal_id,
    )?;
    notes.push(Note::GoalDeadlock {
        goal_id: goal_id.to_string(),
        workflows: workflows.clone(),
    });
    record(
        ctx,
        "goal.deadlock",
        Refs {
            goal: Some(goal_id),
            ..Refs::default()
        },
        &format!(
            "goal {goal_id} is stuck: {} pending workflows wait on predecessors that will never finish",
            workflows.len()
        ),
        json!({ "workflows": workflows }),
    )
}
