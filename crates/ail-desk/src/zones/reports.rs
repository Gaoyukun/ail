mod ask;
mod control;
mod page;
mod push;
mod read;
mod share;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use ail_engine::zones::reports::{ReportNote, ReportsEffect};
use ail_store::{ReadConn, StoreError};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::config::Plane::{self, Control, Readonly, Share};
use crate::hub::Hub;
use crate::push::ChangeKind;
use crate::routes::Handler::{Control as C, Read as R, Share as S};
use crate::routes::{Route, route};
use crate::shell::{NO_CACHE, file_response, not_found};
use crate::zones::{Messages, Tools};

pub(crate) use crate::hub::INVALID_ARGUMENT;

pub(crate) const DIR: &str = "reports";
const QUESTION_ENTRY: &str = "index.html";
const KIT_ORIGIN: &str = "http://desk.invalid";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Review,
    Presentation,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Review => "Review Report",
            Self::Presentation => "Presentation Report",
        }
    }
}

pub(super) struct File {
    path: String,
    sha256: String,
}

pub(crate) fn routes() -> Vec<Route> {
    vec![
        route("/api/reports", &[Control, Readonly], R(get(read::list))),
        route("/api/reports/{id}", &[Control, Readonly], R(get(read::detail))),
        route(
            "/api/reports/{id}/versions/{version}/files/{*path}",
            &[Control, Readonly],
            R(get(read::file)),
        ),
        route("/api/reports/{id}/answer", &[Control], C(post(control::answer))),
        route("/api/reports/{id}/skip", &[Control], C(post(control::skip))),
        route("/api/reports/{id}/feedback", &[Control], C(post(control::feedback))),
        route("/api/reports/{id}/versions/{version}/share", &[Control], C(put(control::share))),
        route("/s/{token}", &[Share], S(get(share::link_page))),
        route("/s/{token}/{*file}", &[Share], S(get(share::version_file))),
    ]
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    push::tools()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: ReportsEffect) {
    match effect {}
}

pub(crate) fn announce(hub: &Hub, note: &ReportNote) {
    let instance = hub.instance();
    match note {
        ReportNote::Pushed {
            report_id,
            workflow_id,
            session_id,
            kind,
            version,
            dedup_hit,
        } => tracing::info!(
            event = "report.pushed",
            instance = %instance,
            report_id = %report_id,
            workflow_id = %json!(workflow_id),
            session_id = %session_id,
            kind = %kind,
            version = *version,
            dedup_hit = *dedup_hit,
        ),
        ReportNote::Withdrawn {
            report_id,
            version,
            reason,
            task_state,
        } => tracing::info!(
            event = "report.withdrawn",
            instance = %instance,
            report_id = %report_id,
            version = *version,
            reason = %reason,
            task_state = %json!(task_state),
        ),
        ReportNote::Answered {
            report_id,
            version,
            action,
            schedulable_restored,
        } => tracing::info!(
            event = "report.answered",
            instance = %instance,
            report_id = %report_id,
            version = *version,
            action = %action,
            schedulable_restored = *schedulable_restored,
        ),
        ReportNote::Share { report_id, version, action } => tracing::info!(
            event = "report.share",
            instance = %instance,
            report_id = %report_id,
            version = *version,
            action = %action,
        ),
    }
    hub.push().changed(ChangeKind::Reports, None);
}

pub(super) struct Stored {
    report_id: String,
    version: i64,
    html_path: Option<String>,
    entry: Option<String>,
    question: Option<String>,
}

const STORED: &str = "SELECT report_id, version, html_path, entry, question FROM report_versions";

impl Stored {
    fn of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Stored> {
        Ok(Stored {
            report_id: row.get(0)?,
            version: row.get(1)?,
            html_path: row.get(2)?,
            entry: row.get(3)?,
            question: row.get(4)?,
        })
    }

    fn find(conn: &ReadConn<'_>, report_id: &str, version: i64) -> Result<Option<Stored>, StoreError> {
        Ok(conn
            .query_row(
                &format!("{STORED} WHERE report_id = ?1 AND version = ?2"),
                params![report_id, version],
                Stored::of,
            )
            .optional()?)
    }

    fn shared(conn: &ReadConn<'_>, token: &str) -> Result<Option<Stored>, StoreError> {
        Ok(conn
            .query_row(&format!("{STORED} WHERE share_token = ?1"), params![token], Stored::of)
            .optional()?)
    }

    fn entry(&self) -> &str {
        self.entry.as_deref().unwrap_or(QUESTION_ENTRY)
    }
}

pub(super) fn page_path(report_id: &str, version: i64, entry: &str) -> String {
    format!("/api/reports/{report_id}/versions/{version}/files/{}", page::path_url(entry))
}

pub(super) fn safe(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', ':', '\0']))
}

pub(super) async fn serve(data_dir: &Path, stored: &Stored, file: &str) -> Response {
    let missing = || {
        not_found(format!(
            "version {} of report {} has no file {file}",
            stored.version, stored.report_id
        ))
    };
    match (&stored.question, &stored.html_path) {
        (Some(question), _) => {
            if file != QUESTION_ENTRY {
                return missing();
            }
            match ask::read(question) {
                Ok(question) => file_response(ask::page(&question).into_bytes(), QUESTION_ENTRY, NO_CACHE),
                Err(err) => crate::api::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &err.code,
                    format!(
                        "version {} of report {} keeps a question that no longer reads: {}",
                        stored.version, stored.report_id, err.message
                    ),
                ),
            }
        }
        (None, Some(html_path)) if safe(file) => {
            let path = data_dir.join(html_path).join(file);
            match tokio::fs::read(&path).await {
                Ok(bytes) => file_response(bytes, file, NO_CACHE),
                Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => missing(),
                Err(err) => crate::api::error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "IO",
                    format!("reading {}: {err}", path.display()),
                ),
            }
        }
        (None, _) => missing(),
    }
}

pub(super) fn share_url(planes: &BTreeMap<Plane, Vec<SocketAddr>>, headers: &HeaderMap, token: &str) -> Option<String> {
    let addr = planes.get(&Share)?.first()?;
    let host = match addr.ip() {
        ip if ip.is_unspecified() => asked_host(headers)?,
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };
    Some(format!("http://{host}:{}/s/{token}", addr.port()))
}

fn asked_host(headers: &HeaderMap) -> Option<String> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let name = match host.strip_prefix('[') {
        Some(rest) => format!("[{}]", rest.split(']').next()?),
        None => host.rsplit_once(':').map_or(host, |(name, _)| name).to_string(),
    };
    (!name.is_empty()).then_some(name)
}

pub(super) fn guarded(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("SAMEORIGIN"));
    response.into_response()
}
