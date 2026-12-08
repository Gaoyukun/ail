mod call;
mod control;
mod effects;
mod notes;
mod read;

use ail_engine::zones::sessions::NOT_FOUND;
use ail_store::StoreError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::Value;

use crate::api::error;
use crate::config::Plane::{Control, Readonly};
use crate::hub::Refusal;
use crate::routes::{Handler, Route, route};
use crate::zones::{Messages, Receive, Tools};

use control::{cancel, close, config, confirm_close_failed, create, handback, message, retry, takeover};
use effects::{delta, exited};
use read::{blocks, detail, list, raw};

pub(crate) use effects::run_effect;
pub(crate) use notes::announce;
pub(crate) use read::session_rows;

pub(crate) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Read as R};
    vec![
        route("/api/sessions", &[Control, Readonly], R(get(list))),
        route("/api/sessions", &[Control], C(post(create))),
        route("/api/sessions/{id}", &[Control, Readonly], R(get(detail))),
        route("/api/sessions/{id}/blocks", &[Control, Readonly], R(get(blocks))),
        route("/api/sessions/{id}/turns/{turn}/raw", &[Control, Readonly], R(get(raw))),
        route("/api/sessions/{id}/messages", &[Control], C(post(message))),
        route("/api/sessions/{id}/cancel", &[Control], C(post(cancel))),
        route("/api/sessions/{id}/config", &[Control], C(post(config))),
        route("/api/sessions/{id}/close", &[Control], C(post(close))),
        route("/api/sessions/{id}/retry", &[Control], C(post(retry))),
        route("/api/sessions/{id}/confirm-close-failed", &[Control], C(post(confirm_close_failed))),
        route("/api/sessions/{id}/takeover", &[Control], C(post(takeover))),
        route("/api/sessions/{id}/handback", &[Control], C(post(handback))),
    ]
}

pub(crate) fn messages() -> Messages {
    vec![
        (("session", "delta"), Receive::Oneway(delta)),
        (("session", "exited"), Receive::Oneway(exited)),
    ]
}

pub(crate) fn tools() -> Tools {
    call::tools()
}

pub(crate) fn refused(refusal: Refusal) -> Response {
    refusal.into_response()
}

pub(crate) fn store_failed(err: &StoreError) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, err.code(), err.to_string())
}

pub(crate) fn not_found(what: String) -> Response {
    error(StatusCode::NOT_FOUND, NOT_FOUND, what)
}

pub(crate) fn json_column(text: &str, what: &str) -> Result<Value, StoreError> {
    serde_json::from_str(text).map_err(|e| StoreError::Io {
        context: what.to_string(),
        message: format!("not JSON: {e}"),
    })
}
