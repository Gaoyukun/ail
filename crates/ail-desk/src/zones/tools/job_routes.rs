use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path as FsPath;
use std::sync::Arc;

use ail_engine::Actor;
use ail_engine::zones::tools::jobs::{COMMAND_SUMMARY_CHARS, JobsCommand, JobsReply};
use ail_store::{HotDb, ReadConn, StoreError};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{ControlApi, ReadApi, error, limit_of, newest_page};
use crate::config::Plane::{Control, Readonly};
use crate::domain::engine_refusal;
use crate::hub::INVALID_ARGUMENT;
use crate::push::ChangeKind;
use crate::routes::{Handler, Route, route};
use crate::zones::sessions::{not_found, refused, store_failed};

use super::jobs::apply;

const LIST: &str = "/api/jobs";
const LOG: &str = "/api/jobs/{id}/log";
const LOG_PAGE_BYTES: u64 = 64 * 1024;
const STATES: [&str; 5] = ["queued", "running", "exited", "killed", "lost"];
const COLUMNS: &str = "id, session_id, client, command, resource, state, exit_code, log_bytes, created_at, started_at, \
                       ended_at, call_id, log_path";

pub(super) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Read as R};
    vec![
        route(LIST, &[Control, Readonly], R(get(list))),
        route("/api/jobs/{id}", &[Control, Readonly], R(get(detail))),
        route(LOG, &[Control, Readonly], R(get(log))),
        route("/api/jobs/{id}/kill", &[Control], C(post(kill))),
    ]
}

struct Job {
    id: String,
    session_id: Option<String>,
    client: String,
    command: String,
    resource: Option<String>,
    state: String,
    exit_code: Option<i64>,
    log_bytes: i64,
    created_at: i64,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    call_id: Option<String>,
    log_path: String,
}

impl Job {
    fn of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
        Ok(Job {
            id: row.get(0)?,
            session_id: row.get(1)?,
            client: row.get(2)?,
            command: row.get(3)?,
            resource: row.get(4)?,
            state: row.get(5)?,
            exit_code: row.get(6)?,
            log_bytes: row.get(7)?,
            created_at: row.get(8)?,
            started_at: row.get(9)?,
            ended_at: row.get(10)?,
            call_id: row.get(11)?,
            log_path: row.get(12)?,
        })
    }

    fn item(&self) -> Value {
        json!({
            "id": self.id,
            "session_id": self.session_id,
            "client": self.client,
            "command": self.command.chars().take(COMMAND_SUMMARY_CHARS).collect::<String>(),
            "resource": self.resource,
            "state": self.state,
            "exit_code": self.exit_code,
            "log_bytes": self.log_bytes,
            "created_at": self.created_at,
            "started_at": self.started_at,
            "ended_at": self.ended_at,
        })
    }

    fn detail(&self) -> Value {
        let mut detail = self.item();
        detail["command"] = json!(self.command);
        detail["call_id"] = json!(self.call_id);
        detail["log_path"] = json!(self.log_path);
        detail
    }
}

fn find(conn: &ReadConn<'_>, id: &str) -> Result<Option<Job>, StoreError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM background_jobs WHERE id = ?1"),
        params![id],
        Job::of,
    )
    .optional()
    .map_err(StoreError::from)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    session_id: Option<String>,
    state: Option<String>,
    active: Option<bool>,
    before: Option<String>,
    limit: Option<u32>,
}

async fn list(State(api): State<Arc<ReadApi>>, query: Result<Query<ListQuery>, QueryRejection>) -> Response {
    let query = match query {
        Ok(Query(query)) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(&api.instance, LIST, query.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    if let Some(state) = query.state.as_deref().filter(|state| !STATES.contains(state)) {
        let message = format!("state {state:?} is not one of {STATES:?}");
        return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, message);
    }
    let before = query.before.clone();
    let listed = api
        .store
        .read(HotDb::Desk, move |conn| {
            let after = match &query.before {
                Some(id) => match find(conn, id)? {
                    Some(job) => Some(job),
                    None => return Ok(None),
                },
                None => None,
            };
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM background_jobs WHERE (?1 IS NULL OR session_id = ?1) \
                 AND (?2 IS NULL OR created_at < ?2 OR (created_at = ?2 AND id < ?3)) \
                 AND (?5 IS NULL OR state = ?5) AND (?6 IS NULL OR (state IN ('queued', 'running')) = ?6) \
                 ORDER BY created_at DESC, id DESC LIMIT ?4"
            ))?;
            let items = statement
                .query_map(
                    params![
                        query.session_id,
                        after.as_ref().map(|job| job.created_at),
                        after.as_ref().map(|job| job.id.clone()),
                        limit + 1,
                        query.state,
                        query.active
                    ],
                    |row| Job::of(row).map(|job| job.item()),
                )?
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, StoreError>(Some(items))
        })
        .await;
    match listed {
        Ok(Some(items)) => Json(newest_page(items, limit)).into_response(),
        Ok(None) => not_found(format!("no job {}", before.unwrap_or_default())),
        Err(err) => store_failed(&err),
    }
}

