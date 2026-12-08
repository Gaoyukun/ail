use std::sync::Arc;

use ail_config::Permission;
use ail_engine::Reply;
use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use ail_tools::{AUTHZ_DENIED, ToolCtx, ToolError, ToolOutput};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::dispatch_rules::{apply, cap, dispatch_receipt, parse, unexpected};
use super::send::{control, unexpected_reply};
use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::zones::Tools;
use crate::zones::sessions::refused;

const REPLACE: &str = "architect_replace";
const TERMINATE: &str = "workflow_terminate";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchitectArgs {
    goal_id: String,
    request: String,
    project: Option<String>,
    template: Option<String>,
    adopt_children: Option<bool>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchitectBody {
    request: String,
    project: Option<String>,
    template: Option<String>,
    adopt_children: Option<bool>,
    idempotency_key: Option<String>,
}

impl ArchitectBody {
    fn command(self, goal_id: String) -> OrchestrationCommand {
        OrchestrationCommand::ArchitectReplace {
            goal_id,
            request: self.request,
            project: self.project,
            template: self.template,
            adopt_children: self.adopt_children,
            idempotency_key: self.idempotency_key,
        }
    }
}

impl ArchitectArgs {
    fn command(self) -> OrchestrationCommand {
        let body = ArchitectBody {
            request: self.request,
            project: self.project,
            template: self.template,
            adopt_children: self.adopt_children,
            idempotency_key: self.idempotency_key,
        };
        body.command(self.goal_id)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminateArgs {
    workflow_id: Option<String>,
    goal_id: Option<String>,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminateBody {
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceBody {
    request: Option<String>,
    template: Option<String>,
    adopt_children: Option<bool>,
}

pub(super) fn routes() -> Vec<Route> {
    vec![
        route("/api/goals/{id}/terminate", &[Control], Handler::Control(post(terminate_goal))),
        route("/api/goals/{id}/architect-replace", &[Control], Handler::Control(post(replace_architect))),
        route("/api/workflows/{id}/terminate", &[Control], Handler::Control(post(terminate_workflow))),
        route("/api/workflows/{id}/replace", &[Control], Handler::Control(post(replace_workflow))),
    ]
}

pub(super) fn tools() -> Tools {
    vec![(REPLACE, architect_replace), (TERMINATE, workflow_terminate)]
}

fn ended(reply: &Reply) -> Option<Value> {
    match reply {
        Reply::Orchestration(OrchestrationReply::Terminated {
            goal_id,
            workflow_id,
            workflow_ids,
            ..
        }) => Some(json!({
            "goal_id": goal_id,
            "workflow_id": workflow_id,
            "terminated": workflow_ids.len(),
        })),
        _ => None,
    }
}

fn body<T>(parsed: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    parsed
        .map(|Json(body)| body)
        .map_err(|e| refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())))
}

async fn answer(hub: &Arc<Hub>, command: OrchestrationCommand, receipt: fn(&Reply) -> Option<Value>) -> Response {
    match control(hub, command).await {
        Ok(reply) => match receipt(&reply) {
            Some(receipt) => Json(receipt).into_response(),
            None => unexpected_reply(&reply),
        },
        Err(response) => response,
    }
}

async fn terminate_goal(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<TerminateBody>, JsonRejection>,
) -> Response {
    let body = match body(parsed) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let command = OrchestrationCommand::WorkflowTerminate {
        workflow_id: None,
        goal_id: Some(id),
        reason: body.reason,
    };
    answer(&api.hub, command, ended).await
}

async fn terminate_workflow(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<TerminateBody>, JsonRejection>,
) -> Response {
    let body = match body(parsed) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let command = OrchestrationCommand::WorkflowTerminate {
        workflow_id: Some(id),
        goal_id: None,
        reason: body.reason,
    };
    answer(&api.hub, command, ended).await
}

async fn replace_architect(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<ArchitectBody>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(body) => answer(&api.hub, body.command(id), dispatch_receipt).await,
        Err(response) => response,
    }
}

async fn replace_workflow(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<ReplaceBody>, JsonRejection>,
) -> Response {
    let body = match body(parsed) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let command = OrchestrationCommand::ReplaceWorkflow {
        workflow_id: id,
        request: body.request,
        template: body.template,
        adopt_children: body.adopt_children,
    };
    answer(&api.hub, command, dispatch_receipt).await
}

fn architect_replace<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { replaced(hub, ctx, args).await.map_err(|err| err.bounded(cap(REPLACE))) })
}

fn workflow_terminate<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { terminated(hub, ctx, args).await.map_err(|err| err.bounded(cap(TERMINATE))) })
}

async fn replaced(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: ArchitectArgs = parse(REPLACE, args)?;
    called(hub, ctx, args.command(), dispatch_receipt).await
}

async fn terminated(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: TerminateArgs = parse(TERMINATE, args)?;
    if args.goal_id.is_some() && !ctx.permissions.contains(Permission::GoalManage.name()) {
        return Err(ToolError::new(
            AUTHZ_DENIED,
            format!(
                "{TERMINATE} with goal_id ends a whole goal and needs the {} permission",
                Permission::GoalManage.name()
            ),
        ));
    }
    let command = OrchestrationCommand::WorkflowTerminate {
        workflow_id: args.workflow_id,
        goal_id: args.goal_id,
        reason: args.reason,
    };
    called(hub, ctx, command, ended).await
}

async fn called(
    hub: &Arc<Hub>,
    ctx: &ToolCtx,
    command: OrchestrationCommand,
    receipt: fn(&Reply) -> Option<Value>,
) -> Result<ToolOutput, ToolError> {
    let reply = apply(hub, ctx, command)
        .await
        .map_err(|err| ToolError::new(&err.code, err.message))?;
    receipt(&reply)
        .map(|receipt| ToolOutput::text(receipt.to_string()))
        .ok_or_else(|| unexpected(reply))
}
