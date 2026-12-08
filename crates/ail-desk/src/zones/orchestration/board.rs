use std::collections::BTreeMap;
use std::sync::Arc;

use ail_config::{OFFICIAL, ProjectKind};
use ail_engine::zones::orchestration::{
    OrchestrationCommand, OrchestrationQuery, OrchestrationReply, PAGE_DEFAULT, PAGE_LIMIT_EXCEEDED, PAGE_MAX, Page,
};
use ail_engine::{Actor, Command, Engine, EngineError, NOT_FOUND, Query as EngineQuery, Reply};
use ail_store::{HotDb, ReadonlyStore};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::{ControlApi, ReadApi, limit_of, over_limit};
use crate::config::Plane::{Control, Readonly};
use crate::domain::{Domain, engine_refusal};
use crate::hub::{Hub, INVALID_ARGUMENT, Refusal};
use crate::routes::{Handler, Route, route};
use crate::zones::Tools;
use crate::zones::sessions::{announce, refused};

const HTTP_PAGE_BYTES: usize = 64 * 1024;
const TOOL_MAX_BYTES: usize = 16 * 1024;
const TOOL_RESERVE_BYTES: usize = 1024;
const TOOL_DOCS: DocBudget = DocBudget {
    max_bytes: TOOL_MAX_BYTES,
    chunk: 12 * 1024,
};
const HTTP_DOCS: DocBudget = DocBudget {
    max_bytes: HTTP_PAGE_BYTES,
    chunk: 48 * 1024,
};
const BOARD_PARAMS: [&str; 4] = ["goal_id", "project", "include_completed", "detail"];
const CATALOG_PARAMS: [&str; 6] = ["kind", "name", "query", "since", "until", "limit"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalsQuery {
    project: Option<String>,
    state: Option<String>,
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalQuery {
    goal_id: Option<String>,
    project: Option<String>,
    since: Option<i64>,
    until: Option<i64>,
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocsQuery {
    name: Option<String>,
    query: Option<String>,
    since: Option<i64>,
    limit: Option<u32>,
}

#[derive(Clone, Copy)]
struct DocBudget {
    max_bytes: usize,
    chunk: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalBody {
    summary: String,
    detail: Option<Value>,
    goal_id: Option<String>,
    project: Option<String>,
}

pub(super) fn routes() -> Vec<Route> {
    use Handler::{Control as C, Read as R};
    vec![
        route("/api/goals", &[Control, Readonly], R(get(goals))),
        route("/api/goals/{id}", &[Control, Readonly], R(get(goal))),
        route("/api/workflows/{id}", &[Control, Readonly], R(get(workflow))),
        route("/api/journal", &[Control, Readonly], R(get(journal))),
        route("/api/journal", &[Control], C(post(append))),
        route("/api/docs", &[Control, Readonly], R(get(docs_page))),
        route("/api/shortcuts", &[Control], C(get(shortcuts))),
        route("/api/shortcuts/{name}/run", &[Control], C(post(run_shortcut))),
    ]
}

pub(super) fn tools() -> Tools {
    vec![("board_view", board_view), ("catalog_read", catalog_read)]
}

async fn view(store: &ReadonlyStore, actor: Actor, query: OrchestrationQuery) -> Result<Value, EngineError> {
    store
        .read(HotDb::Desk, move |conn| Engine::query(conn, actor, EngineQuery::Orchestration(query)))
        .await
}

fn answer(result: Result<Value, EngineError>) -> Response {
    match result {
        Ok(view) => Json(view).into_response(),
        Err(err) => refused(engine_refusal(err)),
    }
}

fn bad_query(rejection: QueryRejection) -> Response {
    refused(Refusal::new(400, INVALID_ARGUMENT, rejection.body_text()))
}

fn http_page(
    api: &ReadApi,
    route: &str,
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
) -> Result<Page, Response> {
    if let Some(requested) = limit
        && requested > PAGE_MAX
    {
        return Err(over_limit(&api.instance, route, requested));
    }
    Ok(Page {
        tail: tail.unwrap_or(false),
        before_seq,
        after_seq,
        limit,
        max_bytes: HTTP_PAGE_BYTES,
    })
}

async fn goals(State(api): State<Arc<ReadApi>>, parsed: Result<Query<GoalsQuery>, QueryRejection>) -> Response {
    let query = match parsed {
        Ok(Query(query)) => query,
        Err(e) => return bad_query(e),
    };
    let page = match http_page(&api, "/api/goals", query.tail, query.before_seq, query.after_seq, query.limit) {
        Ok(page) => page,
        Err(response) => return response,
    };
    let query = OrchestrationQuery::Goals {
        project: query.project,
        state: query.state,
        page,
    };
    answer(view(&api.store, Actor::Human, query).await)
}

async fn goal(State(api): State<Arc<ReadApi>>, Path(goal_id): Path<String>) -> Response {
    answer(view(&api.store, Actor::Human, OrchestrationQuery::Goal { goal_id }).await)
}

async fn workflow(State(api): State<Arc<ReadApi>>, Path(workflow_id): Path<String>) -> Response {
    answer(view(&api.store, Actor::Human, OrchestrationQuery::Workflow { workflow_id }).await)
}

async fn journal(State(api): State<Arc<ReadApi>>, parsed: Result<Query<JournalQuery>, QueryRejection>) -> Response {
    let query = match parsed {
        Ok(Query(query)) => query,
        Err(e) => return bad_query(e),
    };
    let page = match http_page(&api, "/api/journal", query.tail, query.before_seq, query.after_seq, query.limit) {
        Ok(page) => page,
        Err(response) => return response,
    };
    let query = OrchestrationQuery::Journal {
        goal_id: query.goal_id,
        project: query.project,
        about: None,
        text: None,
        since: query.since,
        until: query.until,
        page,
    };
    answer(view(&api.store, Actor::Human, query).await)
}

async fn docs_page(State(api): State<Arc<ReadApi>>, parsed: Result<Query<DocsQuery>, QueryRejection>) -> Response {
    let query = match parsed {
        Ok(Query(query)) => query,
        Err(e) => return bad_query(e),
    };
    let limit = match limit_of(&api.instance, "/api/docs", query.limit) {
        Ok(limit) => limit,
        Err(response) => return response,
    };
    match docs(&api.domain, query.name, query.query, query.since, Some(limit), HTTP_DOCS) {
        Ok(body) => Json(body).into_response(),
        Err(err) => {
            let status = if err.code == NOT_FOUND { 404 } else { 400 };
            refused(Refusal::new(status, &err.code, err.message))
        }
    }
}

async fn append(State(api): State<Arc<ControlApi>>, parsed: Result<Json<JournalBody>, JsonRejection>) -> Response {
    let body = match parsed {
        Ok(Json(body)) => body,
        Err(e) => return refused(Refusal::new(400, INVALID_ARGUMENT, e.body_text())),
    };
    let command = Command::Orchestration(OrchestrationCommand::JournalAppend {
        summary: body.summary,
        detail: body.detail,
        goal_id: body.goal_id,
        project: body.project,
    });
    let hub = &api.hub;
    let reply = hub.domain().apply_and_dispatch(hub, Actor::Human, command).await.and_then(|reply| match reply {
        Reply::Orchestration(OrchestrationReply::Journaled { journal_id }) => Ok(json!({ "journal_id": journal_id })),
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    });
    answer(reply)
}

async fn shortcuts(State(api): State<Arc<ControlApi>>) -> Response {
    let items = match api.hub.domain().catalog() {
        Some(catalog) => json!(catalog.shortcuts()),
        None => json!([]),
    };
    Json(json!({ "items": items })).into_response()
}

async fn run_shortcut(State(api): State<Arc<ControlApi>>, Path(name): Path<String>) -> Response {
    let hub = &api.hub;
    let command = Command::Orchestration(OrchestrationCommand::RunShortcut { name });
    let reply = hub.domain().apply_and_dispatch(hub, Actor::Human, command).await.and_then(|reply| match reply {
        Reply::Orchestration(OrchestrationReply::ShortcutStarted { session_id, notes }) => {
            announce(hub, &notes);
            Ok(json!({ "session_id": session_id }))
        }
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    });
    answer(reply)
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn known_params(args: &Map<String, Value>, known: &[&str], tool: &str) -> Result<(), ToolError> {
    match args.keys().find(|key| !known.contains(&key.as_str())) {
        Some(unknown) => Err(invalid(format!("unknown parameter {unknown:?}; {tool} takes {known:?}"))),
        None => Ok(()),
    }
}

fn text_arg(args: &Map<String, Value>, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(invalid(format!("{key} must be a string, not {other}"))),
    }
}

fn flag_arg(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(other) => Err(invalid(format!("{key} must be a boolean, not {other}"))),
    }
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

fn limit_arg(args: &Map<String, Value>) -> Result<Option<u32>, ToolError> {
    int_arg(args, "limit")?
        .map(|limit| u32::try_from(limit).map_err(|_| invalid(format!("limit {limit} is out of range"))))
        .transpose()
}

fn engine_failed(err: EngineError) -> ToolError {
    ToolError::new(&err.code, err.message)
}

async fn tool_view(hub: &Hub, ctx: &ToolCtx, query: OrchestrationQuery) -> Result<Value, ToolError> {
    let actor = Actor::Session(ctx.session_id.clone());
    hub.store()
        .read(HotDb::Desk, move |conn| Engine::query(conn, actor, EngineQuery::Orchestration(query)))
        .await
        .map_err(engine_failed)
}

fn board_view<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        known_params(&args, &BOARD_PARAMS, "board_view")?;
        let full = match text_arg(&args, "detail")?.as_deref() {
            None | Some("compact") => false,
            Some("full") => true,
            Some(other) => return Err(invalid(format!("detail must be compact or full, not {other:?}"))),
        };
        let query = OrchestrationQuery::Board {
            goal_id: text_arg(&args, "goal_id")?,
            project: text_arg(&args, "project")?,
            include_completed: flag_arg(&args, "include_completed")?.unwrap_or(false),
            full,
            max_bytes: TOOL_MAX_BYTES,
        };
        Ok(ToolOutput::text(tool_view(hub, ctx, query).await?.to_string()))
    })
}

fn catalog_read<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        known_params(&args, &CATALOG_PARAMS, "catalog_read")?;
        let kind = text_arg(&args, "kind")?.ok_or_else(|| invalid("kind is required: projects, docs or journal"))?;
        let name = text_arg(&args, "name")?;
        let text = text_arg(&args, "query")?;
        let since = int_arg(&args, "since")?;
        let until = int_arg(&args, "until")?;
        let limit = limit_arg(&args)?;
        let body = match kind.as_str() {
            "projects" => {
                if until.is_some() {
                    return Err(invalid("projects take no until; since is the offset of the next page"));
                }
                let query = OrchestrationQuery::Projects {
                    name,
                    text,
                    offset: since.unwrap_or(0),
                    limit,
                    max_bytes: TOOL_MAX_BYTES,
                };
                tool_view(hub, ctx, query).await?
            }
            "journal" => journal_page(hub, ctx, name, text, since, until, limit).await?,
            "docs" => {
                if until.is_some() {
                    return Err(invalid("docs take no until; since is the offset of the next page"));
                }
                docs(hub.domain(), name, text, since, limit, TOOL_DOCS)?
            }
            other => return Err(invalid(format!("kind must be projects, docs or journal, not {other:?}"))),
        };
        Ok(ToolOutput::text(body.to_string()))
    })
}

