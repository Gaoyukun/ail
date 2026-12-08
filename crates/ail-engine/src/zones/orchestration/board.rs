use std::collections::BTreeMap;

use ail_config::UNKNOWN_PROJECT;
use ail_store::ReadConn;
use rusqlite::{Connection, OptionalExtension, Params, Row, Transaction, params};
use serde_json::{Value, json};

use super::dispatch::{catalog, project_client};
use super::{EPIC, OrchestrationQuery, OrchestrationReply, Page, escalation_ratio, scope_budget};
use crate::command::{Outcome, Reply};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT, NOT_FOUND};
use crate::zones::sessions::{Launch, Opening, Owner, Refs, open_session, record};

pub const PAGE_DEFAULT: u32 = 50;
pub const PAGE_MAX: u32 = 200;
pub const PAGE_LIMIT_EXCEEDED: &str = "PAGE_LIMIT_EXCEEDED";
const GOAL_STATES: [&str; 5] = ["running", "waiting", "failed", "completed", "terminated"];
const SUMMARY_MAX_CHARS: usize = 500;
const DETAIL_MAX_BYTES: usize = 4096;
const ENVELOPE_BYTES: usize = 512;
const NARROW: &str = "cut to fit the output limit; narrow it with goal_id or project, or use detail = compact";
const GOAL_COLUMNS: &str = "g.rowid, g.id, g.kind, g.title, g.state, g.explicitly_terminated, g.pending_handoffs, \
     g.playbook_template, g.playbook_inputs, g.archived, g.created_at, g.finished_at, \
     (SELECT w.project FROM workflows w WHERE w.goal_id = g.id ORDER BY w.created_at, w.id LIMIT 1)";
const WORKFLOW_COLUMNS: &str = "id, goal_id, project, parent_workflow_id, replaces_workflow_id, replaced, role_class, \
     module_name, graph, intent, template, closing_mode, closing_state, budget_exempt, task_id, title, request, state, \
     fault_kind, fault_reason, fault_at, verified_commit, created_at, finished_at, verified";
const SESSION_COLUMNS: &str = "s.id, s.owner, s.node_id, s.role, s.harness, s.client, s.status, s.task_state, \
     s.process_alive, s.error, s.rounds, s.created_at, \
     (SELECT t.id FROM turns t WHERE t.session_id = s.id AND t.ended_at IS NULL), s.schedulable";
const GOAL_EDGES: &str = "SELECT e.from_id, e.to_id, e.kind FROM workflow_edges e JOIN workflows w ON w.id = e.to_id \
     WHERE w.goal_id = ?1 ORDER BY e.to_id, e.kind, e.from_id LIMIT 200";
const WORKFLOW_EDGES: &str = "SELECT from_id, to_id, kind FROM workflow_edges WHERE from_id = ?1 OR to_id = ?1 \
     ORDER BY to_id, kind, from_id LIMIT 200";
const COMPACT_WORKFLOW: [&str; 12] = [
    "id",
    "parent_workflow_id",
    "replaced",
    "role_class",
    "module_name",
    "graph",
    "title",
    "state",
    "verified",
    "fault",
    "closing_state",
    "task_id",
];

pub trait QueryRow {
    fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>;
}

impl QueryRow for Connection {
    fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        Connection::query_row(self, sql, params, f)
    }
}

impl QueryRow for Transaction<'_> {
    fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        Connection::query_row(self, sql, params, f)
    }
}

impl QueryRow for ReadConn<'_> {
    fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> rusqlite::Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    {
        ReadConn::query_row(self, sql, params, f)
    }
}

enum Cursor {
    Tail,
    Before(i64),
    After(i64),
}

impl Cursor {
    fn bounds(&self) -> (Option<i64>, Option<i64>, bool) {
        match *self {
            Cursor::Tail => (None, None, true),
            Cursor::Before(before) => (None, Some(before), true),
            Cursor::After(after) => (Some(after), None, false),
        }
    }
}

fn page_limit(limit: Option<u32>) -> Result<u32, EngineError> {
    let limit = limit.unwrap_or(PAGE_DEFAULT);
    if limit == 0 {
        return Err(EngineError::new(INVALID_ARGUMENT, "limit must be at least 1"));
    }
    if limit > PAGE_MAX {
        return Err(EngineError::new(PAGE_LIMIT_EXCEEDED, format!("limit {limit} exceeds {PAGE_MAX}")));
    }
    Ok(limit)
}

