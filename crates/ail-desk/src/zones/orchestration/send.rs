use std::sync::Arc;

use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::dispatch_rules::{apply, cap, parse, unexpected};
use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::domain::engine_refusal;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::zones::sessions::refused;
use crate::zones::{Tools, announce_reply};

const TOOL: &str = "workflow_send";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    workflow_id: String,
    message: String,
    node_id: Option<String>,
    interrupt: Option<bool>,
    #[serde(default)]
    images: Vec<String>,
    idempotency_key: Option<String>,
}

impl SendArgs {
    fn command(self) -> OrchestrationCommand {
        let body = SendBody {
            message: self.message,
            node_id: self.node_id,
            interrupt: self.interrupt,
            images: self.images,
            idempotency_key: self.idempotency_key,
        };
        body.command(self.workflow_id)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendBody {
    message: String,
    node_id: Option<String>,
    interrupt: Option<bool>,
    #[serde(default)]
    images: Vec<String>,
    idempotency_key: Option<String>,
}

impl SendBody {
    fn command(self, workflow_id: String) -> OrchestrationCommand {
        OrchestrationCommand::WorkflowSend {
            workflow_id,
            message: self.message,
            node_id: self.node_id,
            interrupt: self.interrupt,
            images: self.images,
            idempotency_key: self.idempotency_key,
        }
    }
}

pub(super) fn routes() -> Vec<Route> {
    vec![
        route("/api/workflows/{id}/send", &[Control], Handler::Control(post(send))),
        route("/api/workflows/{id}/clear-fault", &[Control], Handler::Control(post(clear_fault))),
    ]
}

pub(super) fn tools() -> Tools {
    vec![(TOOL, workflow_send)]
}

fn receipt(reply: &Reply) -> Option<Value> {
    match reply {
        Reply::Orchestration(OrchestrationReply::Sent {
            workflow_id,
            target_node_id,
            target_session_id,
            ..
        }) => Some(json!({
            "workflow_id": workflow_id,
            "target_node_id": target_node_id,
            "target_session_id": target_session_id,
        })),
        _ => None,
    }
}

pub(super) fn unexpected_reply(reply: &Reply) -> Response {
    refused(engine_refusal(EngineError::new("IO", format!("unexpected engine reply {reply:?}"))))
}

pub(super) async fn control(hub: &Arc<Hub>, command: OrchestrationCommand) -> Result<Reply, Response> {
    match hub
        .domain()
        .apply_and_dispatch(hub, Actor::Human, Command::Orchestration(command))
        .await
    {
        Ok(reply) => {
            announce_reply(hub, &reply);
            Ok(reply)
        }
        Err(err) => Err(refused(engine_refusal(err))),
    }
}

async fn send(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<SendBody>, JsonRejection>,
) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    match control(&api.hub, body.command(id)).await {
        Ok(reply) => match receipt(&reply) {
            Some(receipt) => Json(receipt).into_response(),
            None => unexpected_reply(&reply),
        },
        Err(response) => response,
    }
}

async fn clear_fault(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    match control(&api.hub, OrchestrationCommand::ClearFault { workflow_id: id.clone() }).await {
        Ok(Reply::Orchestration(OrchestrationReply::Settled { .. })) => Json(json!({ "workflow_id": id })).into_response(),
        Ok(other) => unexpected_reply(&other),
        Err(response) => response,
    }
}

fn workflow_send<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { sent(hub, ctx, args).await.map_err(|err| err.bounded(cap(TOOL))) })
}

async fn sent(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: SendArgs = parse(TOOL, args)?;
    let reply = apply(hub, ctx, args.command())
        .await
        .map_err(|err| ToolError::new(&err.code, err.message))?;
    receipt(&reply)
        .map(|receipt| ToolOutput::text(receipt.to_string()))
        .ok_or_else(|| unexpected(reply))
}