async fn journal_page(
    hub: &Hub,
    ctx: &ToolCtx,
    about: Option<String>,
    text: Option<String>,
    since: Option<i64>,
    until: Option<i64>,
    limit: Option<u32>,
) -> Result<Value, ToolError> {
    let query = OrchestrationQuery::Journal {
        goal_id: None,
        project: None,
        about,
        text,
        since,
        until,
        page: Page {
            tail: true,
            before_seq: None,
            after_seq: None,
            limit,
            max_bytes: TOOL_MAX_BYTES,
        },
    };
    let mut view = tool_view(hub, ctx, query).await?;
    if view["has_more"] == json!(true) {
        let items = view["items"].as_array_mut().expect("a journal page lists items");
        let oldest = items[0]["at"].as_i64().expect("a journal entry has at");
        if items.iter().all(|item| item["at"] == json!(oldest)) {
            return Err(ToolError::new(
                PAGE_LIMIT_EXCEEDED,
                format!("more than {} entries share at = {oldest}; raise limit to page past them", items.len()),
            ));
        }
        items.retain(|item| item["at"] != json!(oldest));
        view["next_until"] = json!(oldest + 1);
    }
    Ok(view)
}

fn doc_files(domain: &Domain) -> BTreeMap<String, Vec<u8>> {
    let mut files: BTreeMap<String, Vec<u8>> = domain
        .official()
        .files()
        .iter()
        .map(|(path, bytes)| (format!("{OFFICIAL}/{path}"), bytes.clone()))
        .collect();
    if let Some(catalog) = domain.catalog() {
        for project in catalog.projects().iter().filter(|project| project.kind == ProjectKind::Plugin) {
            for (path, bytes) in catalog.plugin_files(&project.name) {
                files.insert(format!("{}/{path}", project.name), bytes);
            }
        }
    }
    files
}

