use std::sync::Arc;

use ail_engine::zones::orchestration::{Dispatch, ModuleDispatch, OrchestrationCommand, OrchestrationReply};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_tools::{ToolCtx, ToolError, ToolOutput, ToolSpec, tool_specs};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::dispatch::goal_rejected;
use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::domain::engine_refusal;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::zones::sessions::{announce, refused};
use crate::zones::{Tools, announce_reply};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetBody {
    module_name: Option<String>,
    explore_limit: Option<i64>,
    execute_limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalArgs {
    kind: String,
    title: String,
    project: String,
    request: Option<String>,
    template: Option<String>,
    inputs: Option<Map<String, Value>>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowArgs {
    project: String,
    template: String,
    title: String,
    request: String,
    goal_id: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    basis: Vec<String>,
    #[serde(default)]
    target_paths: Vec<String>,
    replaces: Option<String>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleArgs {
    project: String,
    module_name: String,
    title: String,
    request: String,
    template: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    basis: Vec<String>,
    replaces: Option<String>,
    adopt_children: Option<bool>,
    idempotency_key: Option<String>,
}

pub(super) fn routes() -> Vec<Route> {
    vec![route("/api/goals/{id}/budget", &[Control], Handler::Control(post(raise)))]
}

pub(super) fn tools() -> Tools {
    vec![
        ("goal_create", goal_create),
        ("workflow_dispatch", workflow_dispatch),
        ("module_dispatch", module_dispatch),
    ]
}

async fn raise(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<BudgetBody>, JsonRejection>,
) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let command = Command::Orchestration(OrchestrationCommand::RaiseBudget {
        goal_id: id,
        module_name: body.module_name,
        explore_limit: body.explore_limit,
        execute_limit: body.execute_limit,
    });
    let hub = &api.hub;
    match hub.domain().apply_and_dispatch(hub, Actor::Human, command).await {
        Ok(Reply::Orchestration(OrchestrationReply::BudgetRaised { budget, notes })) => {
            announce(hub, &notes);
            Json(json!(budget)).into_response()
        }
        Ok(other) => refused(engine_refusal(EngineError::new("IO", format!("unexpected engine reply {other:?}")))),
        Err(err) => refused(engine_refusal(err)),
    }
}

fn spec(tool: &str) -> ToolSpec {
    tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool)
        .unwrap_or_else(|| panic!("the {tool} tool has a ToolSpec"))
}

pub(super) fn cap(tool: &str) -> usize {
    spec(tool).output_max_bytes
}

fn invalid(message: String) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

pub(super) fn parse<T: DeserializeOwned>(tool: &str, args: Map<String, Value>) -> Result<T, ToolError> {
    let spec = spec(tool);
    let properties = spec.params["properties"]
        .as_object()
        .unwrap_or_else(|| panic!("the {tool} schema lists its properties"));
    for (key, value) in &args {
        let Some(schema) = properties.get(key) else {
            let known: Vec<&String> = properties.keys().collect();
            return Err(invalid(format!("{tool} has no parameter {key:?}; it takes {known:?}")));
        };
        let (fits, wanted) = match schema["type"].as_str() {
            Some("string") => (value.is_string(), "a string"),
            Some("boolean") => (value.is_boolean(), "a boolean"),
            Some("object") => (value.is_object(), "an object"),
            Some("array") => (
                value.as_array().is_some_and(|items| items.iter().all(Value::is_string)),
                "an array of strings",
            ),
            other => panic!("the {tool} schema gives {key} the unsupported type {other:?}"),
        };
        if !fits {
            return Err(invalid(format!("{tool}.{key} must be {wanted}, not {value}")));
        }
        if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
            && !allowed.contains(value)
        {
            return Err(invalid(format!("{tool}.{key} is one of {}, not {value}", Value::Array(allowed.clone()))));
        }
    }
    let mut required = spec.params["required"].as_array().into_iter().flatten().filter_map(Value::as_str);
    if let Some(missing) = required.find(|name| !args.contains_key(*name)) {
        return Err(invalid(format!("{tool}.{missing} is required")));
    }
    serde_json::from_value(Value::Object(args)).map_err(|e| invalid(format!("{tool} arguments: {e}")))
}

pub(super) fn unexpected(reply: Reply) -> ToolError {
    ToolError::new("IO", format!("unexpected engine reply {reply:?}"))
}

pub(super) async fn apply(hub: &Arc<Hub>, ctx: &ToolCtx, command: OrchestrationCommand) -> Result<Reply, EngineError> {
    let actor = Actor::Session(ctx.session_id.clone());
    let reply = hub
        .domain()
        .apply_and_dispatch(hub, actor, Command::Orchestration(command))
        .await?;
    announce_reply(hub, &reply);
    Ok(reply)
}

fn goal_create<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { create(hub, ctx, args).await.map_err(|err| err.bounded(cap("goal_create"))) })
}

