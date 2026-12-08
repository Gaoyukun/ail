use std::sync::Arc;

use ail_engine::zones::link::LinkEffect;
use ail_proto::{LINK_PATH, Msg, PAIR_PATH, Request};
use ail_store::{HotDb, ReadonlyStore, StoreError};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rusqlite::params;
use serde_json::{Value, json};

use crate::api::{ControlApi, Page, ReadApi, error, page_limit};
use crate::config::Plane::{Control, Join, Readonly};
use crate::hub::Hub;
use crate::join;
use crate::routes::{Handler, Route, route};
use crate::zones::{Messages, Receive, Tools};

const CLIENTS: &str = "/api/clients";

pub(crate) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Join as J, Read as R};
    vec![
        route(CLIENTS, &[Control, Readonly], R(get(clients))),
        route("/api/clients/{name}", &[Control], C(delete(remove_client))),
        route("/api/join-codes", &[Control], C(post(join_code))),
        route(LINK_PATH, &[Join], J(get(join::link))),
        route(PAIR_PATH, &[Join], J(post(join::pair))),
    ]
}

pub(crate) fn messages() -> Messages {
    vec![(("link", "leave"), Receive::Request(leave))]
}

fn leave(hub: &Arc<Hub>, client: &str, request: Request) {
    let hub_task = hub.clone();
    let client = client.to_string();
    hub.spawn(async move {
        match hub_task.leave(&client).await {
            Ok(link) => {
                let sent = Msg::ok("link").and_then(|ok| request.reply(ok));
                hub_task.replied(&client, sent);
                if let Some(link) = link {
                    link.close(&format!("client {client} left the desk")).await;
                }
            }
            Err(refusal) => hub_task.replied(&client, request.fail(refusal.body)),
        }
    });
}

async fn remove_client(State(api): State<Arc<ControlApi>>, Path(name): Path<String>) -> Response {
    match api.hub.leave(&name).await {
        Ok(link) => {
            if let Some(link) = link {
                link.close(&format!("client {name} was removed from the desk"))
                    .await;
            }
            Json(json!({ "name": name, "state": "left" })).into_response()
        }
        Err(refusal) => {
            let status = StatusCode::from_u16(refusal.status)
                .expect("refusal statuses are valid HTTP codes");
            (status, Json(refusal.body)).into_response()
        }
    }
}

pub(crate) fn tools() -> Tools {
    Vec::new()
}

pub(crate) fn run_effect(_hub: &Arc<Hub>, _id: String, _client: String, effect: LinkEffect) {
    match effect {}
}

async fn clients(
    State(api): State<Arc<ReadApi>>,
    page: Result<Query<Page>, QueryRejection>,
) -> Response {
    let limit = match page_limit(&api.instance, CLIENTS, page) {
        Ok(limit) => limit,
        Err(refused) => return refused,
    };
    match list_clients(&api.store, limit).await {
        Ok(mut items) => {
            for item in &mut items {
                let name = item["name"].as_str().unwrap_or_default();
                let online = item["online"] == Value::Bool(true);
                let (harnesses, home) = match online {
                    true => (api.roster.harnesses(name), api.roster.home(name)),
                    false => (Vec::new(), None),
                };
                item["harnesses"] = json!(harnesses);
                item["home"] = json!(home);
            }
            Json(json!({ "items": items })).into_response()
        }
        Err(err) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            err.code(),
            err.to_string(),
        ),
    }
}

async fn list_clients(store: &ReadonlyStore, limit: u32) -> Result<Vec<Value>, StoreError> {
    store
        .read(HotDb::Desk, move |conn| {
            let mut statement = conn.prepare(
                "SELECT c.name, c.state, c.is_main, c.os, c.arch, c.version, c.capabilities, c.joined_at, c.last_seen_at, \
                 v.id, v.from_version, v.to_version, v.phase, v.started_at \
                 FROM clients c LEFT JOIN version_switches v ON v.client = c.name AND v.ended_at IS NULL \
                 ORDER BY c.name LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                let active_switch = match row.get::<_, Option<i64>>(9)? {
                    Some(id) => json!({
                        "id": id,
                        "from_version": row.get::<_, String>(10)?,
                        "to_version": row.get::<_, String>(11)?,
                        "phase": row.get::<_, String>(12)?,
                        "started_at": row.get::<_, i64>(13)?,
                    }),
                    None => Value::Null,
                };
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    active_switch,
                ))
            })?;
            let mut items = Vec::new();
            for row in rows {
                let (name, state, is_main, os, arch, version, caps, joined_at, last_seen_at, active_switch) = row?;
                let capabilities: Value =
                    serde_json::from_str(&caps).map_err(|e| StoreError::Io {
                        context: format!("clients.capabilities of {name}"),
                        message: format!("not JSON: {e}"),
                    })?;
                items.push(json!({
                    "name": name,
                    "online": state == "online",
                    "state": state,
                    "is_main": is_main == 1,
                    "os": os,
                    "arch": arch,
                    "version": version,
                    "capabilities": capabilities,
                    "joined_at": joined_at,
                    "last_seen_at": last_seen_at,
                    "active_switch": active_switch,
                }));
            }
            Ok(items)
        })
        .await
}

async fn join_code(State(api): State<Arc<ControlApi>>) -> Response {
    match api.hub.issue_code() {
        Ok((code, expires_at)) => {
            Json(json!({ "code": code, "expires_at": expires_at })).into_response()
        }
        Err(err) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            err.code(),
            err.to_string(),
        ),
    }
}