fn cursor(page: &Page) -> Result<(Cursor, u32), EngineError> {
    let limit = page_limit(page.limit)?;
    let cursor = match (page.tail, page.before_seq, page.after_seq) {
        (_, Some(_), Some(_)) => {
            return Err(EngineError::new(INVALID_ARGUMENT, "before_seq and after_seq exclude each other"));
        }
        (true, Some(_), None) | (true, None, Some(_)) => {
            return Err(EngineError::new(INVALID_ARGUMENT, "tail excludes before_seq and after_seq"));
        }
        (false, Some(before), None) => Cursor::Before(before),
        (false, None, Some(after)) => Cursor::After(after),
        (_, None, None) => Cursor::Tail,
    };
    Ok((cursor, limit))
}

fn order(descending: bool) -> &'static str {
    if descending { "DESC" } else { "ASC" }
}

fn fill(rows: Vec<Value>, limit: u32, max_bytes: usize, descending: bool) -> Result<Value, EngineError> {
    let limit = limit as usize;
    let mut has_more = rows.len() > limit;
    let mut items = Vec::new();
    let mut used = ENVELOPE_BYTES;
    for row in rows.into_iter().take(limit) {
        let size = row.to_string().len() + 1;
        if used + size > max_bytes {
            if items.is_empty() {
                return Err(EngineError::new(
                    PAGE_LIMIT_EXCEEDED,
                    format!("one entry takes {size} bytes, more than the {max_bytes}-byte page: {}", row["seq"]),
                ));
            }
            has_more = true;
            break;
        }
        used += size;
        items.push(row);
    }
    if descending {
        items.reverse();
    }
    Ok(json!({ "items": items, "has_more": has_more }))
}

struct GoalRow {
    seq: i64,
    id: String,
    kind: String,
    title: String,
    state: String,
    terminated: bool,
    handoffs: i64,
    template: Option<String>,
    inputs: Option<String>,
    archived: bool,
    created_at: i64,
    finished_at: Option<i64>,
    project: Option<String>,
}

fn goal_row(row: &Row<'_>) -> rusqlite::Result<GoalRow> {
    Ok(GoalRow {
        seq: row.get(0)?,
        id: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        state: row.get(4)?,
        terminated: row.get(5)?,
        handoffs: row.get(6)?,
        template: row.get(7)?,
        inputs: row.get(8)?,
        archived: row.get(9)?,
        created_at: row.get(10)?,
        finished_at: row.get(11)?,
        project: row.get(12)?,
    })
}

fn goal_rows<P: Params>(conn: &ReadConn<'_>, sql: &str, args: P) -> Result<Vec<GoalRow>, EngineError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(args, goal_row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn nodes(conn: &ReadConn<'_>, goal_id: &str) -> Result<Value, EngineError> {
    let mut statement =
        conn.prepare_cached("SELECT state, COUNT(*) FROM workflows WHERE goal_id = ?1 GROUP BY state ORDER BY state")?;
    let counts = statement
        .query_map(params![goal_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<Result<BTreeMap<String, i64>, _>>()?;
    let total: i64 = counts.values().sum();
    Ok(json!({ "total": total, "by_state": counts }))
}

fn goal_summary(conn: &ReadConn<'_>, goal: &GoalRow) -> Result<Value, EngineError> {
    Ok(json!({
        "seq": goal.seq,
        "id": goal.id,
        "kind": goal.kind,
        "title": goal.title,
        "state": goal.state,
        "project": goal.project,
        "template": goal.template,
        "explicitly_terminated": goal.terminated,
        "pending_handoffs": goal.handoffs,
        "archived": goal.archived,
        "created_at": goal.created_at,
        "finished_at": goal.finished_at,
        "nodes": nodes(conn, &goal.id)?,
    }))
}

fn goals(conn: &ReadConn<'_>, project: Option<&str>, state: Option<&str>, page: &Page) -> Result<Value, EngineError> {
    if let Some(state) = state
        && !GOAL_STATES.contains(&state)
    {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("state {state:?} is not one of {GOAL_STATES:?}"),
        ));
    }
    let (cursor, limit) = cursor(page)?;
    let (after, before, descending) = cursor.bounds();
    let sql = format!(
        "SELECT {GOAL_COLUMNS} FROM goals g WHERE (?1 IS NULL OR g.state = ?1) \
         AND (?2 IS NULL OR EXISTS (SELECT 1 FROM workflows w WHERE w.goal_id = g.id AND w.project = ?2)) \
         AND (?3 IS NULL OR g.rowid > ?3) AND (?4 IS NULL OR g.rowid < ?4) \
         ORDER BY g.rowid {} LIMIT ?5",
        order(descending)
    );
    let rows = goal_rows(conn, &sql, params![state, project, after, before, i64::from(limit) + 1])?;
    let items = rows
        .iter()
        .map(|goal| goal_summary(conn, goal))
        .collect::<Result<Vec<_>, _>>()?;
    fill(items, limit, page.max_bytes, descending)
}

