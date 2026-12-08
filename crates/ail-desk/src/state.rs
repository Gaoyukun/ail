use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ail_store::{HotDb, StoreError};
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{ControlApi, error};
use crate::hub::INVALID_ARGUMENT;
use crate::push::ChangeKind;

const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: i64 = 1000;
const NAME_MAX: usize = 128;
const TOMBSTONE: &str = "null";
const STATE_CONFLICT: &str = "STATE_CONFLICT";
const STATE_LIMIT: &str = "STATE_LIMIT";
const STATE_TOO_LARGE: &str = "STATE_TOO_LARGE";

type Address = (String, String, String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListQuery {
    objects: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteQuery {
    if_version: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteBody {
    value: Option<Value>,
    if_version: Option<i64>,
}

enum Written {
    Done { version: i64, updated_us: i64 },
    Conflict(i64),
    Full,
}

enum Removed {
    Done(bool),
    Conflict(i64),
}

fn invalid(message: impl Into<String>) -> Response {
    error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, message)
}

fn failed(err: StoreError) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, err.code(), err.to_string())
}

fn check_name(what: &str, name: &str) -> Result<(), String> {
    let allowed = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'));
    if name.is_empty() || name.chars().count() > NAME_MAX || !allowed || name == "." || name == ".." {
        return Err(format!(
            "{what} {name:?} must be 1-{NAME_MAX} characters of A-Z a-z 0-9 . _ : -, and not . or .."
        ));
    }
    Ok(())
}

fn check_address(address: &Address) -> Result<(), String> {
    check_name("namespace", &address.0)?;
    check_name("object", &address.1)?;
    check_name("key", &address.2)
}

fn check_version(version: Option<i64>) -> Result<(), String> {
    match version {
        Some(version) if version < 0 => Err(format!(
            "if_version {version} is negative; a version is 0 (no entry) or more"
        )),
        _ => Ok(()),
    }
}

fn address(path: Result<Path<Address>, PathRejection>) -> Result<Address, Response> {
    let Path(address) = path.map_err(|e| invalid(e.body_text()))?;
    check_address(&address).map_err(invalid)?;
    Ok(address)
}

fn now_us() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the system clock is after 1970");
    i64::try_from(elapsed.as_micros()).expect("microseconds since 1970 fit in i64")
}

fn conflict(address: &Address, expected: i64, current: i64) -> Response {
    error(
        StatusCode::CONFLICT,
        STATE_CONFLICT,
        format!(
            "state {}/{}/{} is at version {current}, not {expected}: read it again",
            address.0, address.1, address.2
        ),
    )
}

fn live_version(tx: &Transaction<'_>, namespace: &str, key: &str) -> rusqlite::Result<i64> {
    let row: Option<(i64, String)> = tx
        .query_row(
            "SELECT version, value FROM desk_state WHERE namespace = ?1 AND key = ?2",
            params![namespace, key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((version, value)) if value != TOMBSTONE => version,
        _ => 0,
    })
}

fn noticed(api: &ControlApi, address: &Address) {
    let id = format!("{}/{}/{}", address.0, address.1, address.2);
    tracing::info!(
        event = "cfg.changed",
        instance = %api.hub.instance(),
        table = "desk_state",
        key = %id,
        actor = "human",
    );
    api.hub.push().changed(ChangeKind::DeskState, Some(id));
}