async fn detail(State(api): State<Arc<ReadApi>>, Path(id): Path<String>) -> Response {
    let key = id.clone();
    match api.store.read(HotDb::Desk, move |conn| find(conn, &key)).await {
        Ok(Some(job)) => Json(job.detail()).into_response(),
        Ok(None) => not_found(format!("no job {id}")),
        Err(err) => store_failed(&err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogQuery {
    offset: Option<u64>,
    limit: Option<u32>,
}

struct LogPage {
    start: u64,
    end: u64,
    size: u64,
    text: String,
}

async fn log(
    State(api): State<Arc<ReadApi>>,
    Path(id): Path<String>,
    query: Result<Query<LogQuery>, QueryRejection>,
) -> Response {
    let query = match query {
        Ok(Query(query)) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(&api.instance, LOG, query.limit) {
        Ok(limit) => limit as usize,
        Err(response) => return response,
    };
    let key = id.clone();
    let job = match api.store.read(HotDb::Desk, move |conn| find(conn, &key)).await {
        Ok(Some(job)) => job,
        Ok(None) => return not_found(format!("no job {id}")),
        Err(err) => return store_failed(&err),
    };
    let path = api.store.data_dir().join(&job.log_path);
    let read = tokio::task::spawn_blocking(move || page(&path, query.offset, limit)).await;
    let page = match read {
        Ok(Ok(Some(page))) => page,
        Ok(Ok(None)) if job.log_bytes == 0 && query.offset.unwrap_or(0) == 0 => LogPage {
            start: 0,
            end: 0,
            size: 0,
            text: String::new(),
        },
        Ok(Ok(None)) => {
            return not_found(format!(
                "the log file {} of job {id} does not exist; job {id} recorded {} bytes of output, and old job logs are \
                 removed by retention",
                job.log_path, job.log_bytes
            ));
        }
        Ok(Err(err)) if err.kind() == ErrorKind::InvalidInput => {
            return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, err.to_string());
        }
        Ok(Err(err)) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "IO",
                format!("read {} of job {id}: {err}", job.log_path),
            );
        }
        Err(err) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "IO",
                format!("the reader of {} stopped: {err}", job.log_path),
            );
        }
    };
    Json(json!({
        "id": job.id,
        "state": job.state,
        "log_path": job.log_path,
        "log_bytes": job.log_bytes,
        "offset": page.start,
        "next_offset": page.end,
        "has_more": page.end < page.size,
        "text": page.text,
    }))
    .into_response()
}

fn page(path: &FsPath, offset: Option<u64>, lines: usize) -> io::Result<Option<LogPage>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let size = file.metadata()?.len();
    let (start, bytes) = match offset {
        Some(offset) if offset > size => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("offset {offset} is past the end of the log at {size} bytes"),
            ));
        }
        Some(offset) => {
            let chunk = read_at(&mut file, offset, (size - offset).min(LOG_PAGE_BYTES))?;
            let keep = forward(&chunk, lines, offset + chunk.len() as u64 == size);
            (offset, chunk[..keep].to_vec())
        }
        None => {
            let from = size.saturating_sub(LOG_PAGE_BYTES);
            let chunk = read_at(&mut file, from, size - from)?;
            let skip = backward(&chunk, lines, from > 0);
            (from + skip as u64, chunk[skip..].to_vec())
        }
    };
    Ok(Some(LogPage {
        start,
        end: start + bytes.len() as u64,
        size,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }))
}

fn read_at(file: &mut File, at: u64, len: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn forward(chunk: &[u8], lines: usize, at_end: bool) -> usize {
    let mut seen = 0;
    for (index, byte) in chunk.iter().enumerate() {
        if *byte == b'\n' {
            seen += 1;
            if seen == lines {
                return index + 1;
            }
        }
    }
    if at_end {
        return chunk.len();
    }
    match chunk.iter().rposition(|byte| *byte == b'\n') {
        Some(index) => index + 1,
        None => char_floor(chunk),
    }
}

fn backward(chunk: &[u8], lines: usize, cut: bool) -> usize {
    let body = match chunk.last() {
        Some(b'\n') => &chunk[..chunk.len() - 1],
        _ => chunk,
    };
    let mut seen = 0;
    for index in (0..body.len()).rev() {
        if body[index] == b'\n' {
            seen += 1;
            if seen == lines {
                return index + 1;
            }
        }
    }
    if !cut {
        return 0;
    }
    match body.iter().position(|byte| *byte == b'\n') {
        Some(index) => index + 1,
        None => chunk.iter().take_while(|byte| **byte & 0xC0 == 0x80).count(),
    }
}

fn char_floor(chunk: &[u8]) -> usize {
    for back in 1..=chunk.len().min(4) {
        let byte = chunk[chunk.len() - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let width = match byte {
            0xF0..=0xFF => 4,
            0xE0..=0xEF => 3,
            0xC0..=0xDF => 2,
            _ => 1,
        };
        if width > back && back < chunk.len() {
            return chunk.len() - back;
        }
        break;
    }
    chunk.len()
}

async fn kill(State(api): State<Arc<ControlApi>>, Path(id): Path<String>) -> Response {
    let command = JobsCommand::Kill { job_id: id.clone() };
    match apply(&api.hub, Actor::Human, command).await {
        Ok(JobsReply::Killing {
            session_id, dequeued, ..
        }) => {
            api.hub.push().changed(ChangeKind::Jobs, session_id);
            let state = match dequeued {
                true => "killed",
                false => "running",
            };
            (StatusCode::ACCEPTED, Json(json!({ "id": id, "state": state }))).into_response()
        }
        Ok(other) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IO",
            format!("unexpected engine reply {other:?}"),
        ),
        Err(err) => refused(engine_refusal(err)),
    }
}
