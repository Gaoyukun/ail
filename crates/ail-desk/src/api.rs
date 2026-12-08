use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use ail_proto::ErrBody;
use ail_store::ReadonlyStore;
use ail_telemetry::TelemetryReader;
use axum::Json;
use axum::extract::Query;
use axum::extract::rejection::QueryRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::Plane;
use crate::domain::Domain;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal, Roster};
use crate::push::PushPort;
use crate::ui_build::Ui;

pub(crate) const PAGE_DEFAULT: u32 = 50;
pub(crate) const PAGE_MAX: u32 = 200;
pub(crate) const PAGE_LIMIT_EXCEEDED: &str = "PAGE_LIMIT_EXCEEDED";

pub(crate) struct ReadApi {
    pub(crate) instance: String,
    pub(crate) access_mode: Plane,
    pub(crate) planes: BTreeMap<Plane, Vec<SocketAddr>>,
    pub(crate) store: ReadonlyStore,
    pub(crate) domain: Arc<Domain>,
    pub(crate) telemetry: TelemetryReader,
    pub(crate) push: PushPort,
    pub(crate) ui: Arc<Ui>,
    pub(crate) roster: Arc<Roster>,
    pub(crate) tasks: TaskTracker,
    pub(crate) stop: CancellationToken,
}

pub(crate) struct ControlApi {
    pub(crate) hub: Arc<Hub>,
}

pub(crate) struct ShareApi {
    pub(crate) store: ReadonlyStore,
    pub(crate) ui: Arc<Ui>,
}

pub(crate) fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(ErrBody::new(code, message))).into_response()
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).expect("refusal statuses are valid HTTP codes");
        (status, Json(self.body)).into_response()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Page {
    pub(crate) limit: Option<u32>,
}

pub(crate) fn page_limit(
    instance: &str,
    route: &str,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<u32, Response> {
    let Query(page) =
        page.map_err(|e| error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()))?;
    limit_of(instance, route, page.limit)
}

pub(crate) fn limit_of(instance: &str, route: &str, limit: Option<u32>) -> Result<u32, Response> {
    match limit.unwrap_or(PAGE_DEFAULT) {
        0 => Err(error(
            StatusCode::BAD_REQUEST,
            INVALID_ARGUMENT,
            "limit must be at least 1",
        )),
        requested if requested > PAGE_MAX => Err(over_limit(instance, route, requested)),
        limit => Ok(limit),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SeqCursor {
    Tail,
    Before(i64),
    After(i64),
}

impl SeqCursor {
    pub(crate) fn parse(tail: Option<bool>, before_seq: Option<i64>, after_seq: Option<i64>) -> Result<SeqCursor, Response> {
        let invalid = |message: &str| error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, message);
        match (tail.unwrap_or(false), before_seq, after_seq) {
            (_, Some(_), Some(_)) => Err(invalid("before_seq and after_seq exclude each other")),
            (true, Some(_), None) | (true, None, Some(_)) => Err(invalid("tail excludes before_seq and after_seq")),
            (false, Some(before), None) => Ok(SeqCursor::Before(before)),
            (false, None, Some(after)) => Ok(SeqCursor::After(after)),
            (_, None, None) => Ok(SeqCursor::Tail),
        }
    }

    pub(crate) fn bounds(self) -> (i64, i64, bool) {
        match self {
            SeqCursor::Tail => (i64::MIN, i64::MAX, true),
            SeqCursor::Before(before) => (i64::MIN, before, true),
            SeqCursor::After(after) => (after, i64::MAX, false),
        }
    }
}

pub(crate) fn newest_page<T: Serialize>(mut items: Vec<T>, limit: u32) -> Value {
    let limit = usize::try_from(limit).expect("a page limit fits in usize");
    let has_more = items.len() > limit;
    items.truncate(limit);
    json!({ "items": items, "has_more": has_more })
}

pub(crate) fn over_limit(instance: &str, route: &str, requested: u32) -> Response {
    tracing::warn!(
        event = "http.page_limit_rejected",
        instance,
        route,
        requested,
        limit = PAGE_MAX,
    );
    error(
        StatusCode::BAD_REQUEST,
        PAGE_LIMIT_EXCEEDED,
        format!("limit {requested} exceeds {PAGE_MAX}"),
    )
}
