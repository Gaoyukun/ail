use std::sync::Arc;

use ail_engine::zones::orchestration::{OrchestrationCommand, OrchestrationReply, event_bytes};
use ail_engine::zones::sessions::Note;
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_store::{HotDb, StoreError};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::{ControlApi, ReadApi, error, limit_of, newest_page};
use crate::config::Plane::{Control, Readonly};
use crate::domain::engine_refusal;
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::push::ChangeKind;
use crate::routes::{Handler, Route, route};
use crate::zones::sessions::{json_column, refused, store_failed};
use crate::zones::{Tools, announce_reply};

const TOOL: &str = "event_emit";
const PARAMS: [&str; 4] = ["kind", "summary", "payload", "goal_id"];
const STATES: [&str; 3] = ["pending", "delivered", "dropped"];
const ROUTER: &str = "router";
const LOGGED_KIND_CHARS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginBody {
    plugin: String,
    kind: String,
    summary: String,
    payload: Option<Value>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DropBody {
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouterBody {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    limit: Option<u32>,
    before: Option<i64>,
    state: Option<String>,
    target: Option<String>,
}

pub(super) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Read as R};
    vec![
        route("/api/events", &[Control, Readonly], R(get(list))),
        route("/api/events", &[Control], C(post(ingest))),
        route("/api/events/{id}/drop", &[Control], C(post(drop_event))),
        route("/api/router/messages", &[Control], C(post(router_message))),
        route("/api/router/rebuild", &[Control], C(post(router_rebuild))),
    ]
}

pub(super) fn tools() -> Tools {
    vec![(TOOL, emit_tool)]
}

pub(crate) fn announce_event(hub: &Hub, note: &Note) {
    let instance = hub.instance();
    match note {
        Note::EventIngested {
            event_id,
            source,
            origin_kind,
            kind,
            dedup_hit,
            target,
        } => tracing::info!(
            event = "event.ingested",
            instance = %instance,
            id = *event_id,
            source = %source,
            origin_kind = %origin_kind,
            kind = %kind,
            dedup_hit = *dedup_hit,
            target = %target_name(target),
        ),
        Note::EventBatch {
            target,
            session_id,
            turn_id,
            event_ids,
            bytes,
        } => tracing::info!(
            event = "event.batch_consumed",
            instance = %instance,
            target = %target_name(target),
            batch_size = event_ids.len(),
            bytes = *bytes,
            consumed_turn_id = %turn_id,
            session_id = %session_id,
            event_ids = %json!(event_ids),
        ),
        Note::EventDropped {
            event_ids,
            reason,
            target,
        } => tracing::info!(
            event = "event.dropped",
            instance = %instance,
            event_ids = %json!(event_ids),
            reason = %reason,
            target = %target_name(target),
        ),
        Note::EventMigrated { from, to, event_ids } => tracing::info!(
            event = "event.migrated",
            instance = %instance,
            from = %from,
            to = %to,
            event_ids = %json!(event_ids),
        ),
        other => unreachable!("announce_event got a non-event note {other:?}"),
    }
    hub.push().changed(ChangeKind::Events, None);
}

fn target_name(target: &Option<String>) -> &str {
    target.as_deref().unwrap_or(ROUTER)
}

fn rejected(hub: &Hub, source: &str, kind: &str, bytes: usize, err: &EngineError) {
    tracing::warn!(
        event = "event.rejected",
        instance = %hub.instance(),
        source = %source,
        kind = %kind.chars().take(LOGGED_KIND_CHARS).collect::<String>(),
        code = %err.code,
        bytes = bytes,
        detail = %err.message,
    );
}

async fn apply(hub: &Arc<Hub>, actor: Actor, command: OrchestrationCommand) -> Result<OrchestrationReply, EngineError> {
    let reply = hub
        .domain()
        .apply_and_dispatch(hub, actor, Command::Orchestration(command))
        .await?;
    announce_reply(hub, &reply);
    match reply {
        Reply::Orchestration(reply) => Ok(reply),
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    }
}

fn queued(reply: OrchestrationReply) -> Result<(i64, bool), EngineError> {
    match reply {
        OrchestrationReply::EventQueued { event_id, dedup_hit, .. } => Ok((event_id, dedup_hit)),
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    }
}

fn bad_request(message: String) -> Response {
    error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, message)
}

async fn ingest(State(api): State<Arc<ControlApi>>, parsed: Result<Json<PluginBody>, JsonRejection>) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let hub = &api.hub;
    let (kind, bytes) = (body.kind.clone(), event_bytes(&body.summary, body.payload.as_ref()));
    let command = OrchestrationCommand::EventEmit {
        kind: body.kind,
        summary: body.summary,
        payload: body.payload,
        goal_id: None,
        dedup_key: body.idempotency_key,
    };
    match apply(hub, Actor::Plugin(body.plugin), command).await.and_then(queued) {
        Ok((id, dedup_hit)) => Json(json!({ "id": id, "dedup_hit": dedup_hit })).into_response(),
        Err(err) => {
            rejected(hub, "plugin", &kind, bytes, &err);
            refused(engine_refusal(err))
        }
    }
}

async fn router_message(State(api): State<Arc<ControlApi>>, parsed: Result<Json<RouterBody>, JsonRejection>) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let hub = &api.hub;
    let bytes = body.text.len();
    match apply(hub, Actor::Human, OrchestrationCommand::RouterMessage { text: body.text })
        .await
        .and_then(queued)
    {
        Ok((id, _)) => Json(json!({ "id": id })).into_response(),
        Err(err) => {
            rejected(hub, "user", "user_request", bytes, &err);
            refused(engine_refusal(err))
        }
    }
}

