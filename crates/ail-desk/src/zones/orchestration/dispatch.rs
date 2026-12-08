use std::sync::Arc;

use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply};
use ail_engine::{Actor, Command, EngineError, Reply};
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::ControlApi;
use crate::config::Plane::Control;
use crate::domain::engine_refusal;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::zones::sessions::{announce, refused};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalBody {
    kind: String,
    project: String,
    title: String,
    request: Option<String>,
    template: Option<String>,
    inputs: Option<Value>,
    idempotency_key: Option<String>,
}

pub(super) fn routes() -> Vec<Route> {
    vec![route("/api/goals", &[Control], Handler::Control(post(create)))]
}

async fn create(State(api): State<Arc<ControlApi>>, parsed: Result<Json<GoalBody>, JsonRejection>) -> Response {
    let request = match parsed {
        Ok(Json(request)) => request,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let (kind, template, project) = (request.kind.clone(), request.template.clone(), request.project.clone());
    let command = Command::Orchestration(OrchestrationCommand::CreateGoal {
        kind: request.kind,
        project: request.project,
        title: request.title,
        request: request.request,
        template: request.template,
        inputs: request.inputs,
        idempotency_key: request.idempotency_key,
    });
    let hub = &api.hub;
    let reply = hub.domain().apply_and_dispatch(hub, Actor::Human, command).await.and_then(|reply| match reply {
        Reply::Orchestration(OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
            notes,
        }) => {
            announce(hub, &notes);
            Ok(json!({ "goal_id": goal_id, "workflow_ids": workflow_ids, "session_ids": session_ids }))
        }
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    });
    match reply {
        Ok(body) => Json(body).into_response(),
        Err(err) => {
            goal_rejected(hub, &kind, template.as_deref(), &project, &err);
            refused(engine_refusal(err))
        }
    }
}

pub(super) fn goal_rejected(hub: &Hub, kind: &str, template: Option<&str>, project: &str, err: &EngineError) {
    tracing::warn!(
        event = "goal.rejected",
        instance = %hub.instance(),
        kind = %kind,
        template = ?template,
        project = %project,
        code = %err.code,
        detail = %err.message,
    );
}
