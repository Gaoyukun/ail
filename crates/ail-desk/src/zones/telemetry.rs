use std::sync::Arc;

use ail_engine::zones::telemetry::TelemetryEffect;
use ail_telemetry::{
    BUCKET_DEFAULT_MS, DiagnoseTarget, PanelQuery, RESULT_MAX_BYTES, TelemetryError, Window,
};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};

use crate::api::{PAGE_LIMIT_EXCEEDED, ReadApi, error, limit_of};
use crate::config::Plane::{Control, Readonly};
use crate::hub::{Hub, INVALID_ARGUMENT};
use crate::routes::{Handler, Route, route};
use crate::zones::{Messages, Tools};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelParams {
    from: i64,
    to: i64,
    bucket_ms: Option<i64>,
    goal_id: Option<String>,
    include_postmortem: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallsParams {
    after_seq: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopSlowParams {
    from: i64,
    to: i64,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowParams {
    from: i64,
    to: i64,
}

pub(crate) fn routes() -> Vec<Route> {
    use Handler::Read as R;
    vec![
        route("/api/telemetry/panel", &[Control, Readonly], R(get(panel))),
        route("/api/telemetry/goals/{id}/waterfall", &[Control, Readonly], R(get(waterfall))),
        route("/api/telemetry/sessions/{id}/calls", &[Control, Readonly], R(get(calls))),
        route("/api/telemetry/top-slow", &[Control, Readonly], R(get(top_slow))),
        route("/api/telemetry/anomalies", &[Control, Readonly], R(get(anomalies))),
        route("/api/telemetry/diagnose/{target}", &[Control, Readonly], R(get(diagnose))),
    ]
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: TelemetryEffect) {
    match effect {}
}

fn params<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, Response> {
    query
        .map(|Query(params)| params)
        .map_err(|e| error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()))
}

fn refused(err: TelemetryError) -> Response {
    let status = match &err {
        TelemetryError::InvalidArgument { .. } => StatusCode::BAD_REQUEST,
        TelemetryError::NotFound { .. } => StatusCode::NOT_FOUND,
        TelemetryError::Rejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        TelemetryError::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error(status, err.code(), err.to_string())
}

fn answer<T: Serialize>(result: Result<T, TelemetryError>) -> Response {
    let body = match result {
        Ok(body) => body,
        Err(err) => return refused(err),
    };
    let bytes = serde_json::to_vec(&body).expect("telemetry results encode as JSON");
    if bytes.len() > RESULT_MAX_BYTES {
        return error(
            StatusCode::BAD_REQUEST,
            PAGE_LIMIT_EXCEEDED,
            format!(
                "the result is {} bytes, more than the limit of {RESULT_MAX_BYTES}; narrow the window or lower the limit",
                bytes.len()
            ),
        );
    }
    ([(CONTENT_TYPE, "application/json")], bytes).into_response()
}

async fn panel(State(api): State<Arc<ReadApi>>, query: Result<Query<PanelParams>, QueryRejection>) -> Response {
    let params = match params(query) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let query = Window::new(params.from, params.to).and_then(|window| {
        PanelQuery::new(
            window,
            params.bucket_ms.unwrap_or(BUCKET_DEFAULT_MS),
            params.goal_id,
            params.include_postmortem.unwrap_or(false),
        )
    });
    match query {
        Ok(query) => answer(api.telemetry.panel(query).await),
        Err(err) => refused(err),
    }
}

async fn waterfall(State(api): State<Arc<ReadApi>>, Path(id): Path<String>) -> Response {
    answer(api.telemetry.goal_waterfall(&id).await)
}

async fn calls(
    State(api): State<Arc<ReadApi>>,
    Path(id): Path<String>,
    query: Result<Query<CallsParams>, QueryRejection>,
) -> Response {
    let params = match params(query) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let limit = match limit_of(&api.instance, "/api/telemetry/sessions/{id}/calls", params.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    if let Some(after) = params.after_seq
        && after < 0
    {
        return error(
            StatusCode::BAD_REQUEST,
            INVALID_ARGUMENT,
            format!("after_seq {after} is negative"),
        );
    }
    answer(api.telemetry.session_calls(&id, params.after_seq, limit).await)
}

async fn top_slow(State(api): State<Arc<ReadApi>>, query: Result<Query<TopSlowParams>, QueryRejection>) -> Response {
    let params = match params(query) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let limit = match limit_of(&api.instance, "/api/telemetry/top-slow", params.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    match Window::new(params.from, params.to) {
        Ok(window) => answer(api.telemetry.top_slow(window, limit).await),
        Err(err) => refused(err),
    }
}

async fn anomalies(State(api): State<Arc<ReadApi>>, query: Result<Query<WindowParams>, QueryRejection>) -> Response {
    let params = match params(query) {
        Ok(params) => params,
        Err(response) => return response,
    };
    match Window::new(params.from, params.to) {
        Ok(window) => answer(api.telemetry.anomalies(window).await),
        Err(err) => refused(err),
    }
}

async fn diagnose(State(api): State<Arc<ReadApi>>, Path(target): Path<String>) -> Response {
    match DiagnoseTarget::parse(&target) {
        Ok(target) => answer(api.telemetry.diagnose(target).await),
        Err(err) => refused(err),
    }
}