fn workflow_dispatch<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        dispatch_worker(hub, ctx, args)
            .await
            .map_err(|err| err.bounded(cap("workflow_dispatch")))
    })
}

fn module_dispatch<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        dispatch_module(hub, ctx, args)
            .await
            .map_err(|err| err.bounded(cap("module_dispatch")))
    })
}

async fn create(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: GoalArgs = parse("goal_create", args)?;
    let (kind, template, project) = (args.kind.clone(), args.template.clone(), args.project.clone());
    let command = OrchestrationCommand::CreateGoal {
        kind: args.kind,
        project: args.project,
        title: args.title,
        request: args.request,
        template: args.template,
        inputs: args.inputs.map(Value::Object),
        idempotency_key: args.idempotency_key,
    };
    match apply(hub, ctx, command).await {
        Ok(Reply::Orchestration(OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
            ..
        })) => Ok(ToolOutput::text(
            json!({ "goal_id": goal_id, "workflow_ids": workflow_ids, "session_ids": session_ids }).to_string(),
        )),
        Ok(other) => Err(unexpected(other)),
        Err(err) => {
            goal_rejected(hub, &kind, template.as_deref(), &project, &err);
            Err(ToolError::new(&err.code, err.message))
        }
    }
}

async fn dispatch_worker(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: WorkflowArgs = parse("workflow_dispatch", args)?;
    let goal_id = args.goal_id.clone();
    let command = OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: args.project,
        template: args.template,
        title: args.title,
        request: args.request,
        goal_id: args.goal_id,
        task_id: args.task_id,
        depends_on: args.depends_on,
        basis: args.basis,
        target_paths: args.target_paths,
        replaces: args.replaces,
        idempotency_key: args.idempotency_key,
    });
    dispatched(hub, ctx, command, goal_id.as_deref()).await
}

async fn dispatch_module(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: ModuleArgs = parse("module_dispatch", args)?;
    let command = OrchestrationCommand::ModuleDispatch(ModuleDispatch {
        project: args.project,
        module_name: args.module_name,
        title: args.title,
        request: args.request,
        template: args.template,
        task_id: args.task_id,
        depends_on: args.depends_on,
        basis: args.basis,
        replaces: args.replaces,
        adopt_children: args.adopt_children,
        idempotency_key: args.idempotency_key,
    });
    dispatched(hub, ctx, command, None).await
}

pub(super) fn dispatch_receipt(reply: &Reply) -> Option<Value> {
    match reply {
        Reply::Orchestration(OrchestrationReply::Dispatched {
            workflow_id,
            state,
            session_id,
            budget_exempt,
            scope_budget,
            ..
        }) => Some(json!({
            "workflow_id": workflow_id,
            "state": state,
            "session_id": session_id,
            "budget_exempt": budget_exempt,
            "scope_budget": scope_budget,
        })),
        _ => None,
    }
}

async fn dispatched(
    hub: &Arc<Hub>,
    ctx: &ToolCtx,
    command: OrchestrationCommand,
    named_goal: Option<&str>,
) -> Result<ToolOutput, ToolError> {
    match apply(hub, ctx, command).await {
        Ok(reply) => dispatch_receipt(&reply)
            .map(|receipt| ToolOutput::text(receipt.to_string()))
            .ok_or_else(|| unexpected(reply)),
        Err(err) => Err(rejected(hub, ctx, named_goal, err)),
    }
}

fn rejected(hub: &Hub, ctx: &ToolCtx, named_goal: Option<&str>, err: EngineError) -> ToolError {
    let detail = |key: &str| err.details.as_ref().and_then(|details| details.get(key)).and_then(Value::as_str);
    let goal_id = detail("goal_id").or(named_goal);
    tracing::warn!(
        event = "goal.dispatch_rejected",
        instance = %hub.instance(),
        session_id = %ctx.session_id,
        goal_id = %json!(goal_id),
        code = %err.code,
        detail = %err.message,
    );
    if let (Some(holder), Some(task_id)) = (detail("bound_workflow_id"), detail("task_id")) {
        tracing::warn!(
            event = "workflow.task_bind_rejected",
            instance = %hub.instance(),
            workflow_id = %holder,
            task_id = %task_id,
            code = %err.code,
        );
    }
    ToolError::new(&err.code, err.message)
}