fn workflow_json(row: &Row<'_>) -> rusqlite::Result<Value> {
    let fault = match row.get::<_, Option<String>>(18)? {
        Some(kind) => json!({
            "kind": kind,
            "reason": row.get::<_, Option<String>>(19)?,
            "at": row.get::<_, Option<i64>>(20)?,
        }),
        None => Value::Null,
    };
    Ok(json!({
        "id": row.get::<_, String>(0)?,
        "goal_id": row.get::<_, String>(1)?,
        "project": row.get::<_, String>(2)?,
        "parent_workflow_id": row.get::<_, Option<String>>(3)?,
        "replaces_workflow_id": row.get::<_, Option<String>>(4)?,
        "replaced": row.get::<_, bool>(5)?,
        "role_class": row.get::<_, String>(6)?,
        "module_name": row.get::<_, Option<String>>(7)?,
        "graph": row.get::<_, String>(8)?,
        "intent": row.get::<_, String>(9)?,
        "template": row.get::<_, String>(10)?,
        "closing_mode": row.get::<_, String>(11)?,
        "closing_state": row.get::<_, String>(12)?,
        "budget_exempt": row.get::<_, bool>(13)?,
        "task_id": row.get::<_, Option<String>>(14)?,
        "title": row.get::<_, String>(15)?,
        "request": row.get::<_, String>(16)?,
        "state": row.get::<_, String>(17)?,
        "fault": fault,
        "verified_commit": row.get::<_, Option<String>>(21)?,
        "created_at": row.get::<_, i64>(22)?,
        "finished_at": row.get::<_, Option<i64>>(23)?,
        "verified": row.get::<_, bool>(24)?,
    }))
}

