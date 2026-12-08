use std::sync::Arc;

use ail_engine::zones::sessions::InputBlock;
use ail_engine::zones::tools::machines::MachineDir;
use ail_store::{HotDb, LogKind, ReadConn, ShardScope, StoreError, read_blob};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, ToSql, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{PAGE_DEFAULT, ReadApi, SeqCursor, error, limit_of, newest_page};
use crate::blocks::{self, session_exists};
use crate::hub::INVALID_ARGUMENT;

use super::{json_column, not_found, store_failed};

const RAW_MAX_BYTES: usize = 1024 * 1024;
const OWNERS: [&str; 4] = ["workflow", "session", "server", "user"];
const STATUSES: [&str; 4] = ["queued", "running", "ready", "failed"];

const SESSION_COLUMNS: &str = "s.id, s.owner, s.workflow_id, s.node_id, s.parent_session_id, s.goal_id, s.role, s.permissions, \
     s.harness, s.model, s.thinking, s.client, s.interactive, s.project, s.cwd, s.status, s.schedulable, s.process_alive, \
     s.close_failed, s.error, s.task_state, s.rounds, s.context_epoch, s.created_at, \
     (SELECT t.id FROM turns t WHERE t.session_id = s.id AND t.ended_at IS NULL), s.idle_close_at, s.close_sent_at, \
     s.configs, s.config_change, s.quota_retry_at, s.quota_retries, s.wake_at, s.queued_at, s.machine_set";

const LIST_FILTER: &str = "WHERE (?1 IS NULL OR s.owner = ?1) AND (?2 IS NULL OR s.goal_id = ?2) \
     AND (?3 IS NULL OR s.workflow_id = ?3) AND (?4 IS NULL OR s.status = ?4) \
     AND (?5 IS NULL OR s.created_at < ?5 OR (s.created_at = ?5 AND s.id < ?6))";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    limit: Option<u32>,
    owner: Option<String>,
    goal_id: Option<String>,
    workflow_id: Option<String>,
    status: Option<String>,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BlocksQuery {
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
}

fn machines(id: &str, client: &str, cwd: &str, machine_set: &str) -> Result<Value, StoreError> {
    let others: Vec<MachineDir> = serde_json::from_str(machine_set).map_err(|e| StoreError::Io {
        context: format!("sessions.machine_set of {id}"),
        message: format!("not a JSON list of machines ({e}): {machine_set}"),
    })?;
    let home = json!({ "name": client, "cwd": cwd });
    Ok(Value::Array(
        std::iter::once(home)
            .chain(others.into_iter().map(|machine| json!({ "name": machine.name, "cwd": machine.cwd })))
            .collect(),
    ))
}

pub(crate) fn session_rows(
    conn: &ReadConn<'_>,
    filter: &str,
    args: &[&dyn ToSql],
    limit: u32,
) -> Result<Vec<Value>, StoreError> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions s {filter} ORDER BY s.created_at DESC, s.id DESC LIMIT {limit}");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(args, |row| {
        Ok((
            [
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
                row.get::<_, String>(33)?,
            ],
            [
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(13)?,
                row.get::<_, Option<String>>(19)?,
                row.get::<_, Option<String>>(20)?,
                row.get::<_, Option<String>>(24)?,
            ],
            [
                row.get::<_, bool>(12)?,
                row.get::<_, bool>(16)?,
                row.get::<_, bool>(17)?,
                row.get::<_, bool>(18)?,
            ],
            [row.get::<_, i64>(21)?, row.get::<_, i64>(22)?, row.get::<_, i64>(23)?],
            [
                row.get::<_, Option<i64>>(25)?,
                row.get::<_, Option<i64>>(26)?,
                row.get::<_, Option<i64>>(29)?,
                row.get::<_, Option<i64>>(31)?,
                row.get::<_, Option<i64>>(32)?,
            ],
            (row.get::<_, String>(27)?, row.get::<_, Option<String>>(28)?),
            row.get::<_, i64>(30)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (
            [id, owner, role, permissions, harness, client, cwd, status, machine_set],
            optional,
            flags,
            numbers,
            [idle_close_at, close_sent_at, quota_retry_at, wake_at, queued_at],
            (configs, config_change),
            quota_retries,
        ) = row?;
        let machines = machines(&id, &client, &cwd, &machine_set)?;
        let [workflow_id, node_id, parent_session_id, goal_id, model, thinking, project, error, task_state, open_turn] =
            optional;
        let [interactive, schedulable, process_alive, close_failed] = flags;
        let [rounds, context_epoch, created_at] = numbers;
        let permissions = json_column(&permissions, &format!("sessions.permissions of {id}"))?;
        let configs = json_column(&configs, &format!("sessions.configs of {id}"))?;
        let config_change = config_change
            .map(|text| json_column(&text, &format!("sessions.config_change of {id}")))
            .transpose()?;
        let talking = matches!(owner.as_str(), "workflow" | "session") && status == "ready" && !schedulable;
        let paused = owner == "server" && !schedulable;
        let quota = quota_retry_at.map(|retry_at| json!({ "retry_at": retry_at, "retries": quota_retries }));
        items.push(json!({
            "id": id,
            "owner": owner,
            "workflow_id": workflow_id,
            "node_id": node_id,
            "parent_session_id": parent_session_id,
            "goal_id": goal_id,
            "role": role,
            "permissions": permissions,
            "harness": harness,
            "model": model,
            "thinking": thinking,
            "configs": configs,
            "config_change": config_change,
            "client": client,
            "machines": machines,
            "interactive": interactive,
            "project": project,
            "cwd": cwd,
            "status": status,
            "queued_at": queued_at,
            "wake_at": wake_at,
            "schedulable": schedulable,
            "talking": talking,
            "paused": paused,
            "process_alive": process_alive,
            "close_failed": close_failed,
            "idle_close_at": idle_close_at,
            "close_sent_at": close_sent_at,
            "quota": quota,
            "error": error,
            "task_state": task_state,
            "rounds": rounds,
            "context_epoch": context_epoch,
            "created_at": created_at,
            "open_turn": open_turn,
        }));
    }
    Ok(items)
}

