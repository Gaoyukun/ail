use std::sync::Arc;

use ail_engine::zones::orchestration::{OrchestrationQuery, PAGE_DEFAULT, PAGE_LIMIT_EXCEEDED, PAGE_MAX};
use ail_engine::{Actor, Engine, EngineError, INVALID_ARGUMENT, NOT_FOUND, Query as EngineQuery};
use ail_store::{HotDb, LogKind, ReadConn, ShardScope, StoreError, read_blob};
use ail_tools::{AUTHZ_DENIED, ToolCtx, ToolError, ToolOutput};
use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, ToSql, params};
use serde_json::{Map, Value, json};

use crate::hub::Hub;
use crate::zones::Tools;
use crate::zones::sessions::{json_column, session_rows};

use super::session::{session_row, store_failed, stored_json};

const OBSERVE_DETAIL: &str = "observe_detail";
const INSPECT_PARAMS: [&str; 4] = ["target", "view", "after_seq", "limit"];
const VIEWS: [&str; 4] = ["summary", "result", "events", "transcript"];
const SELF: &str = "self";
const UNSCOPED_OWNERS: [&str; 2] = ["server", "user"];
const MAX_BYTES: usize = 32 * 1024;
const ENVELOPE_BYTES: usize = 512;
const TEXT_MAX_BYTES: usize = 4096;
const WORKFLOW_RESULT: &str = "SELECT id, title, state, closing_state, task_id, fault_kind, fault_reason, fault_at, \
     verified_commit, verified FROM workflows";
const EVENT_COLUMNS: &str = "id, kind, source, origin_kind, source_ref, summary, payload, goal_id, workflow_id, \
     target_workflow_id, state, consumed_session_id, drop_reason, created_at";

#[derive(Clone, Copy)]
enum Kind {
    Goal,
    Workflow,
    Session,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Goal => "goal",
            Kind::Workflow => "workflow",
            Kind::Session => "session",
        }
    }
}

#[derive(Clone, Copy)]
struct Paging {
    after_seq: i64,
    limit: u32,
}

struct Scope {
    owner: String,
    goal: Option<String>,
}

