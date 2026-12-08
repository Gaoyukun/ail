use std::sync::Arc;
use std::time::Duration;

use ail_proto::fam::version::{self as wire, SwitchOutcome, SwitchPhase};
use ail_engine::zones::clients::{ClientsCommand, ClientsReply, SwitchEnding};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_proto::{CLIENT_UNKNOWN, LINK_CLOSED, Msg, PROTO_DECODE_ERROR, ProtoError};
use ail_store::{ConstraintKind, HotDb, ReadonlyStore, StoreError};
use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::oneshot;

use super::artifacts;
use crate::api::{ControlApi, ReadApi, error, limit_of, newest_page};
use crate::domain::engine_refusal;
use crate::hub::{CLIENT_OFFLINE, Hub, INVALID_ARGUMENT, Refusal, now_ms};
use crate::push::{ChangeKind, Entity, InteractionKind, Signal};

pub(super) const START: &str = "/api/clients/{name}/switch-version";
pub(super) const LIST: &str = "/api/clients/{name}/switches";
const DEADLINE: Duration = Duration::from_secs(600);
const ERROR_MAX: usize = 4096;
const OPEN_PHASES: [&str; 4] = ["preflight", "draining", "swapping", "handshake"];
const COLUMNS: &str =
    "id, client, from_version, to_version, artifact_sha256, phase, error, started_at, ended_at";

#[derive(Debug, Clone, Serialize)]
struct Row {
    id: i64,
    client: String,
    from_version: String,
    to_version: String,
    artifact_sha256: String,
    phase: String,
    error: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
}