pub(super) async fn list(State(api): State<Arc<ReadApi>>, query: Result<Query<ListQuery>, QueryRejection>) -> Response {
    let query = match query {
        Ok(Query(query)) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(&api.instance, "/api/sessions", query.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    if let Some(owner) = query.owner.as_deref().filter(|owner| !OWNERS.contains(owner)) {
        return error(
            StatusCode::BAD_REQUEST,
            INVALID_ARGUMENT,
            format!("owner {owner:?} is not one of {OWNERS:?}"),
        );
    }
    if let Some(status) = query.status.as_deref().filter(|status| !STATUSES.contains(status)) {
        return error(
            StatusCode::BAD_REQUEST,
            INVALID_ARGUMENT,
            format!("status {status:?} is not one of {STATUSES:?}"),
        );
    }
    let before = query.before.clone();
    let listed = api
        .store
        .read(HotDb::Desk, move |conn| {
            let after = match &query.before {
                Some(id) => {
                    let created_at: Option<i64> = conn
                        .query_row("SELECT created_at FROM sessions WHERE id = ?1", params![id], |row| row.get(0))
                        .optional()?;
                    match created_at {
                        Some(created_at) => Some(created_at),
                        None => return Ok(None),
                    }
                }
                None => None,
            };
            let args: [&dyn ToSql; 6] =
                [&query.owner, &query.goal_id, &query.workflow_id, &query.status, &after, &query.before];
            session_rows(conn, LIST_FILTER, &args, limit + 1).map(Some)
        })
        .await;
    match listed {
        Ok(Some(items)) => Json(newest_page(items, limit)).into_response(),
        Ok(None) => not_found(format!("no session {}", before.unwrap_or_default())),
        Err(err) => store_failed(&err),
    }
}

#[derive(Deserialize)]
struct KeptInput {
    blocks: Vec<InputBlock>,
}

fn inbox_of(conn: &ReadConn<'_>, session_id: &str) -> Result<Vec<Value>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, kind, origin_kind, body, interrupt, created_at FROM \
         (SELECT * FROM session_inbox WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2) ORDER BY id",
    )?;
    let rows = statement.query_map(params![session_id, PAGE_DEFAULT], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (id, kind, origin_kind, body, interrupt, created_at) = row?;
        let body = json_column(&body, &format!("session_inbox.body of {session_id} #{id}"))?;
        items.push(json!({
            "id": id,
            "kind": kind,
            "origin_kind": origin_kind,
            "body": body,
            "interrupt": interrupt,
            "created_at": created_at,
        }));
    }
    Ok(items)
}

fn sub_calls_of(conn: &ReadConn<'_>, session_id: &str) -> Result<Vec<Value>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, child_session_id, preset, state, created_at, ended_at FROM \
         (SELECT * FROM sub_session_calls WHERE parent_session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2) \
         ORDER BY created_at, id",
    )?;
    let rows = statement.query_map(params![session_id, PAGE_DEFAULT], |row| {
        Ok(json!({
            "id": row.get::<_, String>(0)?,
            "child_session_id": row.get::<_, String>(1)?,
            "preset": row.get::<_, String>(2)?,
            "state": row.get::<_, String>(3)?,
            "created_at": row.get::<_, i64>(4)?,
            "ended_at": row.get::<_, Option<i64>>(5)?,
        }))
    })?;
    rows.collect::<Result<Vec<Value>, _>>().map_err(StoreError::from)
}