async fn router_rebuild(State(api): State<Arc<ControlApi>>) -> Response {
    match apply(&api.hub, Actor::Human, OrchestrationCommand::RouterRebuild).await {
        Ok(OrchestrationReply::RouterRebuilt {
            session_id,
            harness,
            model,
            thinking,
            client,
            context_epoch,
            ..
        }) => Json(json!({
            "session_id": session_id,
            "harness": harness,
            "model": model,
            "thinking": thinking,
            "client": client,
            "context_epoch": context_epoch,
        }))
        .into_response(),
        Ok(other) => refused(engine_refusal(EngineError::new("IO", format!("unexpected engine reply {other:?}")))),
        Err(err) => refused(engine_refusal(err)),
    }
}

async fn drop_event(
    State(api): State<Arc<ControlApi>>,
    id: Result<Path<i64>, PathRejection>,
    parsed: Result<Json<DropBody>, JsonRejection>,
) -> Response {
    let event_id = match id {
        Ok(Path(id)) => id,
        Err(e) => return bad_request(e.body_text()),
    };
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let command = OrchestrationCommand::EventDrop {
        event_id,
        reason: body.reason,
    };
    match apply(&api.hub, Actor::Human, command).await {
        Ok(_) => Json(json!({ "id": event_id, "state": "dropped" })).into_response(),
        Err(err) => refused(engine_refusal(err)),
    }
}

async fn list(State(api): State<Arc<ReadApi>>, query: Result<Query<ListQuery>, QueryRejection>) -> Response {
    let query = match query {
        Ok(Query(query)) => query,
        Err(e) => return bad_request(e.body_text()),
    };
    let limit = match limit_of(&api.instance, "/api/events", query.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    if let Some(state) = query.state.as_deref().filter(|state| !STATES.contains(state)) {
        return bad_request(format!("state {state:?} is not one of {STATES:?}"));
    }
    let (before, state, target) = (query.before, query.state, query.target);
    let read = api
        .store
        .read(HotDb::Desk, move |conn| {
            let mut statement = conn.prepare(
                "SELECT id, target_workflow_id, source, origin_kind, source_ref, kind, summary, payload, bytes, \
                 dedup_key, goal_id, workflow_id, state, consumed_session_id, consumed_turn_id, drop_reason, \
                 created_at, resolved_at FROM events \
                 WHERE (?1 IS NULL OR id < ?1) AND (?2 IS NULL OR state = ?2) \
                 AND (?3 IS NULL OR (?3 = 'router' AND target_workflow_id IS NULL) OR target_workflow_id = ?3) \
                 ORDER BY id DESC LIMIT ?4",
            )?;
            let rows = statement.query_map(params![before, state, target, limit + 1], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    [
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(12)?,
                    ],
                    [
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, Option<String>>(11)?,
                        row.get::<_, Option<String>>(13)?,
                        row.get::<_, Option<String>>(14)?,
                        row.get::<_, Option<String>>(15)?,
                    ],
                    [row.get::<_, i64>(8)?, row.get::<_, i64>(16)?],
                    row.get::<_, Option<i64>>(17)?,
                ))
            })?;
            let mut items = Vec::new();
            for row in rows {
                let (id, [source, origin_kind, source_ref, kind, summary, state], optional, numbers, resolved_at) = row?;
                let [target, payload, dedup_key, goal_id, workflow_id, session_id, turn_id, drop_reason] = optional;
                let [bytes, created_at] = numbers;
                let payload = payload
                    .map(|text| json_column(&text, &format!("events.payload of {id}")))
                    .transpose()?;
                items.push(json!({
                    "id": id,
                    "target_workflow_id": target,
                    "source": source,
                    "origin_kind": origin_kind,
                    "source_ref": source_ref,
                    "kind": kind,
                    "summary": summary,
                    "payload": payload,
                    "bytes": bytes,
                    "dedup_key": dedup_key,
                    "goal_id": goal_id,
                    "workflow_id": workflow_id,
                    "state": state,
                    "consumed_session_id": session_id,
                    "consumed_turn_id": turn_id,
                    "drop_reason": drop_reason,
                    "created_at": created_at,
                    "resolved_at": resolved_at,
                }));
            }
            Ok::<_, StoreError>(items)
        })
        .await;
    match read {
        Ok(items) => Json(newest_page(items, limit)).into_response(),
        Err(err) => store_failed(&err),
    }
}

fn emit_tool<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { emit_call(hub, ctx, args).await })
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn text_arg(args: &Map<String, Value>, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid(format!("{key} must be a string"))),
    }
}

async fn emit_call(hub: &Arc<Hub>, ctx: &ToolCtx, mut args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    if let Some(unknown) = args.keys().find(|key| !PARAMS.contains(&key.as_str())) {
        return Err(invalid(format!("unknown parameter {unknown:?}; {TOOL} takes {PARAMS:?}")));
    }
    let kind = text_arg(&args, "kind")?.ok_or_else(|| invalid("kind is required"))?;
    let summary = text_arg(&args, "summary")?.ok_or_else(|| invalid("summary is required"))?;
    let goal_id = text_arg(&args, "goal_id")?;
    let payload = args.remove("payload");
    let bytes = event_bytes(&summary, payload.as_ref());
    let command = OrchestrationCommand::EventEmit {
        kind: kind.clone(),
        summary,
        payload,
        goal_id,
        dedup_key: None,
    };
    match apply(hub, Actor::Session(ctx.session_id.clone()), command).await.and_then(queued) {
        Ok((id, _)) => Ok(ToolOutput::text(json!({ "event_id": id }).to_string())),
        Err(err) => {
            rejected(hub, "session", &kind, bytes, &err);
            Err(ToolError::new(&err.code, err.message))
        }
    }
}
