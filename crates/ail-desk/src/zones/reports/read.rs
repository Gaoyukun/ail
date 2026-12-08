use std::sync::Arc;

use ail_store::{HotDb, ReadConn, StoreError};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Stored, page_path, serve, share_url};
use crate::api::{PAGE_LIMIT_EXCEEDED, ReadApi, SeqCursor, error, limit_of};
use crate::hub::INVALID_ARGUMENT;
use crate::zones::sessions::{json_column, not_found, store_failed};

const PAGE_BYTES: usize = 64 * 1024;

const WAITING: &str = "EXISTS (SELECT 1 FROM report_versions v WHERE v.report_id = r.id AND v.state = 'waiting')";

const KINDS: [(&str, &str); 2] = [("review", "R"), ("presentation", "P")];

fn head_sql(rest: &str) -> String {
    format!(
        "SELECT r.id, r.kind, r.workflow_id, r.session_id, w.goal_id, w.title, {WAITING}, r.rowid, \
         (SELECT count(*) FROM report_versions v WHERE v.report_id = r.id) \
         FROM reports r LEFT JOIN workflows w ON w.id = r.workflow_id {rest}"
    )
}

const VERSION_COLUMNS: &str = "v.version, v.title, v.pushed_by_session, s.role, v.state, v.answer, v.withdrawn_reason, \
     v.feedback, v.share_token, v.entry, v.question IS NOT NULL, v.created_at, v.resolved_at";

fn kind(code: &str) -> &'static str {
    match code {
        "R" => "review",
        _ => "presentation",
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PageQuery {
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    tail: Option<bool>,
    before_seq: Option<i64>,
    after_seq: Option<i64>,
    limit: Option<u32>,
    workflow_id: Option<String>,
    goal_id: Option<String>,
    session_id: Option<String>,
    kind: Option<String>,
    waiting: Option<bool>,
}

#[derive(Clone, Copy)]
struct Window {
    after: i64,
    before: i64,
    descending: bool,
    limit: u32,
}

impl Window {
    fn of(
        instance: &str,
        route: &str,
        (tail, before_seq, after_seq, limit): (Option<bool>, Option<i64>, Option<i64>, Option<u32>),
    ) -> Result<Window, Response> {
        let limit = limit_of(instance, route, limit)?;
        let (after, before, descending) = SeqCursor::parse(tail, before_seq, after_seq)?.bounds();
        Ok(Window {
            after,
            before,
            descending,
            limit,
        })
    }

    fn latest() -> Window {
        Window {
            after: i64::MIN,
            before: i64::MAX,
            descending: true,
            limit: 1,
        }
    }

    fn order(self) -> &'static str {
        if self.descending { "DESC" } else { "ASC" }
    }

    fn rows(self) -> i64 {
        i64::from(self.limit) + 1
    }

    fn fill(self, rows: Vec<Value>, envelope: usize, name: impl Fn(&Value) -> String) -> Result<(Vec<Value>, bool), Response> {
        let mut has_more = rows.len() > self.limit as usize;
        let mut used = envelope;
        let mut items = Vec::new();
        for row in rows.into_iter().take(self.limit as usize) {
            let size = row.to_string().len() + 1;
            if used + size > PAGE_BYTES {
                if items.is_empty() {
                    return Err(error(
                        StatusCode::BAD_REQUEST,
                        PAGE_LIMIT_EXCEEDED,
                        format!("{} takes {size} bytes, more than the {PAGE_BYTES}-byte page", name(&row)),
                    ));
                }
                has_more = true;
                break;
            }
            used += size;
            items.push(row);
        }
        if self.descending {
            items.reverse();
        }
        Ok((items, has_more))
    }
}

struct Head {
    id: String,
    kind: String,
    workflow_id: Option<String>,
    session_id: Option<String>,
    goal_id: Option<String>,
    workflow_title: Option<String>,
    waiting: bool,
    seq: i64,
    version_count: i64,
}

impl Head {
    fn of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Head> {
        Ok(Head {
            id: row.get(0)?,
            kind: row.get(1)?,
            workflow_id: row.get(2)?,
            session_id: row.get(3)?,
            goal_id: row.get(4)?,
            workflow_title: row.get(5)?,
            waiting: row.get(6)?,
            seq: row.get(7)?,
            version_count: row.get(8)?,
        })
    }

    fn json(&self) -> Value {
        let name = self
            .workflow_title
            .clone()
            .or_else(|| self.session_id.clone())
            .unwrap_or_else(|| self.id.clone());
        json!({
            "seq": self.seq,
            "id": self.id,
            "kind": kind(&self.kind),
            "workflow_id": self.workflow_id,
            "session_id": self.session_id,
            "goal_id": self.goal_id,
            "name": name,
            "waiting": self.waiting,
            "version_count": self.version_count,
        })
    }
}

type Access<'a> = &'a dyn Fn(&str) -> Option<String>;