fn turns_of(conn: &ReadConn<'_>, session_id: &str) -> Result<Vec<Value>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, seq, trigger, started_at, ended_at, outcome, report, input FROM \
         (SELECT * FROM turns WHERE session_id = ?1 ORDER BY seq DESC LIMIT ?2) ORDER BY seq",
    )?;
    let rows = statement.query_map(params![session_id, PAGE_DEFAULT], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
        ))
    })?;
    let mut turns = Vec::new();
    for row in rows {
        let (id, seq, trigger, started_at, ended_at, outcome, report, input) = row?;
        let report = report
            .map(|text| json_column(&text, &format!("turns.report of {id}")))
            .transpose()?;
        let input_blocks = match (ended_at, input) {
            (None, Some(text)) => {
                let kept: KeptInput = serde_json::from_str(&text).map_err(|e| StoreError::Io {
                    context: format!("turns.input of {id}"),
                    message: format!("not JSON with blocks: {e}"),
                })?;
                kept.blocks
            }
            (None, None) => {
                return Err(StoreError::Io {
                    context: format!("turns.input of {id}"),
                    message: "open turn has no input".to_string(),
                });
            }
            (Some(_), _) => Vec::new(),
        };
        turns.push(json!({
            "id": id,
            "seq": seq,
            "trigger": trigger,
            "started_at": started_at,
            "ended_at": ended_at,
            "outcome": outcome,
            "report": report,
            "input_blocks": input_blocks,
        }));
    }
    Ok(turns)
}

pub(super) async fn detail(State(api): State<Arc<ReadApi>>, Path(id): Path<String>) -> Response {
    let key = id.clone();
    let found = api
        .store
        .read(HotDb::Desk, move |conn| {
            let Some(mut session) = session_rows(conn, "WHERE s.id = ?1", &[&key as &dyn ToSql], 1)?.pop() else {
                return Ok(None);
            };
            session["turns"] = json!(turns_of(conn, &key)?);
            session["inbox"] = json!(inbox_of(conn, &key)?);
            session["sub_calls"] = json!(sub_calls_of(conn, &key)?);
            Ok::<_, StoreError>(Some(session))
        })
        .await;
    match found {
        Ok(Some(session)) => Json(session).into_response(),
        Ok(None) => not_found(format!("no session {id}")),
        Err(err) => store_failed(&err),
    }
}

pub(super) async fn blocks(
    State(api): State<Arc<ReadApi>>,
    Path(id): Path<String>,
    query: Result<Query<BlocksQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(&api.instance, "/api/sessions/{id}/blocks", query.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    let cursor = match SeqCursor::parse(query.tail, query.before_seq, query.after_seq) {
        Ok(cursor) => cursor,
        Err(response) => return response,
    };
    match session_exists(&api.store, &id).await {
        Ok(true) => {}
        Ok(false) => return not_found(format!("no session {id}")),
        Err(err) => return store_failed(&err),
    }
    match blocks::page(&api.store, &id, cursor, limit).await {
        Ok((items, has_more)) => Json(json!({ "items": items, "has_more": has_more })).into_response(),
        Err(err) => store_failed(&err),
    }
}

pub(super) async fn raw(State(api): State<Arc<ReadApi>>, Path((id, turn)): Path<(String, String)>) -> Response {
    match session_exists(&api.store, &id).await {
        Ok(true) => {}
        Ok(false) => return not_found(format!("no session {id}")),
        Err(err) => return store_failed(&err),
    }
    let (key, turn_key) = (id.clone(), turn.clone());
    let read = api
        .store
        .read_log(LogKind::Transcripts, ShardScope::Session(id.clone()), move |shards| {
            for shard in shards {
                let hash: Option<(String, i64)> = shard
                    .conn
                    .query_row(
                        "SELECT raw_hash, at FROM turn_raw WHERE session_id = ?1 AND turn_id = ?2",
                        params![key, turn_key],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((hash, at)) = hash {
                    let bytes = read_blob(shard.conn, &hash)?.ok_or_else(|| StoreError::Io {
                        context: format!("raw output of turn {turn_key}"),
                        message: format!("blob {hash} is missing from shard {}", shard.seq),
                    })?;
                    return Ok(Some((bytes, at)));
                }
            }
            Ok::<_, StoreError>(None)
        })
        .await;
    match read {
        Ok(Some((bytes, at))) => {
            let truncated = bytes.len() > RAW_MAX_BYTES;
            let shown = &bytes[..bytes.len().min(RAW_MAX_BYTES)];
            Json(json!({
                "session_id": id,
                "turn_id": turn,
                "at": at,
                "bytes": bytes.len(),
                "truncated": truncated,
                "raw": String::from_utf8_lossy(shown),
            }))
            .into_response()
        }
        Ok(None) => not_found(format!("session {id} has no raw output for turn {turn}")),
        Err(err) => store_failed(&err),
    }
}