fn offset(since: Option<i64>) -> Result<usize, ToolError> {
    usize::try_from(since.unwrap_or(0)).map_err(|_| invalid(format!("since {since:?} is not a valid offset")))
}

fn docs(
    domain: &Domain,
    name: Option<String>,
    text: Option<String>,
    since: Option<i64>,
    limit: Option<u32>,
    budget: DocBudget,
) -> Result<Value, ToolError> {
    let files = doc_files(domain);
    let start = offset(since)?;
    match name {
        Some(name) => read_doc(&files, &name, start, budget),
        None => list_docs(&files, text.as_deref(), start, limit, budget),
    }
}

fn read_doc(files: &BTreeMap<String, Vec<u8>>, name: &str, start: usize, budget: DocBudget) -> Result<Value, ToolError> {
    let bytes = files
        .get(name)
        .ok_or_else(|| ToolError::new(NOT_FOUND, format!("no document {name:?}; list them with catalog_read(kind = docs)")))?;
    let text = std::str::from_utf8(bytes).map_err(|_| invalid(format!("{name} is not UTF-8 text")))?;
    if start > text.len() || !text.is_char_boundary(start) {
        return Err(invalid(format!("since {start} is not a character boundary inside {name} ({} bytes)", text.len())));
    }
    let mut chunk = budget.chunk;
    loop {
        let mut end = (start + chunk).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let body = json!({
            "name": name,
            "bytes": text.len(),
            "since": start,
            "content": &text[start..end],
            "next_since": (end < text.len()).then_some(end),
        });
        if body.to_string().len() + TOOL_RESERVE_BYTES <= budget.max_bytes {
            return Ok(body);
        }
        chunk /= 2;
    }
}