impl Row {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
        Ok(Row {
            id: row.get(0)?,
            client: row.get(1)?,
            from_version: row.get(2)?,
            to_version: row.get(3)?,
            artifact_sha256: row.get(4)?,
            phase: row.get(5)?,
            error: row.get(6)?,
            started_at: row.get(7)?,
            ended_at: row.get(8)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    limit: Option<u32>,
    before: Option<i64>,
}

pub(crate) enum SwitchSeen {
    Quiet,
    Moved { id: i64, phase: &'static str },
    Stray { switch_id: String, t: &'static str },
}

enum Closed {
    Ended,
    Over,
    Unknown,
}

pub(super) async fn start(
    State(api): State<Arc<ControlApi>>,
    Path(client): Path<String>,
    body: Result<Json<Start>, JsonRejection>,
) -> Response {
    match switch(&api.hub, &client, body).await {
        Ok(row) => Json(row).into_response(),
        Err(refused) => {
            tracing::warn!(
                event = "clients.switch_refused",
                instance = %api.hub.instance(),
                client = %client,
                code = %refused.body.code,
                reason = %refused.body.message,
            );
            refused.into_response()
        }
    }
}

async fn switch(
    hub: &Arc<Hub>,
    client: &str,
    body: Result<Json<Start>, JsonRejection>,
) -> Result<Row, Refusal> {
    let Json(Start { sha256 }) = body.map_err(|e| Refusal::invalid(e.body_text()))?;
    let version = artifacts::version_of(hub, &sha256).await?;
    let row = open(hub, client, sha256, version).await?;
    tracing::info!(
        event = "clients.switch_started",
        instance = %hub.instance(),
        client,
        switch_id = row.id,
        from_version = %row.from_version,
        to_version = %row.to_version,
        sha256 = %row.artifact_sha256,
    );
    changed(hub, client);
    switched(hub, client, row.id, &row.phase);
    watch(hub, row.id, client.to_string(), row.started_at);
    send(hub, &row).await?;
    load(hub, row.id).await
}

async fn open(hub: &Hub, client: &str, sha256: String, version: String) -> Result<Row, Refusal> {
    let name = client.to_string();
    let now = now_ms();
    hub.store()
        .write(HotDb::Desk, move |tx| {
            let found: Option<(String, String)> = tx
                .query_row(
                    "SELECT state, version FROM clients WHERE name = ?1",
                    params![name],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(StoreError::from)?;
            let from_version = match found {
                None => {
                    return Err(Refusal::new(
                        404,
                        CLIENT_UNKNOWN,
                        format!("no client named {name} has joined"),
                    ));
                }
                Some((state, _)) if state == "left" => {
                    return Err(Refusal::new(
                        404,
                        CLIENT_UNKNOWN,
                        format!("client {name} left the desk"),
                    ));
                }
                Some((state, _)) if state == "offline" => {
                    return Err(Refusal::new(
                        409,
                        CLIENT_OFFLINE,
                        format!("client {name} is not connected"),
                    ));
                }
                Some((_, current)) => current,
            };
            let inserted = tx
                .execute(
                    "INSERT INTO version_switches (client, from_version, to_version, artifact_sha256, phase, started_at) \
                     VALUES (?1, ?2, ?3, ?4, 'preflight', ?5)",
                    params![name, from_version, version, sha256, now],
                )
                .map_err(StoreError::from);
            match inserted {
                Ok(_) => {}
                Err(err @ StoreError::Constraint {
                    kind: ConstraintKind::Unique,
                    ..
                }) => {
                    return Err(Refusal::new(
                        409,
                        err.code(),
                        format!(
                            "client {name} already has a version switch that has not ended (version_switches_single_open); \
                             wait for its result or its {} s deadline: {err}",
                            DEADLINE.as_secs()
                        ),
                    ));
                }
                Err(err) => return Err(err.into()),
            }
            let id = tx.last_insert_rowid();
            tx.execute(
                "UPDATE clients SET state = 'switching' WHERE name = ?1",
                params![name],
            )
            .map_err(StoreError::from)?;
            tx.query_row(
                &format!("SELECT {COLUMNS} FROM version_switches WHERE id = ?1"),
                params![id],
                Row::read,
            )
            .map_err(|e| Refusal::from(StoreError::from(e)))
        })
        .await
}

async fn load(hub: &Hub, id: i64) -> Result<Row, Refusal> {
    hub.store()
        .read(HotDb::Desk, move |conn| {
            conn.query_row(
                &format!("SELECT {COLUMNS} FROM version_switches WHERE id = ?1"),
                params![id],
                Row::read,
            )
            .map_err(StoreError::from)
        })
        .await
        .map_err(Refusal::from)
}

async fn send(hub: &Arc<Hub>, row: &Row) -> Result<(), Refusal> {
    let (done, answer) = oneshot::channel();
    let task = hub.clone();
    let row = row.clone();
    hub.spawn(async move {
        let Some(sent) = deliver(&task, &row).await else {
            return;
        };
        let answered = match sent {
            Ok(()) => Ok(()),
            Err(err) => Err(refused_by(&task, &row, err).await),
        };
        if done.send(answered).is_err() {
            tracing::debug!(
                event = "clients.switch_answer_dropped",
                instance = %task.instance(),
                client = %row.client,
                switch_id = row.id,
            );
        }
    });
    answer.await.map_err(|_| {
        Refusal::new(
            503,
            LINK_CLOSED,
            "the desk stopped before the daemon answered version.switch; the switch stays open until it reports or its deadline passes",
        )
    })?
}

async fn deliver(hub: &Arc<Hub>, row: &Row) -> Option<Result<(), ProtoError>> {
    let body = wire::Switch {
        effect_id: format!("fx_switch_{}", row.id),
        switch_id: row.id.to_string(),
        version: row.to_version.clone(),
        sha256: row.artifact_sha256.clone(),
    };
    let msg = match Msg::new("version", "switch", body) {
        Ok(msg) => msg,
        Err(err) => return Some(Err(err)),
    };
    tokio::select! {
        () = hub.stopped() => None,
        sent = hub.request(&row.client, msg) => Some(sent.map(drop)),
    }
}

async fn refused_by(hub: &Arc<Hub>, row: &Row, err: ProtoError) -> Refusal {
    let status = match err.remote {
        true => 422,
        false => 503,
    };
    let refused = Refusal {
        status,
        body: err.body(),
    };
    let error = bounded(format!("{}: {}", err.code, err.message));
    match finish(hub, &row.client, row.id, SwitchEnding::Failed(error)).await {
        Ok(_) => refused,
        Err(err) => {
            end_failed(hub, &row.client, row.id, "refused", &err);
            engine_refusal(err).and(refused)
        }
    }
}

fn changed(hub: &Hub, client: &str) {
    hub.push()
        .changed(ChangeKind::Switches, Some(client.to_string()));
    hub.push()
        .changed(ChangeKind::Clients, Some(client.to_string()));
}

fn switched(hub: &Hub, client: &str, id: i64, phase: &str) {
    hub.push().interaction(Signal::new(
        InteractionKind::ClientSwitch,
        Entity::Desk,
        Entity::Client {
            name: client.to_string(),
        },
        None,
        json!({ "switch_id": id, "phase": phase }),
    ));
}

fn rank(phase: &str) -> usize {
    OPEN_PHASES
        .iter()
        .position(|open| *open == phase)
        .unwrap_or_else(|| unreachable!("an open switch is in one of {OPEN_PHASES:?}, not {phase}"))
}

fn id_of(switch_id: &str) -> Option<i64> {
    switch_id.parse::<i64>().ok()
}

fn bounded(text: String) -> String {
    if text.len() <= ERROR_MAX {
        return text;
    }
    let suffix = |cut: usize| format!(" [{} more bytes]", text.len() - cut);
    let mut cut = ERROR_MAX - suffix(0).len();
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &text[..cut], suffix(cut))
}

fn lookup(tx: &Transaction<'_>, client: &str, id: i64) -> Result<Option<(String, bool)>, StoreError> {
    tx.query_row(
        "SELECT phase, ended_at IS NULL FROM version_switches WHERE id = ?1 AND client = ?2",
        params![id, client],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(StoreError::from)
}

fn open_switch(tx: &Transaction<'_>, client: &str) -> Result<Option<i64>, StoreError> {
    tx.query_row(
        "SELECT id FROM version_switches WHERE client = ?1 AND ended_at IS NULL",
        params![client],
        |row| row.get(0),
    )
    .optional()
    .map_err(StoreError::from)
}

fn advance(
    tx: &Transaction<'_>,
    client: &str,
    id: i64,
    to: &'static str,
    t: &'static str,
) -> Result<SwitchSeen, StoreError> {
    match lookup(tx, client, id)? {
        None => Ok(SwitchSeen::Stray {
            switch_id: id.to_string(),
            t,
        }),
        Some((phase, true)) if rank(&phase) < rank(to) => {
            tx.execute(
                "UPDATE version_switches SET phase = ?2 WHERE id = ?1",
                params![id, to],
            )?;
            Ok(SwitchSeen::Moved { id, phase: to })
        }
        Some(_) => Ok(SwitchSeen::Quiet),
    }
}

pub(crate) fn link_up(
    tx: &Transaction<'_>,
    client: &str,
    switch_id: Option<&str>,
) -> Result<SwitchSeen, StoreError> {
    let open = open_switch(tx, client)?;
    if open.is_some() {
        tx.execute(
            "UPDATE clients SET state = 'switching' WHERE name = ?1 AND state = 'online'",
            params![client],
        )?;
    }
    let Some(switch_id) = switch_id else {
        return Ok(SwitchSeen::Quiet);
    };
    match (open, id_of(switch_id)) {
        (Some(open), Some(id)) if open == id => advance(tx, client, id, "handshake", "hello"),
        _ => Ok(SwitchSeen::Stray {
            switch_id: switch_id.to_string(),
            t: "hello",
        }),
    }
}

pub(crate) fn link_down(tx: &Transaction<'_>, client: &str) -> Result<SwitchSeen, StoreError> {
    match open_switch(tx, client)? {
        Some(id) => advance(tx, client, id, "swapping", "link_down"),
        None => Ok(SwitchSeen::Quiet),
    }
}

pub(crate) fn seen(hub: &Hub, client: &str, what: SwitchSeen) {
    match what {
        SwitchSeen::Quiet => {}
        SwitchSeen::Moved { id, phase } => {
            tracing::info!(
                event = "clients.switch_changed",
                instance = %hub.instance(),
                client,
                switch_id = id,
                phase,
            );
            hub.push()
                .changed(ChangeKind::Switches, Some(client.to_string()));
            switched(hub, client, id, phase);
        }
        SwitchSeen::Stray { switch_id, t } => tracing::warn!(
            event = "clients.switch_stray",
            instance = %hub.instance(),
            client,
            switch_id = %switch_id,
            t,
        ),
    }
}

fn write_failed(hub: &Hub, client: &str, id: i64, step: &str, err: &StoreError) {
    tracing::error!(
        event = "clients.switch_write_failed",
        instance = %hub.instance(),
        client,
        switch_id = id,
        step,
        code = err.code(),
        detail = %err,
    );
}

fn end_failed(hub: &Hub, client: &str, id: i64, step: &str, err: &EngineError) {
    tracing::error!(
        event = "clients.switch_end_failed",
        instance = %hub.instance(),
        client,
        switch_id = id,
        step,
        code = %err.code,
        detail = %err.message,
    );
}

async fn finish(hub: &Arc<Hub>, client: &str, id: i64, ending: SwitchEnding) -> Result<Closed, EngineError> {
    let reply = hub
        .with_link_state(client, |online| {
            let command = Command::Clients(ClientsCommand::SwitchEnded {
                client: client.to_string(),
                switch_id: id,
                ending,
                online,
            });
            hub.domain().apply_and_dispatch(hub, Actor::Engine, command)
        })
        .await?;
    match reply {
        Reply::Clients(ClientsReply::Released {
            phase,
            error,
            resumed,
            notes,
            ..
        }) => {
            tracing::info!(
                event = "clients.switch_changed",
                instance = %hub.instance(),
                client,
                switch_id = id,
                phase = %phase,
                error = error.as_deref(),
            );
            changed(hub, client);
            switched(hub, client, id, &phase);
            crate::zones::announce(hub, &notes);
            tracing::info!(
                event = "switch.resumed_sessions",
                instance = %hub.instance(),
                client,
                switch_id = id,
                sessions = %json!(resumed),
            );
            Ok(Closed::Ended)
        }
        Reply::Clients(ClientsReply::AlreadyEnded { .. }) => {
            tracing::debug!(
                event = "clients.switch_already_ended",
                instance = %hub.instance(),
                client,
                switch_id = id,
            );
            Ok(Closed::Over)
        }
        Reply::Clients(ClientsReply::Unknown { .. }) => {
            seen(
                hub,
                client,
                SwitchSeen::Stray {
                    switch_id: id.to_string(),
                    t: "result",
                },
            );
            Ok(Closed::Unknown)
        }
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    }
}

pub(crate) async fn arm(hub: &Arc<Hub>) -> Result<(), StoreError> {
    let open: Vec<(i64, String, i64)> = hub
        .store()
        .read(HotDb::Desk, |conn| {
            let mut statement = conn.prepare(
                "SELECT id, client, started_at FROM version_switches WHERE ended_at IS NULL",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        })
        .await?;
    for (id, client, started_at) in open {
        watch(hub, id, client, started_at);
    }
    Ok(())
}

fn watch(hub: &Arc<Hub>, id: i64, client: String, started_at: i64) {
    let deadline = i64::try_from(DEADLINE.as_millis()).expect("the switch deadline fits in i64");
    let left = u64::try_from((started_at + deadline - now_ms()).max(0))
        .expect("a clamped wait is not negative");
    let task = hub.clone();
    hub.spawn(async move {
        tokio::select! {
            () = task.stopped() => return,
            () = tokio::time::sleep(Duration::from_millis(left)) => {}
        }
        let error = format!(
            "no version.result within {} s of the start",
            DEADLINE.as_secs()
        );
        match finish(&task, &client, id, SwitchEnding::Failed(error)).await {
            Ok(Closed::Ended) => tracing::warn!(
                event = "clients.switch_timed_out",
                instance = %task.instance(),
                client = %client,
                switch_id = id,
                deadline_s = DEADLINE.as_secs(),
            ),
            Ok(Closed::Over | Closed::Unknown) => {}
            Err(err) => end_failed(&task, &client, id, "deadline", &err),
        }
    });
}

fn parsed<T: DeserializeOwned>(hub: &Hub, client: &str, msg: &Msg) -> Option<T> {
    match msg.parse::<T>() {
        Ok(body) => Some(body),
        Err(err) => {
            violation(hub, client, msg.t(), &err.code, &err.message);
            None
        }
    }
}

fn violation(hub: &Hub, client: &str, t: &str, code: &str, detail: &str) {
    tracing::warn!(
        event = "link.protocol_violation",
        instance = %hub.instance(),
        client,
        code,
        fam = "version",
        t,
        detail,
    );
}

pub(super) fn phase(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let Some(body) = parsed::<wire::Phase>(hub, client, &msg) else {
        return;
    };
    let to = match body.phase {
        SwitchPhase::Preflight => "preflight",
        SwitchPhase::Draining => "draining",
    };
    let Some(id) = id_of(&body.switch_id) else {
        seen(
            hub,
            client,
            SwitchSeen::Stray {
                switch_id: body.switch_id,
                t: "phase",
            },
        );
        return;
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.spawn(async move {
        let name = client.clone();
        let advanced = task
            .store()
            .write(HotDb::Desk, move |tx| advance(tx, &name, id, to, "phase"))
            .await;
        match advanced {
            Ok(moved) => seen(&task, &client, moved),
            Err(err) => write_failed(&task, &client, id, "phase", &err),
        }
    });
}

pub(super) fn result(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let Some(body) = parsed::<wire::SwitchResult>(hub, client, &msg) else {
        return;
    };
    let ending = match (body.outcome, body.reason) {
        (SwitchOutcome::Switched, _) => SwitchEnding::Done,
        (SwitchOutcome::RolledBack, Some(reason)) => SwitchEnding::RolledBack(bounded(reason)),
        (SwitchOutcome::RolledBack, None) => {
            let detail = format!("switch {} rolled back without a reason", body.switch_id);
            violation(hub, client, "result", PROTO_DECODE_ERROR, &detail);
            return;
        }
    };
    let Some(id) = id_of(&body.switch_id) else {
        seen(
            hub,
            client,
            SwitchSeen::Stray {
                switch_id: body.switch_id,
                t: "result",
            },
        );
        return;
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.spawn(async move {
        if let Err(err) = finish(&task, &client, id, ending).await {
            end_failed(&task, &client, id, "result", &err);
        }
    });
}

pub(super) async fn list(
    State(api): State<Arc<ReadApi>>,
    Path(client): Path<String>,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let limit = match limit_of(&api.instance, LIST, query.limit) {
        Ok(limit) => limit,
        Err(refused) => return refused,
    };
    match rows(&api.store, client.clone(), query.before, limit + 1).await {
        Ok(Some(items)) => Json(newest_page(items, limit)).into_response(),
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            CLIENT_UNKNOWN,
            format!("no client named {client} has joined"),
        ),
        Err(err) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            err.code(),
            err.to_string(),
        ),
    }
}

async fn rows(
    store: &ReadonlyStore,
    client: String,
    before: Option<i64>,
    limit: u32,
) -> Result<Option<Vec<Row>>, StoreError> {
    store
        .read(HotDb::Desk, move |conn| {
            let known: Option<String> = conn
                .query_row(
                    "SELECT name FROM clients WHERE name = ?1",
                    params![client],
                    |row| row.get(0),
                )
                .optional()?;
            if known.is_none() {
                return Ok(None);
            }
            let mut statement = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM version_switches WHERE client = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3"
            ))?;
            let items = statement
                .query_map(
                    params![client, before.unwrap_or(i64::MAX), limit],
                    Row::read,
                )?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(items))
        })
        .await
}
