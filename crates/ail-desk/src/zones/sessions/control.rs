use std::sync::Arc;

use ail_engine::zones::sessions::{NewSession, Owner, SessionsCommand, SessionsReply, Settings};
use ail_engine::zones::tools::machines::MachineDir;
use ail_engine::{Actor, Command, EngineError, Reply};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::ControlApi;
use crate::domain::engine_refusal;
use crate::hub::{INVALID_ARGUMENT, Refusal};

use super::effects::apply;
use super::{announce, refused};

const USER_ROLE: &str = "user";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    mode: Option<String>,
    model: Option<String>,
    thinking: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateBody {
    client: String,
    harness: String,
    permissions: Vec<String>,
    project: Option<String>,
    settings: Option<SettingsBody>,
    cwd: Option<String>,
    machines: Option<Vec<MachineDir>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MessageBody {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConfigBody {
    config_id: String,
    value: String,
}

fn body<T>(parsed: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    parsed
        .map(|Json(value)| value)
        .map_err(|e| refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())))
}

pub(super) async fn create(State(api): State<Arc<ControlApi>>, parsed: Result<Json<CreateBody>, JsonRejection>) -> Response {
    let request = match body(parsed) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let settings = request.settings.map_or_else(Settings::default, |s| Settings {
        mode: s.mode,
        model: s.model,
        thinking: s.thinking,
    });
    let command = SessionsCommand::Create(NewSession {
        owner: Owner::User,
        role: USER_ROLE.to_string(),
        permissions: request.permissions,
        harness: request.harness,
        settings,
        client: request.client,
        project: request.project,
        cwd: request.cwd,
        machines: request.machines,
    });
    match apply(&api.hub, Actor::Human, command).await {
        Ok((session_id, _)) => Json(json!({ "session_id": session_id })).into_response(),
        Err(err) => {
            let detail = |key: &str| err.details.as_ref().and_then(|d| d.get(key)).cloned().unwrap_or(Value::Null);
            tracing::warn!(
                event = "session.rejected",
                instance = %api.hub.instance(),
                owner = "user",
                role_class = %detail("role_class"),
                code = %err.code,
                permission = %detail("permission"),
                detail = %err.message,
            );
            refused(engine_refusal(err))
        }
    }
}

async fn command(api: &ControlApi, command: SessionsCommand) -> Response {
    match apply(&api.hub, Actor::Human, command).await {
        Ok((session_id, turn_id)) => Json(json!({ "session_id": session_id, "turn_id": turn_id })).into_response(),
        Err(err) => refused(engine_refusal(err)),
    }
}

pub(super) async fn message(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<MessageBody>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => command(&api, SessionsCommand::Message { session_id: id, text: request.text }).await,
        Err(response) => response,
    }
}

pub(super) async fn config(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<ConfigBody>, JsonRejection>,
) -> Response {
    let request = match body(parsed) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let command = SessionsCommand::Configure {
        session_id: id,
        config_id: request.config_id,
        value: request.value,
    };
    match api.hub.domain().apply_and_dispatch(&api.hub, Actor::Human, Command::Sessions(command)).await {
        Ok(Reply::Sessions(SessionsReply::Configuring { change_id, notes, .. })) => {
            announce(&api.hub, &notes);
            Json(json!({ "id": change_id })).into_response()
        }
        Ok(other) => refused(engine_refusal(EngineError::new("IO", format!("unexpected engine reply {other:?}")))),
        Err(err) => refused(engine_refusal(err)),
    }
}

pub(super) async fn cancel(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::Cancel { session_id: id }).await
}

pub(super) async fn close(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::Close { session_id: id }).await
}

pub(super) async fn retry(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::Retry { session_id: id }).await
}

pub(super) async fn confirm_close_failed(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::ConfirmCloseFailed { session_id: id }).await
}

pub(super) async fn takeover(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::Takeover { session_id: id }).await
}

pub(super) async fn handback(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    command(&api, SessionsCommand::Handback { session_id: id }).await
}