fn workflows_where(conn: &ReadConn<'_>, column: &str, key: &str) -> Result<Vec<Value>, EngineError> {
    let sql = format!(
        "SELECT {WORKFLOW_COLUMNS} FROM workflows WHERE {column} = ?1 ORDER BY created_at, id LIMIT {PAGE_MAX}"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params![key], workflow_json)?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn node_sessions(conn: &ReadConn<'_>, workflow_id: &str) -> Result<Vec<Value>, EngineError> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM sessions s WHERE s.workflow_id = ?1 \
         ORDER BY s.created_at DESC, s.id DESC LIMIT {PAGE_MAX}"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(params![workflow_id], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "owner": row.get::<_, String>(1)?,
                "node_id": row.get::<_, Option<String>>(2)?,
                "role": row.get::<_, String>(3)?,
                "harness": row.get::<_, String>(4)?,
                "client": row.get::<_, String>(5)?,
                "status": row.get::<_, String>(6)?,
                "task_state": row.get::<_, Option<String>>(7)?,
                "process_alive": row.get::<_, bool>(8)?,
                "error": row.get::<_, Option<String>>(9)?,
                "rounds": row.get::<_, i64>(10)?,
                "created_at": row.get::<_, i64>(11)?,
                "open_turn": row.get::<_, Option<String>>(12)?,
                "schedulable": row.get::<_, bool>(13)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn edges(conn: &ReadConn<'_>, sql: &str, key: &str) -> Result<Vec<Value>, EngineError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map(params![key], |row| {
            Ok(json!({
                "from": row.get::<_, String>(0)?,
                "to": row.get::<_, String>(1)?,
                "kind": row.get::<_, String>(2)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn scope_budgets(conn: &ReadConn<'_>, goal_id: &str) -> Result<Vec<Value>, EngineError> {
    let mut statement =
        conn.prepare(&format!("SELECT module_name FROM budget_scopes WHERE goal_id = ?1 ORDER BY module_name LIMIT {PAGE_MAX}"))?;
    let modules = statement
        .query_map(params![goal_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    modules
        .iter()
        .map(|module| {
            let budget = scope_budget(conn, goal_id, (!module.is_empty()).then_some(module.as_str()))?;
            Ok(serde_json::to_value(budget).expect("a scope budget encodes"))
        })
        .collect()
}

fn goal_view(conn: &ReadConn<'_>, goal_id: &str) -> Result<Value, EngineError> {
    let goal = goal_rows(conn, &format!("SELECT {GOAL_COLUMNS} FROM goals g WHERE g.id = ?1"), params![goal_id])?
        .pop()
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no goal {goal_id}")))?;
    let inputs = goal
        .inputs
        .as_deref()
        .map(|text| {
            serde_json::from_str::<Value>(text).map_err(|e| {
                EngineError::new(INVALID_ARGUMENT, format!("goal {goal_id} keeps inputs that are not JSON: {e}"))
            })
        })
        .transpose()?;
    let mut workflows = workflows_where(conn, "goal_id", goal_id)?;
    for workflow in &mut workflows {
        let id = workflow["id"].as_str().expect("a workflow row has an id").to_string();
        workflow["sessions"] = json!(node_sessions(conn, &id)?);
    }
    let mut view = goal_summary(conn, &goal)?;
    view["inputs"] = json!(inputs);
    view["workflows"] = json!(workflows);
    view["edges"] = json!(edges(conn, GOAL_EDGES, goal_id)?);
    view["scope_budgets"] = json!(scope_budgets(conn, goal_id)?);
    if goal.kind == EPIC {
        view["escalation"] = escalation_ratio(conn, goal_id)?;
    }
    Ok(view)
}

fn workflow_view(conn: &ReadConn<'_>, workflow_id: &str) -> Result<Value, EngineError> {
    let mut view = workflows_where(conn, "id", workflow_id)?
        .pop()
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no workflow {workflow_id}")))?;
    view["sessions"] = json!(node_sessions(conn, workflow_id)?);
    view["edges"] = json!(edges(conn, WORKFLOW_EDGES, workflow_id)?);
    Ok(view)
}

fn compact(workflow: &Value) -> Value {
    Value::Object(
        COMPACT_WORKFLOW
            .iter()
            .map(|key| (key.to_string(), workflow[*key].clone()))
            .collect(),
    )
}

fn board_goal(conn: &ReadConn<'_>, goal_id: &str, full: bool, max_bytes: usize) -> Result<Value, EngineError> {
    let mut view = goal_view(conn, goal_id)?;
    if !full {
        let workflows: Vec<Value> = view["workflows"].as_array().expect("a goal view lists workflows").iter().map(compact).collect();
        view["workflows"] = json!(workflows);
        view.as_object_mut().expect("a goal view is an object").remove("inputs");
    }
    let mut truncated = false;
    while view.to_string().len() + ENVELOPE_BYTES > max_bytes {
        let popped = view["workflows"].as_array_mut().expect("workflows").pop().is_some()
            || view["edges"].as_array_mut().expect("edges").pop().is_some();
        if !popped {
            return Err(EngineError::new(
                PAGE_LIMIT_EXCEEDED,
                format!("goal {goal_id} takes more than {max_bytes} bytes without its workflows"),
            ));
        }
        truncated = true;
    }
    view["truncated"] = json!(truncated);
    if truncated {
        view["hint"] = json!(NARROW);
    }
    Ok(view)
}

fn board_goals(
    conn: &ReadConn<'_>,
    project: Option<&str>,
    include_completed: bool,
    full: bool,
    max_bytes: usize,
) -> Result<Value, EngineError> {
    let sql = format!(
        "SELECT {GOAL_COLUMNS} FROM goals g \
         WHERE (?1 IS NULL OR EXISTS (SELECT 1 FROM workflows w WHERE w.goal_id = g.id AND w.project = ?1)) \
         AND (?2 OR g.state NOT IN ('completed', 'terminated')) ORDER BY g.rowid DESC LIMIT ?3"
    );
    let rows = goal_rows(conn, &sql, params![project, include_completed, i64::from(PAGE_MAX) + 1])?;
    let mut truncated = rows.len() > PAGE_MAX as usize;
    let mut goals = Vec::new();
    let mut used = ENVELOPE_BYTES;
    for goal in rows.iter().take(PAGE_MAX as usize) {
        let mut item = goal_summary(conn, goal)?;
        if full {
            let workflows: Vec<Value> = workflows_where(conn, "goal_id", &goal.id)?.iter().map(compact).collect();
            item["workflows"] = json!(workflows);
        }
        let size = item.to_string().len() + 1;
        if used + size > max_bytes {
            truncated = true;
            break;
        }
        used += size;
        goals.push(item);
    }
    let mut view = json!({ "goals": goals, "truncated": truncated });
    if truncated {
        view["hint"] = json!(NARROW);
    }
    Ok(view)
}

struct JournalFilter<'a> {
    goal_id: Option<&'a str>,
    project: Option<&'a str>,
    about: Option<&'a str>,
    text: Option<&'a str>,
    since: Option<i64>,
    until: Option<i64>,
}

fn journal(conn: &ReadConn<'_>, filter: JournalFilter<'_>, page: &Page) -> Result<Value, EngineError> {
    let (cursor, limit) = cursor(page)?;
    let (after, before, descending) = cursor.bounds();
    let sql = format!(
        "SELECT id, at, kind, goal_id, project, workflow_id, session_id, client, summary, detail FROM journal \
         WHERE (?1 IS NULL OR goal_id = ?1) AND (?2 IS NULL OR project = ?2) \
         AND (?3 IS NULL OR goal_id = ?3 OR project = ?3) \
         AND (?4 IS NULL OR instr(kind, ?4) > 0 OR instr(summary, ?4) > 0) \
         AND (?5 IS NULL OR at >= ?5) AND (?6 IS NULL OR at < ?6) \
         AND (?7 IS NULL OR id > ?7) AND (?8 IS NULL OR id < ?8) \
         ORDER BY id {} LIMIT ?9",
        order(descending)
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(
            params![
                filter.goal_id,
                filter.project,
                filter.about,
                filter.text,
                filter.since,
                filter.until,
                after,
                before,
                i64::from(limit) + 1
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    json!({
                        "seq": row.get::<_, i64>(0)?,
                        "at": row.get::<_, i64>(1)?,
                        "kind": row.get::<_, String>(2)?,
                        "goal_id": row.get::<_, Option<String>>(3)?,
                        "project": row.get::<_, Option<String>>(4)?,
                        "workflow_id": row.get::<_, Option<String>>(5)?,
                        "session_id": row.get::<_, Option<String>>(6)?,
                        "client": row.get::<_, Option<String>>(7)?,
                        "summary": row.get::<_, String>(8)?,
                    }),
                    row.get::<_, Option<String>>(9)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let items = rows
        .into_iter()
        .map(|(id, mut item, detail)| {
            item["detail"] = match detail {
                Some(text) => serde_json::from_str(&text).map_err(|e| {
                    EngineError::new(INVALID_ARGUMENT, format!("journal entry {id} has a detail that is not JSON: {e}"))
                })?,
                None => Value::Null,
            };
            Ok(item)
        })
        .collect::<Result<Vec<_>, EngineError>>()?;
    fill(items, limit, page.max_bytes, descending)
}

fn projects(
    conn: &ReadConn<'_>,
    name: Option<&str>,
    text: Option<&str>,
    offset: i64,
    limit: Option<u32>,
    max_bytes: usize,
) -> Result<Value, EngineError> {
    if offset < 0 {
        return Err(EngineError::new(INVALID_ARGUMENT, format!("offset {offset} is negative")));
    }
    let limit = page_limit(limit)?;
    let mut statement = conn.prepare(
        "SELECT name, kind, client, remote, default_branch, meta, archived FROM projects \
         WHERE (?1 IS NULL OR name = ?1) AND (?2 IS NULL OR instr(name, ?2) > 0) ORDER BY name LIMIT ?3 OFFSET ?4",
    )?;
    let items = statement
        .query_map(params![name, text, i64::from(limit) + 1, offset], |row| {
            Ok(json!({
                "name": row.get::<_, String>(0)?,
                "kind": row.get::<_, String>(1)?,
                "client": row.get::<_, String>(2)?,
                "remote": row.get::<_, Option<String>>(3)?,
                "branch": row.get::<_, String>(4)?,
                "meta": row.get::<_, Option<String>>(5)?,
                "archived": row.get::<_, bool>(6)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut page = fill(items, limit, max_bytes, false)?;
    let shown = page["items"].as_array().expect("a page lists items").len();
    page["next_since"] = if page["has_more"] == json!(true) {
        json!(offset + i64::try_from(shown).expect("a page holds at most PAGE_MAX items"))
    } else {
        Value::Null
    };
    Ok(page)
}

pub(super) fn query(conn: &ReadConn<'_>, query: OrchestrationQuery) -> Result<Value, EngineError> {
    match query {
        OrchestrationQuery::Goals { project, state, page } => goals(conn, project.as_deref(), state.as_deref(), &page),
        OrchestrationQuery::Goal { goal_id } => goal_view(conn, &goal_id),
        OrchestrationQuery::Workflow { workflow_id } => workflow_view(conn, &workflow_id),
        OrchestrationQuery::Board {
            goal_id: Some(goal_id),
            full,
            max_bytes,
            ..
        } => board_goal(conn, &goal_id, full, max_bytes),
        OrchestrationQuery::Board {
            goal_id: None,
            project,
            include_completed,
            full,
            max_bytes,
        } => board_goals(conn, project.as_deref(), include_completed, full, max_bytes),
        OrchestrationQuery::Journal {
            goal_id,
            project,
            about,
            text,
            since,
            until,
            page,
        } => journal(
            conn,
            JournalFilter {
                goal_id: goal_id.as_deref(),
                project: project.as_deref(),
                about: about.as_deref(),
                text: text.as_deref(),
                since,
                until,
            },
            &page,
        ),
        OrchestrationQuery::Projects {
            name,
            text,
            offset,
            limit,
            max_bytes,
        } => projects(conn, name.as_deref(), text.as_deref(), offset, limit, max_bytes),
    }
}

pub(super) fn journal_append(
    ctx: &Ctx<'_>,
    summary: &str,
    detail: Option<Value>,
    goal_id: Option<&str>,
    project: Option<&str>,
) -> Result<Outcome, EngineError> {
    let summary = summary.trim();
    if summary.is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the journal summary is empty"));
    }
    let chars = summary.chars().count();
    if chars > SUMMARY_MAX_CHARS {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("the journal summary has {chars} characters, more than {SUMMARY_MAX_CHARS}"),
        ));
    }
    let detail = detail.unwrap_or(Value::Null);
    let bytes = detail.to_string().len();
    if bytes > DETAIL_MAX_BYTES {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("the journal detail takes {bytes} bytes, more than {DETAIL_MAX_BYTES}"),
        ));
    }
    if let Some(goal_id) = goal_id {
        let known: Option<i64> = ctx
            .tx
            .query_row("SELECT 1 FROM goals WHERE id = ?1", params![goal_id], |row| row.get(0))
            .optional()?;
        if known.is_none() {
            return Err(EngineError::new(NOT_FOUND, format!("no goal {goal_id}")));
        }
    }
    if let Some(project) = project {
        let known: Option<i64> = ctx
            .tx
            .query_row("SELECT 1 FROM projects WHERE name = ?1", params![project], |row| row.get(0))
            .optional()?;
        if known.is_none() {
            return Err(EngineError::new(UNKNOWN_PROJECT, format!("no project named {project}")));
        }
    }
    record(
        ctx,
        "manual",
        Refs {
            goal: goal_id,
            project,
            ..Refs::default()
        },
        summary,
        detail,
    )?;
    Ok(Outcome::reply(Reply::Orchestration(OrchestrationReply::Journaled {
        journal_id: ctx.tx.last_insert_rowid(),
    })))
}

pub(super) fn run_shortcut(ctx: &Ctx<'_>, name: &str) -> Result<Outcome, EngineError> {
    let catalog = catalog(ctx)?;
    let shortcut = catalog
        .shortcuts()
        .iter()
        .find(|shortcut| shortcut.name == name)
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no shortcut named {name:?}")))?;
    let client = project_client(ctx, &shortcut.project)?;
    let mut notes = Vec::new();
    let (session_id, effect) = open_session(
        ctx,
        &mut notes,
        Opening {
            owner: Owner::User,
            role: format!("shortcut:{name}"),
            permissions: Vec::new(),
            launch: Launch::Script {
                spec: json!({ "mode": "exit_code", "argv": shortcut.argv, "timeout_ms": shortcut.timeout_s * 1000 }),
                plugin: None,
            },
            client: client.clone(),
            project: Some(shortcut.project.clone()),
            goal_id: None,
        },
    )?;
    record(
        ctx,
        "shortcut.run",
        Refs {
            project: Some(&shortcut.project),
            session: Some(&session_id),
            client: Some(&client),
            ..Refs::default()
        },
        &format!("shortcut {name} runs in session {session_id}"),
        json!({ "argv": shortcut.argv, "timeout_s": shortcut.timeout_s }),
    )?;
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::ShortcutStarted { session_id, notes }),
        vec![effect],
    ))
}
