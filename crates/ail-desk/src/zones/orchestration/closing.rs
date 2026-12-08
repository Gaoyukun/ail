use std::sync::Arc;

use ail_engine::Reply;
use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::json;

use super::send::{control, unexpected_reply};
use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::routes::{Handler, Route, route};

pub(super) fn routes() -> Vec<Route> {
    vec![route(
        "/api/workflows/{id}/retry-closing",
        &[Control],
        Handler::Control(post(retry_closing)),
    )]
}

async fn retry_closing(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    match control(&api.hub, OrchestrationCommand::RetryClosing { workflow_id: id.clone() }).await {
        Ok(Reply::Orchestration(OrchestrationReply::Settled { .. })) => Json(json!({ "workflow_id": id })).into_response(),
        Ok(other) => unexpected_reply(&other),
        Err(response) => response,
    }
}