pub(crate) async fn list(
    State(api): State<Arc<ControlApi>>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Response {
    let namespace = match path {
        Ok(Path(namespace)) => namespace,
        Err(e) => return invalid(e.body_text()),
    };
    let objects = match query {
        Ok(Query(query)) => query.objects,
        Err(e) => return invalid(e.body_text()),
    };
    if let Err(why) = check_name("namespace", &namespace) {
        return invalid(why);
    }
    let objects: Option<Vec<String>> = objects.map(|list| list.split(',').map(str::to_string).collect());
    if let Some(bad) = objects
        .iter()
        .flatten()
        .find_map(|object| check_name("object", object).err())
    {
        return invalid(bad);
    }
    let read = api
        .hub
        .store()
        .read(HotDb::Cfg, move |conn| {
            let mut statement = conn.prepare(
                "SELECT key, value, version, updated_at FROM desk_state WHERE namespace = ?1 AND value != 'null'",
            )?;
            let rows = statement.query_map(params![namespace], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?;
            let mut entries = Vec::new();
            for row in rows {
                let (stored, value, version, updated_us) = row?;
                let (object, key) = stored.split_once('/').ok_or_else(|| StoreError::Io {
                    context: format!("desk_state {namespace} {stored}"),
                    message: "the key is not <object>/<key>".to_string(),
                })?;
                if objects.as_ref().is_some_and(|only| !only.iter().any(|o| o == object)) {
                    continue;
                }
                let value: Value = serde_json::from_str(&value).map_err(|e| StoreError::Io {
                    context: format!("desk_state {namespace} {stored}"),
                    message: format!("the value is not JSON: {e}"),
                })?;
                entries.push((object.to_string(), key.to_string(), value, version, updated_us));
            }
            entries.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
            Ok::<_, StoreError>(entries)
        })
        .await;
    match read {
        Ok(entries) => {
            let entries: Vec<Value> = entries
                .into_iter()
                .map(|(object, key, value, version, updated_us)| {
                    json!({ "object": object, "key": key, "value": value, "version": version, "updated_us": updated_us })
                })
                .collect();
            Json(json!({ "entries": entries })).into_response()
        }
        Err(err) => failed(err),
    }
}

pub(crate) async fn read(
    State(api): State<Arc<ControlApi>>,
    path: Result<Path<Address>, PathRejection>,
) -> Response {
    let (namespace, object, key) = match address(path) {
        Ok(address) => address,
        Err(response) => return response,
    };
    let stored = format!("{object}/{key}");
    let read = api
        .hub
        .store()
        .read(HotDb::Cfg, move |conn| {
            let row: Option<(String, i64, i64)> = conn
                .query_row(
                    "SELECT value, version, updated_at FROM desk_state WHERE namespace = ?1 AND key = ?2 AND value != 'null'",
                    params![namespace, stored],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            match row {
                Some((value, version, updated_us)) => {
                    let value: Value = serde_json::from_str(&value).map_err(|e| StoreError::Io {
                        context: format!("desk_state {namespace} {stored}"),
                        message: format!("the value is not JSON: {e}"),
                    })?;
                    Ok(json!({ "value": value, "version": version, "updated_us": updated_us }))
                }
                None => Ok::<_, StoreError>(json!({ "value": null, "version": 0, "updated_us": null })),
            }
        })
        .await;
    match read {
        Ok(entry) => Json(entry).into_response(),
        Err(err) => failed(err),
    }
}

pub(crate) async fn write(
    State(api): State<Arc<ControlApi>>,
    path: Result<Path<Address>, PathRejection>,
    body: Bytes,
) -> Response {
    let address = match address(path) {
        Ok(address) => address,
        Err(response) => return response,
    };
    let body: WriteBody = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(e) => return invalid(format!("the body is not {{value, if_version?}}: {e}")),
    };
    let value = match body.value {
        Some(Value::Null) | None => return invalid("value is required and is not null; DELETE removes an entry"),
        Some(value) => value,
    };
    if let Err(why) = check_version(body.if_version) {
        return invalid(why);
    }
    let text = value.to_string();
    if text.len() > MAX_VALUE_BYTES {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            STATE_TOO_LARGE,
            format!("the value is {} bytes of JSON; the limit is {MAX_VALUE_BYTES}", text.len()),
        );
    }
    let (namespace, stored) = (address.0.clone(), format!("{}/{}", address.1, address.2));
    let if_version = body.if_version;
    let now = now_us();
    let written = api
        .hub
        .store()
        .write(HotDb::Cfg, move |tx| {
            let current = live_version(tx, &namespace, &stored)?;
            if let Some(expected) = if_version
                && expected != current
            {
                return Ok(Written::Conflict(current));
            }
            if current == 0 {
                let held: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM desk_state WHERE namespace = ?1 AND value != 'null'",
                    params![namespace],
                    |row| row.get(0),
                )?;
                if held >= MAX_ENTRIES {
                    return Ok(Written::Full);
                }
            }
            let version: i64 =
                tx.query_row("SELECT COALESCE(MAX(version), 0) + 1 FROM desk_state", [], |row| row.get(0))?;
            tx.execute(
                "INSERT INTO desk_state (namespace, key, value, version, updated_at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (namespace, key) DO UPDATE SET value = excluded.value, version = excluded.version, updated_at = excluded.updated_at",
                params![namespace, stored, text, version, now],
            )?;
            Ok::<_, StoreError>(Written::Done {
                version,
                updated_us: now,
            })
        })
        .await;
    match written {
        Ok(Written::Done { version, updated_us }) => {
            noticed(&api, &address);
            Json(json!({ "version": version, "updated_us": updated_us })).into_response()
        }
        Ok(Written::Conflict(current)) => conflict(&address, if_version.unwrap_or(0), current),
        Ok(Written::Full) => error(
            StatusCode::CONFLICT,
            STATE_LIMIT,
            format!("namespace {} holds {MAX_ENTRIES} entries already", address.0),
        ),
        Err(err) => failed(err),
    }
}

pub(crate) async fn remove(
    State(api): State<Arc<ControlApi>>,
    path: Result<Path<Address>, PathRejection>,
    query: Result<Query<DeleteQuery>, QueryRejection>,
) -> Response {
    let address = match address(path) {
        Ok(address) => address,
        Err(response) => return response,
    };
    let if_version = match query {
        Ok(Query(query)) => query.if_version,
        Err(e) => return invalid(e.body_text()),
    };
    if let Err(why) = check_version(if_version) {
        return invalid(why);
    }
    let (namespace, stored) = (address.0.clone(), format!("{}/{}", address.1, address.2));
    let now = now_us();
    let removed = api
        .hub
        .store()
        .write(HotDb::Cfg, move |tx| {
            let current = live_version(tx, &namespace, &stored)?;
            if let Some(expected) = if_version
                && expected != current
            {
                return Ok(Removed::Conflict(current));
            }
            if current == 0 {
                return Ok(Removed::Done(false));
            }
            tx.execute(
                "UPDATE desk_state SET value = 'null', updated_at = ?3 WHERE namespace = ?1 AND key = ?2",
                params![namespace, stored, now],
            )?;
            Ok::<_, StoreError>(Removed::Done(true))
        })
        .await;
    match removed {
        Ok(Removed::Done(deleted)) => {
            if deleted {
                noticed(&api, &address);
            }
            Json(json!({ "deleted": deleted })).into_response()
        }
        Ok(Removed::Conflict(current)) => conflict(&address, if_version.unwrap_or(0), current),
        Err(err) => failed(err),
    }
}
