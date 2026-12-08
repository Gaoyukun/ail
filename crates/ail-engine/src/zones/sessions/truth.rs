use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::orchestration::scope_budget;

use super::NOT_FOUND;
use super::row::SessionRow;

const BUDGET_RULES: &str = "Explore before execute: while an explore child of a scope is unfinished, execute dispatches into \
     that scope are refused with EXPLORATION_NOT_CLEARED. verify nodes are budget-exempt. Terminated and replaced children \
     keep counting against the budget. Prefer workflow_send for local rework over a new dispatch.";
const FINISHED: [&str; 2] = ["done", "terminated"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Orchestrator {
    Router,
    Architect,
    ModuleOwner,
}

impl Orchestrator {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Router => "router",
            Self::Architect => "architect",
            Self::ModuleOwner => "module_owner",
        }
    }
}

struct Scope {
    goal_id: String,
    module_name: Option<String>,
    workflow_id: Option<String>,
}

pub(super) struct Truth {
    pub(super) snapshot: Value,
    pub(super) budget: Value,
}

pub(super) fn orchestrator(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<Orchestrator>, EngineError> {
    match (s.owner.as_str(), &s.workflow_id) {
        ("server", _) => Ok(Some(Orchestrator::Router)),
        ("workflow", Some(workflow_id)) => {
            let class: String = ctx
                .tx
                .query_row(
                    "SELECT role_class FROM workflows WHERE id = ?1",
                    params![workflow_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| EngineError::new(NOT_FOUND, format!("session {} runs workflow {workflow_id}, which does not exist", s.id)))?;
            Ok(match class.as_str() {
                "architect" => Some(Orchestrator::Architect),
                "module_owner" => Some(Orchestrator::ModuleOwner),
                _ => None,
            })
        }
        _ => Ok(None),
    }
}

fn scopes(ctx: &Ctx<'_>, s: &SessionRow, role: Orchestrator) -> Result<Vec<Scope>, EngineError> {
    match role {
        Orchestrator::Router => Ok(ctx
            .tx
            .prepare(
                "SELECT id FROM goals WHERE kind = 'Story' AND state NOT IN ('completed', 'terminated') \
                 ORDER BY created_at, id",
            )?
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|goal_id| {
                goal_id.map(|goal_id| Scope {
                    goal_id,
                    module_name: None,
                    workflow_id: None,
                })
            })
            .collect::<Result<_, _>>()?),
        Orchestrator::Architect | Orchestrator::ModuleOwner => {
            let workflow_id = s.workflow_id.clone().ok_or_else(|| {
                EngineError::new(INVALID_ARGUMENT, format!("session {} is a {} without a workflow", s.id, role.name()))
            })?;
            let (goal_id, module_name): (String, Option<String>) = ctx.tx.query_row(
                "SELECT goal_id, module_name FROM workflows WHERE id = ?1",
                params![workflow_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok(vec![Scope {
                goal_id,
                module_name,
                workflow_id: Some(workflow_id),
            }])
        }
    }
}

fn goal(ctx: &Ctx<'_>, goal_id: &str) -> Result<Value, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT kind, title, state FROM goals WHERE id = ?1",
        params![goal_id],
        |row| {
            Ok(json!({
                "id": goal_id,
                "kind": row.get::<_, String>(0)?,
                "title": row.get::<_, String>(1)?,
                "state": row.get::<_, String>(2)?,
            }))
        },
    )?)
}

fn children(ctx: &Ctx<'_>, scope: &Scope) -> Result<Vec<Value>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT id, title, role_class, module_name, graph, state FROM workflows \
             WHERE goal_id = ?1 AND parent_workflow_id IS ?2 ORDER BY created_at, id",
        )?
        .query_map(params![scope.goal_id, scope.workflow_id], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "title": row.get::<_, String>(1)?,
                "role_class": row.get::<_, String>(2)?,
                "module_name": row.get::<_, Option<String>>(3)?,
                "graph": row.get::<_, String>(4)?,
                "state": row.get::<_, String>(5)?,
            }))
        })?
        .collect::<Result<_, _>>()?)
}

fn view(ctx: &Ctx<'_>, scope: &Scope) -> Result<Value, EngineError> {
    let children = children(ctx, scope)?;
    let open: Vec<Value> = children
        .iter()
        .filter(|child| child["graph"] == "explore" && !FINISHED.iter().any(|state| child["state"] == *state))
        .map(|child| json!({ "id": child["id"], "state": child["state"] }))
        .collect();
    Ok(json!({
        "goal": goal(ctx, &scope.goal_id)?,
        "workflow_id": scope.workflow_id,
        "module_name": scope.module_name,
        "children": children,
        "explore_gate": { "cleared": open.is_empty(), "open": open },
    }))
}

pub(super) fn truth(ctx: &Ctx<'_>, s: &SessionRow, role: Orchestrator) -> Result<Truth, EngineError> {
    let scopes = scopes(ctx, s, role)?;
    let budgets = scopes
        .iter()
        .map(|scope| {
            let budget = scope_budget(ctx.tx, &scope.goal_id, scope.module_name.as_deref())?;
            serde_json::to_value(budget)
                .map_err(|e| EngineError::new(INVALID_ARGUMENT, format!("encode the scope budget of goal {}: {e}", scope.goal_id)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let views = scopes.iter().map(|scope| view(ctx, scope)).collect::<Result<Vec<_>, _>>()?;
    Ok(Truth {
        snapshot: json!({ "role": role.name(), "scopes": views }),
        budget: json!({ "scopes": budgets, "rules": BUDGET_RULES }),
    })
}