pub(super) fn tools() -> Tools {
    vec![("inspect", inspect)]
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn engine_failed(err: EngineError) -> ToolError {
    ToolError::new(&err.code, err.message)
}

fn cut(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

async fn first_prompt(hub: &Hub, session_id: &str) -> Result<Option<String>, ToolError> {
    let id = session_id.to_string();
    hub.store()
        .read_log(
            LogKind::Transcripts,
            ShardScope::Session(id.clone()),
            move |shards| {
                for shard in shards {
                    let found: Option<String> = shard
                        .conn
                        .query_row(
                            "SELECT summary FROM chat_blocks \
                             WHERE session_id = ?1 AND kind = 'user_message' ORDER BY seq LIMIT 1",
                            params![id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if found.is_some() {
                        return Ok(found);
                    }
                }
                Ok::<_, StoreError>(None)
            },
        )
        .await
        .map_err(store_failed)
}

async fn self_summary(hub: &Hub, ctx: &ToolCtx) -> Result<String, ToolError> {
    let row = session_row(hub, &ctx.session_id).await?;
    let summary = json!({
        "session_id": ctx.session_id,
        "owner": row.owner,
        "role": row.role,
        "permissions": stored_json::<Value>(&ctx.session_id, "permissions", &row.permissions)?,
        "machine_set": ctx.machine_set.machines(),
        "harness": row.harness,
        "client": row.client,
        "project": row.project,
        "cwd": row.cwd,
        "status": row.status,
        "first_prompt": first_prompt(hub, &ctx.session_id).await?,
    });
    Ok(serde_json::to_string_pretty(&summary).expect("the summary encodes"))
}

fn int_arg(args: &Map<String, Value>, key: &str) -> Result<Option<i64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| invalid(format!("{key} must be an integer, not {value}"))),
    }
}

fn paging(args: &Map<String, Value>, view: &str) -> Result<Option<Paging>, ToolError> {
    let (after_seq, limit) = (int_arg(args, "after_seq")?, int_arg(args, "limit")?);
    if !matches!(view, "events" | "transcript") {
        return match (after_seq, limit) {
            (None, None) => Ok(None),
            _ => Err(invalid(format!(
                "after_seq and limit page the events and transcript views, not {view}"
            ))),
        };
    }
    let after_seq = after_seq.unwrap_or(0);
    if after_seq < 0 {
        return Err(invalid(format!("after_seq {after_seq} is negative")));
    }
    let limit = limit.unwrap_or(i64::from(PAGE_DEFAULT));
    if limit < 1 {
        return Err(invalid(format!("limit must be at least 1, not {limit}")));
    }
    if limit > i64::from(PAGE_MAX) {
        return Err(ToolError::new(
            PAGE_LIMIT_EXCEEDED,
            format!("limit {limit} exceeds {PAGE_MAX}"),
        ));
    }
    let limit = u32::try_from(limit).expect("a limit within PAGE_MAX fits in u32");
    Ok(Some(Paging { after_seq, limit }))
}

fn scope_of(conn: &ReadConn<'_>, session_id: &str) -> Result<Scope, StoreError> {
    let mut id = session_id.to_string();
    loop {
        let (owner, goal, parent): (String, Option<String>, Option<String>) = conn.query_row(
            "SELECT s.owner, COALESCE(s.goal_id, w.goal_id), s.parent_session_id FROM sessions s \
             LEFT JOIN workflows w ON w.id = s.workflow_id WHERE s.id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        match parent {
            Some(parent) if owner == "session" => id = parent,
            _ => return Ok(Scope { owner, goal }),
        }
    }
}

fn target_of(conn: &ReadConn<'_>, id: &str) -> Result<Option<(Kind, Option<String>)>, StoreError> {
    let goal = conn
        .query_row("SELECT id FROM goals WHERE id = ?1", params![id], |row| row.get::<_, String>(0))
        .optional()?;
    if let Some(goal) = goal {
        return Ok(Some((Kind::Goal, Some(goal))));
    }
    let workflow = conn
        .query_row("SELECT goal_id FROM workflows WHERE id = ?1", params![id], |row| row.get::<_, String>(0))
        .optional()?;
    if let Some(goal) = workflow {
        return Ok(Some((Kind::Workflow, Some(goal))));
    }
    let session = conn
        .query_row(
            "SELECT COALESCE(s.goal_id, w.goal_id) FROM sessions s LEFT JOIN workflows w ON w.id = s.workflow_id \
             WHERE s.id = ?1",
            params![id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(session.map(|goal| (Kind::Session, goal)))
}

async fn resolve(hub: &Hub, caller: &str, target: &str) -> Result<Kind, ToolError> {
    let (caller, target) = (caller.to_string(), target.to_string());
    hub.store()
        .read(HotDb::Desk, move |conn| {
            let scope = scope_of(conn, &caller)?;
            let Some((kind, goal)) = target_of(conn, &target)? else {
                return Ok(Err(ToolError::new(
                    NOT_FOUND,
                    format!("no goal, workflow or session {target:?}"),
                )));
            };
            if UNSCOPED_OWNERS.contains(&scope.owner.as_str()) || (scope.goal.is_some() && goal == scope.goal) {
                return Ok(Ok(kind));
            }
            let within = scope.goal.as_deref().unwrap_or("none");
            Ok::<_, StoreError>(Err(ToolError::new(
                AUTHZ_DENIED,
                format!(
                    "{} {target} lies outside goal {within}; a session owned by a workflow, or called from one, \
                     inspects only its own goal",
                    kind.name()
                ),
            )))
        })
        .await
        .map_err(store_failed)?
}

async fn engine_view(hub: &Hub, caller: &str, query: OrchestrationQuery) -> Result<Value, ToolError> {
    let actor = Actor::Session(caller.to_string());
    hub.store()
        .read(HotDb::Desk, move |conn| Engine::query(conn, actor, EngineQuery::Orchestration(query)))
        .await
        .map_err(engine_failed)
}

fn fit(mut view: Value, lists: &[&str]) -> Result<Value, ToolError> {
    let mut truncated = false;
    while view.to_string().len() + ENVELOPE_BYTES > MAX_BYTES {
        let popped = lists
            .iter()
            .any(|key| view[*key].as_array_mut().is_some_and(|items| items.pop().is_some()));
        if !popped {
            return Err(ToolError::new(
                PAGE_LIMIT_EXCEEDED,
                format!("the view takes more than {MAX_BYTES} bytes"),
            ));
        }
        truncated = true;
    }
    if truncated {
        view["truncated"] = json!(true);
    }
    Ok(view)
}

fn clip(view: &mut Value, key: &str) {
    let clipped = view[key]
        .as_str()
        .filter(|text| text.len() > TEXT_MAX_BYTES)
        .map(|text| cut(text, TEXT_MAX_BYTES).to_string());
    if let Some(text) = clipped {
        view[key] = json!(text);
        view[format!("{key}_clipped").as_str()] = json!(true);
    }
}

async fn summary(hub: &Hub, caller: &str, kind: Kind, id: &str) -> Result<Value, ToolError> {
    let key = id.to_string();
    let view = match kind {
        Kind::Goal => {
            let query = OrchestrationQuery::Board {
                goal_id: Some(key),
                project: None,
                include_completed: true,
                full: false,
                max_bytes: MAX_BYTES,
            };
            engine_view(hub, caller, query).await?
        }
        Kind::Workflow => {
            let mut view = engine_view(hub, caller, OrchestrationQuery::Workflow { workflow_id: key }).await?;
            clip(&mut view, "request");
            fit(view, &["sessions", "edges"])?
        }
        Kind::Session => hub
            .store()
            .read(HotDb::Desk, move |conn| {
                session_rows(conn, "WHERE s.id = ?1", &[&key as &dyn ToSql], 1)
            })
            .await
            .map_err(store_failed)?
            .pop()
            .ok_or_else(|| ToolError::new(NOT_FOUND, format!("no session {id}")))?,
    };
    Ok(json!({ "kind": kind.name(), "summary": view }))
}

fn latest_report(conn: &ReadConn<'_>, column: &str, id: &str) -> Result<Value, StoreError> {
    let sql = format!(
        "SELECT t.report, t.session_id, t.id, t.ended_at FROM turns t JOIN sessions s ON s.id = t.session_id \
         WHERE {column} = ?1 AND t.report IS NOT NULL ORDER BY t.ended_at DESC, t.id DESC LIMIT 1"
    );
    let found = conn
        .query_row(&sql, params![id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })
        .optional()?;
    let Some((report, session_id, turn_id, at)) = found else {
        return Ok(Value::Null);
    };
    Ok(json!({
        "report": json_column(&report, &format!("turns.report of {turn_id}"))?,
        "session_id": session_id,
        "turn_id": turn_id,
        "at": at,
    }))
}

fn workflow_results(conn: &ReadConn<'_>, filter: &str, key: &str) -> Result<Vec<Value>, StoreError> {
    let sql = format!("{WORKFLOW_RESULT} WHERE {filter} = ?1 ORDER BY created_at, id LIMIT {PAGE_MAX}");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(params![key], |row| {
            let fault = match row.get::<_, Option<String>>(5)? {
                Some(kind) => json!({
                    "kind": kind,
                    "reason": row.get::<_, Option<String>>(6)?,
                    "at": row.get::<_, Option<i64>>(7)?,
                }),
                None => Value::Null,
            };
            Ok(json!({
                "workflow_id": row.get::<_, String>(0)?,
                "title": row.get::<_, String>(1)?,
                "state": row.get::<_, String>(2)?,
                "closing_state": row.get::<_, String>(3)?,
                "task_id": row.get::<_, Option<String>>(4)?,
                "fault": fault,
                "verified_commit": row.get::<_, Option<String>>(8)?,
                "verified": row.get::<_, bool>(9)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn result_of(conn: &ReadConn<'_>, kind: Kind, id: &str) -> Result<Value, StoreError> {
    match kind {
        Kind::Goal => {
            let state: String = conn.query_row("SELECT state FROM goals WHERE id = ?1", params![id], |row| row.get(0))?;
            let mut workflows = workflow_results(conn, "goal_id", id)?;
            for workflow in &mut workflows {
                let workflow_id = workflow["workflow_id"].as_str().expect("a workflow result has an id").to_string();
                let latest = latest_report(conn, "s.workflow_id", &workflow_id)?;
                workflow["report"] = json!({
                    "state": latest["report"]["state"],
                    "summary": latest["report"]["summary"],
                });
            }
            Ok(json!({ "goal_id": id, "state": state, "workflows": workflows }))
        }
        Kind::Workflow => {
            let mut result = workflow_results(conn, "id", id)?
                .pop()
                .expect("a resolved workflow has a row");
            result["latest_report"] = latest_report(conn, "s.workflow_id", id)?;
            Ok(result)
        }
        Kind::Session => {
            let mut result = conn.query_row(
                "SELECT status, task_state, error FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    Ok(json!({
                        "session_id": id,
                        "status": row.get::<_, String>(0)?,
                        "task_state": row.get::<_, Option<String>>(1)?,
                        "error": row.get::<_, Option<String>>(2)?,
                    }))
                },
            )?;
            result["latest_report"] = latest_report(conn, "t.session_id", id)?;
            Ok(result)
        }
    }
}

async fn result(hub: &Hub, kind: Kind, id: &str) -> Result<Value, ToolError> {
    let key = id.to_string();
    let view = hub
        .store()
        .read(HotDb::Desk, move |conn| result_of(conn, kind, &key))
        .await
        .map_err(store_failed)?;
    Ok(json!({ "kind": kind.name(), "result": fit(view, &["workflows"])? }))
}

fn page(rows: Vec<(i64, Value)>, limit: u32) -> Result<(Vec<Value>, Option<i64>), ToolError> {
    let limit = usize::try_from(limit).expect("a page limit fits in usize");
    let mut more = rows.len() > limit;
    let mut items = Vec::new();
    let mut last = None;
    let mut used = ENVELOPE_BYTES;
    for (seq, item) in rows.into_iter().take(limit) {
        let size = item.to_string().len() + 1;
        if used + size > MAX_BYTES {
            if items.is_empty() {
                return Err(ToolError::new(
                    PAGE_LIMIT_EXCEEDED,
                    format!("entry {seq} takes {size} bytes, more than the {MAX_BYTES}-byte page"),
                ));
            }
            more = true;
            break;
        }
        used += size;
        last = Some(seq);
        items.push(item);
    }
    Ok((items, if more { last } else { None }))
}

fn event_rows(conn: &ReadConn<'_>, kind: Kind, id: &str, paging: Paging) -> Result<Vec<(i64, Value)>, StoreError> {
    let filter = match kind {
        Kind::Goal => {
            "(goal_id = ?1 OR workflow_id IN (SELECT id FROM workflows WHERE goal_id = ?1) \
             OR target_workflow_id IN (SELECT id FROM workflows WHERE goal_id = ?1))"
        }
        Kind::Workflow => "(workflow_id = ?1 OR target_workflow_id = ?1)",
        Kind::Session => "consumed_session_id = ?1",
    };
    let sql = format!("SELECT {EVENT_COLUMNS} FROM events WHERE {filter} AND id > ?2 ORDER BY id LIMIT ?3");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(params![id, paging.after_seq, i64::from(paging.limit) + 1], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(6)?,
                json!({
                    "seq": row.get::<_, i64>(0)?,
                    "kind": row.get::<_, String>(1)?,
                    "source": row.get::<_, String>(2)?,
                    "origin_kind": row.get::<_, String>(3)?,
                    "source_ref": row.get::<_, String>(4)?,
                    "summary": row.get::<_, String>(5)?,
                    "goal_id": row.get::<_, Option<String>>(7)?,
                    "workflow_id": row.get::<_, Option<String>>(8)?,
                    "target_workflow_id": row.get::<_, Option<String>>(9)?,
                    "state": row.get::<_, String>(10)?,
                    "consumed_session_id": row.get::<_, Option<String>>(11)?,
                    "drop_reason": row.get::<_, Option<String>>(12)?,
                    "created_at": row.get::<_, i64>(13)?,
                }),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(seq, payload, mut item)| -> Result<(i64, Value), StoreError> {
            item["payload"] = match payload {
                Some(text) => json_column(&text, &format!("events.payload of {seq}"))?,
                None => Value::Null,
            };
            Ok((seq, item))
        })
        .collect()
}

async fn events(hub: &Hub, kind: Kind, id: &str, paging: Paging) -> Result<Value, ToolError> {
    let key = id.to_string();
    let rows = hub
        .store()
        .read(HotDb::Desk, move |conn| event_rows(conn, kind, &key, paging))
        .await
        .map_err(store_failed)?;
    let (items, next) = page(rows, paging.limit)?;
    Ok(json!({ "kind": kind.name(), "items": items, "next_after_seq": next }))
}

async fn latest_session(hub: &Hub, workflow_id: &str) -> Result<Option<String>, ToolError> {
    let key = workflow_id.to_string();
    hub.store()
        .read(HotDb::Desk, move |conn| {
            conn.query_row(
                "SELECT id FROM sessions WHERE workflow_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(StoreError::from)
        })
        .await
        .map_err(store_failed)
}

fn block_content(bytes: &[u8], what: &str) -> Result<(Value, bool), StoreError> {
    if bytes.len() > TEXT_MAX_BYTES {
        let text = String::from_utf8_lossy(bytes);
        return Ok((json!(cut(&text, TEXT_MAX_BYTES)), true));
    }
    let content = serde_json::from_slice(bytes).map_err(|e| StoreError::Io {
        context: what.to_string(),
        message: format!("content is not JSON: {e}"),
    })?;
    Ok((content, false))
}

async fn transcript_rows(hub: &Hub, session_id: &str, paging: Paging) -> Result<Vec<(i64, Value)>, ToolError> {
    let key = session_id.to_string();
    let fetch = i64::from(paging.limit) + 1;
    hub.store()
        .read_log(LogKind::Transcripts, ShardScope::Session(key.clone()), move |shards| {
            let mut found = Vec::new();
            for shard in shards {
                let mut statement = shard.conn.prepare(
                    "SELECT seq, turn_id, kind, origin_kind, summary, content_hash, at FROM chat_blocks \
                     WHERE session_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
                )?;
                let rows = statement.query_map(params![key, paging.after_seq, fetch], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                })?;
                for row in rows {
                    let (seq, turn_id, kind, origin_kind, summary, hash, at) = row?;
                    let what = format!("chat block {key}#{seq}");
                    let bytes = read_blob(shard.conn, &hash)?.ok_or_else(|| StoreError::Io {
                        context: what.clone(),
                        message: format!("blob {hash} is missing from shard {}", shard.seq),
                    })?;
                    let (content, clipped) = block_content(&bytes, &what)?;
                    found.push((
                        seq,
                        json!({
                            "seq": seq,
                            "turn_id": turn_id,
                            "kind": kind,
                            "origin_kind": origin_kind,
                            "summary": summary,
                            "content": content,
                            "content_clipped": clipped,
                            "at": at,
                        }),
                    ));
                }
            }
            found.sort_by_key(|(seq, _)| *seq);
            found.truncate(usize::try_from(fetch).expect("a page fits in usize"));
            Ok::<_, StoreError>(found)
        })
        .await
        .map_err(store_failed)
}

async fn transcript(hub: &Hub, kind: Kind, id: &str, paging: Paging) -> Result<Value, ToolError> {
    let session_id = match kind {
        Kind::Goal => {
            return Err(invalid(format!(
                "goal {id} has no transcript of its own; inspect one of its workflows or sessions"
            )));
        }
        Kind::Workflow => latest_session(hub, id).await?,
        Kind::Session => Some(id.to_string()),
    };
    let Some(session_id) = session_id else {
        return Ok(json!({ "kind": kind.name(), "session_id": null, "items": [], "next_after_seq": null }));
    };
    let rows = transcript_rows(hub, &session_id, paging).await?;
    let (items, next) = page(rows, paging.limit)?;
    Ok(json!({ "kind": kind.name(), "session_id": session_id, "items": items, "next_after_seq": next }))
}

async fn view_of(hub: &Hub, caller: &str, kind: Kind, id: &str, view: &str, paging: Option<Paging>) -> Result<Value, ToolError> {
    match (view, paging) {
        ("summary", _) => summary(hub, caller, kind, id).await,
        ("result", _) => result(hub, kind, id).await,
        ("events", Some(paging)) => events(hub, kind, id, paging).await,
        ("transcript", Some(paging)) => transcript(hub, kind, id, paging).await,
        (view, paging) => unreachable!("view {view} with paging {} was checked", paging.is_some()),
    }
}

fn inspect<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        if let Some(unknown) = args.keys().find(|key| !INSPECT_PARAMS.contains(&key.as_str())) {
            return Err(invalid(format!(
                "unknown parameter {unknown:?}; inspect takes {INSPECT_PARAMS:?}"
            )));
        }
        let target = match args.get("target") {
            Some(Value::String(target)) => target.as_str(),
            Some(other) => return Err(invalid(format!("target must be a string, not {other}"))),
            None => {
                return Err(invalid(
                    "target is required: self, or the id of a session, goal or workflow",
                ));
            }
        };
        let view = match args.get("view") {
            None | Some(Value::Null) => "summary",
            Some(Value::String(view)) if VIEWS.contains(&view.as_str()) => view.as_str(),
            Some(other) => return Err(invalid(format!("view must be one of {VIEWS:?}, not {other}"))),
        };
        let paging = paging(&args, view)?;
        if target == SELF && view == "summary" {
            return Ok(ToolOutput::text(self_summary(hub, ctx).await?));
        }
        let (kind, id) = if target == SELF {
            (Kind::Session, ctx.session_id.as_str())
        } else {
            if !ctx.permissions.contains(OBSERVE_DETAIL) {
                return Err(ToolError::new(
                    AUTHZ_DENIED,
                    format!("inspecting {target:?} needs the {OBSERVE_DETAIL} permission"),
                ));
            }
            (resolve(hub, &ctx.session_id, target).await?, target)
        };
        let body = view_of(hub, &ctx.session_id, kind, id, view, paging).await?.to_string();
        if body.len() > MAX_BYTES {
            return Err(ToolError::new(
                PAGE_LIMIT_EXCEEDED,
                format!("the {view} of {id} takes {} bytes, more than {MAX_BYTES}", body.len()),
            ));
        }
        Ok(ToolOutput::text(body))
    })
}
