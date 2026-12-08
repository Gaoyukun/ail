use std::sync::Arc;

use ail_engine::zones::reports::{ReportsCommand, ReportsReply};
use ail_engine::{Actor, Command, Reply};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Value, json};

use super::INVALID_ARGUMENT;
use crate::api::ControlApi;
use crate::domain::engine_refusal;
use crate::hub::Refusal;
use crate::zones::announce_reply;
use crate::zones::sessions::refused;

const TOKEN_BYTES: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerBody {
    version: i64,
    answer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SkipBody {
    version: i64,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedbackBody {
    version: i64,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareBody {
    shared: bool,
}

fn body<T>(parsed: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    parsed
        .map(|Json(value)| value)
        .map_err(|e| refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())))
}

async fn command(api: &ControlApi, command: ReportsCommand) -> Result<ReportsReply, Response> {
    let hub = &api.hub;
    match hub.domain().apply_and_dispatch(hub, Actor::Human, Command::Reports(command)).await {
        Ok(reply) => {
            announce_reply(hub, &reply);
            match reply {
                Reply::Reports(reply) => Ok(reply),
                other => panic!("the engine answered a reports command with {other:?}"),
            }
        }
        Err(err) => Err(refused(engine_refusal(err))),
    }
}

fn resolved(reply: Result<ReportsReply, Response>) -> Response {
    match reply {
        Ok(ReportsReply::Resolved {
            report_id,
            version,
            session_id,
            turn_id,
            ..
        }) => Json(json!({
            "report_id": report_id,
            "version": version,
            "session_id": session_id,
            "turn_id": turn_id,
        }))
        .into_response(),
        Ok(other) => panic!("the engine answered a reply with {other:?}"),
        Err(response) => response,
    }
}

pub(super) async fn answer(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<AnswerBody>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => resolved(
            command(
                &api,
                ReportsCommand::Answer {
                    report_id: id,
                    version: request.version,
                    answer: request.answer,
                },
            )
            .await,
        ),
        Err(response) => response,
    }
}

pub(super) async fn skip(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<SkipBody>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => resolved(
            command(
                &api,
                ReportsCommand::Skip {
                    report_id: id,
                    version: request.version,
                    reason: request.reason,
                },
            )
            .await,
        ),
        Err(response) => response,
    }
}

pub(super) async fn feedback(
    State(api): State<Arc<ControlApi>>,
    Path(id): Path<String>,
    parsed: Result<Json<FeedbackBody>, JsonRejection>,
) -> Response {
    match body(parsed) {
        Ok(request) => resolved(
            command(
                &api,
                ReportsCommand::Feedback {
                    report_id: id,
                    version: request.version,
                    text: request.text,
                },
            )
            .await,
        ),
        Err(response) => response,
    }
}

fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).unwrap_or_else(|e| panic!("the system random source failed: {e}"));
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) async fn share(
    State(api): State<Arc<ControlApi>>,
    Path((id, version)): Path<(String, i64)>,
    parsed: Result<Json<ShareBody>, JsonRejection>,
) -> Response {
    let request = match body(parsed) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let token = request.shared.then(new_token);
    match command(
        &api,
        ReportsCommand::Share {
            report_id: id,
            version,
            token,
        },
    )
    .await
    {
        Ok(ReportsReply::Shared {
            report_id,
            version,
            token,
            ..
        }) => Json(json!({
            "report_id": report_id,
            "version": version,
            "shared": token.is_some(),
            "path": token.map(|token| Value::String(format!("/s/{token}"))),
        }))
        .into_response(),
        Ok(other) => panic!("the engine answered a share with {other:?}"),
        Err(response) => response,
    }
}
