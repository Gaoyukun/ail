use std::sync::Arc;

use ail_engine::Reply;
use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::dispatch_rules::{apply, cap, parse, unexpected};
use super::send::{control, unexpected_reply};
use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::hub::Hub;
use crate::routes::{Handler, Route, route};
use crate::zones::Tools;

const TOOL: &str = "workflow_verify";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyArgs {
    workflow_id: String,
}

pub(super) fn routes() -> Vec<Route> {
    vec![route("/api/workflows/{id}/verify", &[Control], Handler::Control(post(verify)))]
}

pub(super) fn tools() -> Tools {
    vec![(TOOL, workflow_verify)]
}

fn receipt(reply: &Reply) -> Option<Value> {
    match reply {
        Reply::Orchestration(OrchestrationReply::Verified {
            workflow_id,
            state,
            session_id,
            ..
        }) => Some(json!({
            "workflow_id": workflow_id,
            "state": state,
            "verified": true,
            "session_id": session_id,
        })),
        _ => None,
    }
}

async fn verify(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    match control(&api.hub, OrchestrationCommand::VerifyWorkflow { workflow_id: id }).await {
        Ok(reply) => match receipt(&reply) {
            Some(receipt) => Json(receipt).into_response(),
            None => unexpected_reply(&reply),
        },
        Err(response) => response,
    }
}

fn workflow_verify<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { verified(hub, ctx, args).await.map_err(|err| err.bounded(cap(TOOL))) })
}

async fn verified(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: VerifyArgs = parse(TOOL, args)?;
    let reply = apply(
        hub,
        ctx,
        OrchestrationCommand::VerifyWorkflow {
            workflow_id: args.workflow_id,
        },
    )
    .await
    .map_err(|err| ToolError::new(&err.code, err.message))?;
    receipt(&reply)
        .map(|receipt| ToolOutput::text(receipt.to_string()))
        .ok_or_else(|| unexpected(reply))
}