fn versions(
    conn: &ReadConn<'_>,
    report_id: &str,
    window: Window,
    access: Option<Access<'_>>,
) -> Result<Vec<Value>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT {VERSION_COLUMNS} FROM report_versions v LEFT JOIN sessions s ON s.id = v.pushed_by_session \
         WHERE v.report_id = ?1 AND v.version > ?2 AND v.version < ?3 ORDER BY v.version {} LIMIT ?4",
        window.order()
    ))?;
    let rows = statement.query_map(params![report_id, window.after, window.before, window.rows()], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            [
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ],
            row.get::<_, bool>(10)?,
            row.get::<_, i64>(11)?,
            row.get::<_, Option<i64>>(12)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (version, title, texts, question, at, resolved_at) = row?;
        let [session, role, state, answer, withdrawn_reason, feedback, token, entry] = texts;
        let mut item = json!({
            "version": version,
            "title": title,
            "session": session,
            "role": role,
            "state": state,
            "at": at,
        });
        if let Some(access) = access {
            let feedback = feedback
                .map(|text| json_column(&text, &format!("report_versions.feedback of {report_id} v{version}")))
                .transpose()?
                .unwrap_or_else(|| json!([]));
            let entry = entry.unwrap_or_else(|| super::QUESTION_ENTRY.to_string());
            let extra = json!({
                "answer": answer,
                "withdrawn_reason": withdrawn_reason,
                "resolved_at": resolved_at,
                "feedback": feedback,
                "entry": entry,
                "page": page_path(report_id, version, &entry),
                "question": question,
                "share": {
                    "shared": token.is_some(),
                    "url": token.as_deref().and_then(access),
                },
            });
            if let (Value::Object(item), Value::Object(extra)) = (&mut item, extra) {
                item.extend(extra);
            }
        }
        items.push(item);
    }
    Ok(items)
}

pub(super) async fn list(State(api): State<Arc<ReadApi>>, query: Result<Query<ListQuery>, QueryRejection>) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let page = (query.tail, query.before_seq, query.after_seq, query.limit);
    let window = match Window::of(&api.instance, "GET /api/reports", page) {
        Ok(window) => window,
        Err(response) => return response,
    };
    let kind_code = match query.kind.as_deref() {
        None => None,
        Some(name) => match KINDS.iter().find(|(known, _)| *known == name) {
            Some((_, code)) => Some(*code),
            None => {
                let known: Vec<&str> = KINDS.iter().map(|(known, _)| *known).collect();
                let message = format!("kind {name:?} is not one of {known:?}");
                return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, message);
            }
        },
    };
    let listed = api
        .store
        .read(HotDb::Desk, move |conn| {
            let mut statement = conn.prepare(&head_sql(&format!(
                "WHERE r.rowid > ?1 AND r.rowid < ?2 AND (?4 IS NULL OR r.workflow_id = ?4) \
                 AND (?5 IS NULL OR w.goal_id = ?5) AND (?6 IS NULL OR r.session_id = ?6) \
                 AND (?7 IS NULL OR r.kind = ?7) AND (?8 IS NULL OR {WAITING} = ?8) \
                 ORDER BY r.rowid {} LIMIT ?3",
                window.order()
            )))?;
            let heads = statement
                .query_map(
                    params![
                        window.after,
                        window.before,
                        window.rows(),
                        query.workflow_id,
                        query.goal_id,
                        query.session_id,
                        kind_code,
                        query.waiting
                    ],
                    Head::of,
                )?
                .collect::<rusqlite::Result<Vec<Head>>>()?;
            let mut items = Vec::new();
            for head in heads {
                let latest = versions(conn, &head.id, Window::latest(), None)?.into_iter().next();
                let mut item = head.json();
                item["latest"] = latest.unwrap_or(Value::Null);
                items.push(item);
            }
            Ok::<_, StoreError>(items)
        })
        .await;
    let items = match listed {
        Ok(items) => items,
        Err(err) => return store_failed(&err),
    };
    let envelope = json!({ "items": [], "has_more": false }).to_string().len();
    match window.fill(items, envelope, |item| format!("report {}", item["id"])) {
        Ok((items, has_more)) => Json(json!({ "items": items, "has_more": has_more })).into_response(),
        Err(response) => response,
    }
}

pub(super) async fn detail(
    State(api): State<Arc<ReadApi>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    let page = (query.tail, query.before_seq, query.after_seq, query.limit);
    let window = match Window::of(&api.instance, "GET /api/reports/{id}", page) {
        Ok(window) => window,
        Err(response) => return response,
    };
    let planes = api.planes.clone();
    let found = api
        .store
        .read(HotDb::Desk, move |conn| {
            let head = conn.query_row(&head_sql("WHERE r.id = ?1"), params![id], Head::of).optional()?;
            let Some(head) = head else {
                return Ok::<_, StoreError>(Err(id));
            };
            let access = |token: &str| share_url(&planes, &headers, token);
            let versions = versions(conn, &head.id, window, Some(&access))?;
            Ok(Ok((head, versions)))
        })
        .await;
    let (head, versions) = match found {
        Ok(Ok(found)) => found,
        Ok(Err(id)) => return not_found(format!("no report {id}")),
        Err(err) => return store_failed(&err),
    };
    let mut report = head.json();
    report["versions"] = json!([]);
    report["has_more"] = json!(false);
    let envelope = report.to_string().len();
    match window.fill(versions, envelope, |version| format!("report {} version {}", head.id, version["version"])) {
        Ok((versions, has_more)) => {
            report["versions"] = Value::Array(versions);
            report["has_more"] = json!(has_more);
            Json(report).into_response()
        }
        Err(response) => response,
    }
}

pub(super) async fn file(
    State(api): State<Arc<ReadApi>>,
    Path((id, version, path)): Path<(String, i64, String)>,
) -> Response {
    let (report_id, wanted) = (id.clone(), version);
    let found = api
        .store
        .read(HotDb::Desk, move |conn| Stored::find(conn, &report_id, wanted))
        .await;
    match found {
        Ok(Some(stored)) => serve(api.store.data_dir(), &stored, &path).await,
        Ok(None) => not_found(format!("report {id} has no version {version}")),
        Err(err) => store_failed(&err),
    }
}