fn list_docs(
    files: &BTreeMap<String, Vec<u8>>,
    text: Option<&str>,
    start: usize,
    limit: Option<u32>,
    budget: DocBudget,
) -> Result<Value, ToolError> {
    let limit = limit.unwrap_or(PAGE_DEFAULT);
    if limit == 0 {
        return Err(invalid("limit must be at least 1"));
    }
    if limit > PAGE_MAX {
        return Err(ToolError::new(PAGE_LIMIT_EXCEEDED, format!("limit {limit} exceeds {PAGE_MAX}")));
    }
    let matched: Vec<(&String, &Vec<u8>)> = files
        .iter()
        .filter(|(name, bytes)| text.is_none_or(|text| name.contains(text) || String::from_utf8_lossy(bytes).contains(text)))
        .collect();
    let mut items = Vec::new();
    let mut used = TOOL_RESERVE_BYTES;
    for (name, bytes) in matched.iter().skip(start).take(limit as usize) {
        let item = json!({ "name": name, "bytes": bytes.len() });
        let size = item.to_string().len() + 1;
        if used + size > budget.max_bytes {
            break;
        }
        used += size;
        items.push(item);
    }
    let next = start + items.len();
    Ok(json!({
        "items": items,
        "next_since": (next < matched.len()).then_some(next),
    }))
}
