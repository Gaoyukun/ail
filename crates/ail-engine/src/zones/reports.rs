use ail_store::ReadConn;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::command::{Actor, Effect, Outcome, Reply};
use crate::engine::{Ctx, Ticked, require};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT};
use crate::zones::orchestration;
use crate::zones::sessions::{NOT_FOUND, Note, Refs, SessionRow, load_session, new_id, record, report_reply};

pub const REPORT_REVIEW_REQUIRES_LIVE_SESSION: &str = "REPORT_REVIEW_REQUIRES_LIVE_SESSION";

const LIVE: [&str; 3] = ["active", "waiting", "blocked"];
const SUPERSEDED: &str = "superseded";
const WITHDRAWN_BY_SESSION: &str = "withdrawn_by_session";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Review,
    Presentation,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Self::Review => "R",
            Self::Presentation => "P",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Carrier {
    Page { html_path: String, entry: String },
    Question(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportsCommand {
    Review { title: String, carrier: Carrier },
    Withdraw,
    Present { title: String, html_path: String, entry: String },
    Answer { report_id: String, version: i64, answer: String },
    Skip { report_id: String, version: i64, reason: Option<String> },
    Feedback { report_id: String, version: i64, text: String },
    Share { report_id: String, version: i64, token: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportsReply {
    Pushed {
        report_id: String,
        version: i64,
        dedup_hit: bool,
        notes: Vec<Note>,
    },
    Withdrawn {
        report_id: String,
        version: i64,
        notes: Vec<Note>,
    },
    Resolved {
        report_id: String,
        version: i64,
        session_id: String,
        turn_id: Option<String>,
        notes: Vec<Note>,
    },
    Shared {
        report_id: String,
        version: i64,
        token: Option<String>,
        notes: Vec<Note>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportsEffect {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportNote {
    Pushed {
        report_id: String,
        workflow_id: Option<String>,
        session_id: String,
        kind: String,
        version: i64,
        dedup_hit: bool,
    },
    Withdrawn {
        report_id: String,
        version: i64,
        reason: String,
        task_state: Option<String>,
    },
    Answered {
        report_id: String,
        version: i64,
        action: String,
        schedulable_restored: bool,
    },
    Share {
        report_id: String,
        version: i64,
        action: String,
    },
}

enum Host {
    Workflow(String),
    Session(String),
}

impl Host {
    fn column(&self) -> &'static str {
        match self {
            Self::Workflow(_) => "workflow_id",
            Self::Session(_) => "session_id",
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::Workflow(id) | Self::Session(id) => id,
        }
    }

    fn workflow(&self) -> Option<&str> {
        match self {
            Self::Workflow(id) => Some(id),
            Self::Session(_) => None,
        }
    }
}

struct Latest {
    version: i64,
    title: String,
    html_path: Option<String>,
    entry: Option<String>,
    question: Option<String>,
    state: Option<String>,
}

enum Resolution {
    Answered(String),
    Skipped(Option<String>),
}

struct Target<'a> {
    host: &'a Host,
    session_id: &'a str,
    report_id: &'a str,
    version: i64,
}

pub(crate) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: ReportsCommand) -> Result<Outcome, EngineError> {
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let reply = match command {
        ReportsCommand::Review { title, carrier } => {
            let s = pusher(ctx, &actor, "push a review report")?;
            live_review(&s)?;
            let pushed = push(ctx, &mut notes, &s, Kind::Review, &title, &carrier)?;
            settle(ctx, &mut notes, &mut effects, &host_of(ctx, &s)?, "report_pushed")?;
            pushed.reply(notes)
        }
        ReportsCommand::Withdraw => {
            let s = pusher(ctx, &actor, "withdraw a review report")?;
            live_review(&s)?;
            let host = host_of(ctx, &s)?;
            let (report_id, version) = withdraw_waiting(ctx, &mut notes, &host, WITHDRAWN_BY_SESSION)?.ok_or_else(|| {
                EngineError::new(
                    INVALID_ARGUMENT,
                    format!("session {} has no review report waiting for an answer to withdraw", s.id),
                )
            })?;
            settle(ctx, &mut notes, &mut effects, &host, "report_withdrawn")?;
            ReportsReply::Withdrawn {
                report_id,
                version,
                notes,
            }
        }
        ReportsCommand::Present { title, html_path, entry } => {
            let s = pusher(ctx, &actor, "push a presentation report")?;
            let carrier = Carrier::Page { html_path, entry };
            let pushed = push(ctx, &mut notes, &s, Kind::Presentation, &title, &carrier)?;
            pushed.reply(notes)
        }
        ReportsCommand::Answer { report_id, version, answer } => {
            require(&actor, &Actor::Human, "answer a review report")?;
            if answer.trim().is_empty() {
                return Err(EngineError::new(INVALID_ARGUMENT, "the answer is empty"));
            }
            resolve(ctx, &mut notes, &mut effects, &report_id, version, Resolution::Answered(answer))?
        }
        ReportsCommand::Skip { report_id, version, reason } => {
            require(&actor, &Actor::Human, "skip a review report")?;
            resolve(ctx, &mut notes, &mut effects, &report_id, version, Resolution::Skipped(reason))?
        }
        ReportsCommand::Feedback { report_id, version, text } => {
            require(&actor, &Actor::Human, "give feedback on a presentation report")?;
            feedback(ctx, &mut notes, &mut effects, &report_id, version, &text)?
        }
        ReportsCommand::Share { report_id, version, token } => {
            require(&actor, &Actor::Human, "share a report version")?;
            share(ctx, &mut notes, &report_id, version, token)?
        }
    };
    Ok(Outcome {
        reply: Reply::Reports(reply),
        effects,
        appends: Vec::new(),
    })
}

struct Pushed {
    report_id: String,
    version: i64,
    dedup_hit: bool,
}

impl Pushed {
    fn reply(self, notes: Vec<Note>) -> ReportsReply {
        ReportsReply::Pushed {
            report_id: self.report_id,
            version: self.version,
            dedup_hit: self.dedup_hit,
            notes,
        }
    }
}

fn pusher(ctx: &Ctx<'_>, actor: &Actor, what: &str) -> Result<SessionRow, EngineError> {
    let Actor::Session(session_id) = actor else {
        return Err(EngineError::new(AUTHZ_DENIED, format!("{actor:?} cannot {what}; only a session can")));
    };
    load_session(ctx, session_id)
}

fn live_review(s: &SessionRow) -> Result<(), EngineError> {
    match s.owner.as_str() {
        "workflow" if s.task_state.as_deref().is_some_and(|state| LIVE.contains(&state)) => Ok(()),
        "workflow" => Err(EngineError::new(
            REPORT_REVIEW_REQUIRES_LIVE_SESSION,
            format!(
                "session {} is {:?}, not the live session of workflow {:?}; only the live session pushes or withdraws its review report",
                s.id, s.task_state, s.workflow_id
            ),
        )
        .with_details(json!({ "session_id": s.id, "task_state": s.task_state }))),
        "user" => Ok(()),
        owner => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {} belongs to a {owner}; an owner = {owner} session never handles review reports", s.id),
        )),
    }
}

fn host_of(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Host, EngineError> {
    match s.owner.as_str() {
        "workflow" => s.workflow_id.clone().map(Host::Workflow).ok_or_else(|| {
            EngineError::new(INVALID_ARGUMENT, format!("workflow session {} has no workflow", s.id))
        }),
        "user" => Ok(Host::Session(s.id.clone())),
        "session" => {
            let parent: Option<String> = ctx.tx.query_row(
                "SELECT parent_session_id FROM sessions WHERE id = ?1",
                params![s.id],
                |row| row.get(0),
            )?;
            let parent = parent.ok_or_else(|| {
                EngineError::new(INVALID_ARGUMENT, format!("sub-session {} has no parent session", s.id))
            })?;
            host_of(ctx, &load_session(ctx, &parent)?)
        }
        owner => Err(EngineError::new(
            AUTHZ_DENIED,
            format!("session {} belongs to a {owner}; its reports have no workflow or free session to hang on", s.id),
        )),
    }
}

fn report_of(ctx: &Ctx<'_>, host: &Host, kind: Kind) -> Result<Option<String>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            &format!("SELECT id FROM reports WHERE {} = ?1 AND kind = ?2", host.column()),
            params![host.id(), kind.code()],
            |row| row.get(0),
        )
        .optional()?)
}

fn latest(ctx: &Ctx<'_>, report_id: &str) -> Result<Option<Latest>, EngineError> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT version, title, html_path, entry, question, state FROM report_versions \
             WHERE report_id = ?1 ORDER BY version DESC LIMIT 1",
            params![report_id],
            |row| {
                Ok(Latest {
                    version: row.get(0)?,
                    title: row.get(1)?,
                    html_path: row.get(2)?,
                    entry: row.get(3)?,
                    question: row.get(4)?,
                    state: row.get(5)?,
                })
            },
        )
        .optional()?)
}

impl Latest {
    fn same(&self, kind: Kind, title: &str, carrier: &Carrier) -> bool {
        let content = match carrier {
            Carrier::Page { html_path, entry } => {
                self.html_path.as_deref() == Some(html_path) && self.entry.as_deref() == Some(entry)
            }
            Carrier::Question(question) => self.question.as_deref() == Some(question),
        };
        let open = kind == Kind::Presentation || self.state.as_deref() == Some("waiting");
        content && open && self.title == title
    }
}

fn push(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    kind: Kind,
    title: &str,
    carrier: &Carrier,
) -> Result<Pushed, EngineError> {
    if title.trim().is_empty() || title.contains(['\r', '\n']) {
        return Err(EngineError::new(INVALID_ARGUMENT, "a report title is one non-empty line"));
    }
    if kind == Kind::Presentation && matches!(carrier, Carrier::Question(_)) {
        return Err(EngineError::new(INVALID_ARGUMENT, "a presentation report is a page, not a question"));
    }
    let host = host_of(ctx, s)?;
    let now = ctx.clock.now_ms();
    let report_id = match report_of(ctx, &host, kind)? {
        Some(id) => id,
        None => {
            let id = new_id(ctx, "reports", "r")?;
            ctx.tx.execute(
                &format!("INSERT INTO reports (id, {}, kind, created_at) VALUES (?1, ?2, ?3, ?4)", host.column()),
                params![id, host.id(), kind.code(), now],
            )?;
            id
        }
    };
    let last = latest(ctx, &report_id)?;
    if let Some(last) = last.as_ref().filter(|last| last.same(kind, title, carrier)) {
        let pushed = Pushed {
            report_id,
            version: last.version,
            dedup_hit: true,
        };
        pushed_note(ctx, notes, &host, s, kind, &pushed)?;
        return Ok(pushed);
    }
    if kind == Kind::Review {
        withdraw_waiting(ctx, notes, &host, SUPERSEDED)?;
    }
    let version = last.map_or(1, |last| last.version + 1);
    let (html_path, entry, question) = match carrier {
        Carrier::Page { html_path, entry } => (Some(html_path.as_str()), Some(entry.as_str()), None),
        Carrier::Question(question) => (None, None, Some(question.as_str())),
    };
    let state = (kind == Kind::Review).then_some("waiting");
    ctx.tx.execute(
        "INSERT INTO report_versions (report_id, version, kind, title, html_path, entry, question, pushed_by_session, state, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![report_id, version, kind.code(), title, html_path, entry, question, s.id, state, now],
    )?;
    let pushed = Pushed {
        report_id,
        version,
        dedup_hit: false,
    };
    pushed_note(ctx, notes, &host, s, kind, &pushed)?;
    Ok(pushed)
}

fn pushed_note(ctx: &Ctx<'_>, notes: &mut Vec<Note>, host: &Host, s: &SessionRow, kind: Kind, pushed: &Pushed) -> Result<(), EngineError> {
    notes.push(Note::Report(ReportNote::Pushed {
        report_id: pushed.report_id.clone(),
        workflow_id: host.workflow().map(str::to_string),
        session_id: s.id.clone(),
        kind: kind.code().to_string(),
        version: pushed.version,
        dedup_hit: pushed.dedup_hit,
    }));
    journal(
        ctx,
        "report.pushed",
        host,
        Some(&s.id),
        &format!("report {} version {} pushed", pushed.report_id, pushed.version),
        json!({
            "report_id": pushed.report_id,
            "kind": kind.code(),
            "version": pushed.version,
            "dedup_hit": pushed.dedup_hit,
        }),
    )
}

fn journal(ctx: &Ctx<'_>, kind: &str, host: &Host, session_id: Option<&str>, summary: &str, detail: Value) -> Result<(), EngineError> {
    let place: Option<(String, String)> = match host {
        Host::Workflow(workflow_id) => Some(ctx.tx.query_row(
            "SELECT goal_id, project FROM workflows WHERE id = ?1",
            params![workflow_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?),
        Host::Session(_) => None,
    };
    record(
        ctx,
        kind,
        Refs {
            goal: place.as_ref().map(|(goal, _)| goal.as_str()),
            project: place.as_ref().map(|(_, project)| project.as_str()),
            workflow: host.workflow(),
            session: session_id,
            ..Refs::default()
        },
        summary,
        detail,
    )
}

fn settle(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, host: &Host, trigger: &str) -> Result<(), EngineError> {
    match host {
        Host::Workflow(workflow_id) => orchestration::settle(ctx, notes, effects, workflow_id, trigger, None),
        Host::Session(_) => Ok(()),
    }
}

fn withdraw_waiting(ctx: &Ctx<'_>, notes: &mut Vec<Note>, host: &Host, reason: &str) -> Result<Option<(String, i64)>, EngineError> {
    let Some(report_id) = report_of(ctx, host, Kind::Review)? else {
        return Ok(None);
    };
    let waiting: Option<(i64, Option<String>)> = ctx
        .tx
        .query_row(
            "SELECT version, pushed_by_session FROM report_versions WHERE report_id = ?1 AND state = 'waiting'",
            params![report_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((version, pushed_by)) = waiting else {
        return Ok(None);
    };
    ctx.tx.execute(
        "UPDATE report_versions SET state = 'withdrawn', withdrawn_reason = ?3, resolved_at = ?4 WHERE report_id = ?1 AND version = ?2",
        params![report_id, version, reason, ctx.clock.now_ms()],
    )?;
    let task_state: Option<String> = match &pushed_by {
        Some(session_id) => ctx.tx.query_row(
            "SELECT task_state FROM sessions WHERE id = ?1",
            params![session_id],
            |row| row.get(0),
        )?,
        None => None,
    };
    notes.push(Note::Report(ReportNote::Withdrawn {
        report_id: report_id.clone(),
        version,
        reason: reason.to_string(),
        task_state: task_state.clone(),
    }));
    journal(
        ctx,
        "report.withdrawn",
        host,
        pushed_by.as_deref(),
        &format!("review report {report_id} version {version} withdrawn: {reason}"),
        json!({ "report_id": report_id, "version": version, "reason": reason, "task_state": task_state }),
    )?;
    Ok(Some((report_id, version)))
}

pub(crate) fn workflow_ended(ctx: &Ctx<'_>, notes: &mut Vec<Note>, workflow_id: &str, reason: &str) -> Result<(), EngineError> {
    withdraw_waiting(ctx, notes, &Host::Workflow(workflow_id.to_string()), reason).map(drop)
}

fn host_row(ctx: &Ctx<'_>, report_id: &str) -> Result<(Host, String), EngineError> {
    let (workflow_id, session_id, kind): (Option<String>, Option<String>, String) = ctx
        .tx
        .query_row(
            "SELECT workflow_id, session_id, kind FROM reports WHERE id = ?1",
            params![report_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("no report {report_id}")))?;
    let host = match (workflow_id, session_id) {
        (Some(workflow_id), None) => Host::Workflow(workflow_id),
        (None, Some(session_id)) => Host::Session(session_id),
        _ => {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("report {report_id} hangs on neither exactly one workflow nor one session"),
            ));
        }
    };
    Ok((host, kind))
}

fn version_session(ctx: &Ctx<'_>, report_id: &str, version: i64, column: &str) -> Result<(Option<String>, String), EngineError> {
    let (value, session_id): (Option<String>, Option<String>) = ctx
        .tx
        .query_row(
            &format!("SELECT {column}, pushed_by_session FROM report_versions WHERE report_id = ?1 AND version = ?2"),
            params![report_id, version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(NOT_FOUND, format!("report {report_id} has no version {version}")))?;
    let session_id = session_id.ok_or_else(|| {
        EngineError::new(INVALID_ARGUMENT, format!("version {version} of report {report_id} names no session that pushed it"))
    })?;
    Ok((value, session_id))
}

fn resolve(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    report_id: &str,
    version: i64,
    resolution: Resolution,
) -> Result<ReportsReply, EngineError> {
    let (host, kind) = host_row(ctx, report_id)?;
    if kind != Kind::Review.code() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("report {report_id} is a presentation report; it takes feedback, not an answer"),
        ));
    }
    let (state, session_id) = version_session(ctx, report_id, version, "state")?;
    if state.as_deref() != Some("waiting") {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("version {version} of review report {report_id} is {state:?}, not waiting for an answer"),
        ));
    }
    let (action, answer, body) = match resolution {
        Resolution::Answered(answer) => {
            let body = json!({ "text": answer, "report_id": report_id, "version": version, "action": "answered" });
            ("answered", Some(answer), body)
        }
        Resolution::Skipped(reason) => {
            let text = match &reason {
                Some(reason) => format!("report_skipped: the person skipped review report {report_id} version {version}: {reason}"),
                None => format!("report_skipped: the person skipped review report {report_id} version {version}"),
            };
            let body = json!({
                "text": text,
                "notice": "report_skipped",
                "report_id": report_id,
                "version": version,
                "action": "skipped",
                "reason": reason,
            });
            ("skipped", reason, body)
        }
    };
    ctx.tx.execute(
        "UPDATE report_versions SET state = ?3, answer = ?4, resolved_at = ?5 WHERE report_id = ?1 AND version = ?2",
        params![report_id, version, action, answer, ctx.clock.now_ms()],
    )?;
    if matches!(host, Host::Workflow(_)) {
        orchestration::review_answered(ctx, &session_id)?;
    }
    let target = Target {
        host: &host,
        session_id: &session_id,
        report_id,
        version,
    };
    deliver(ctx, notes, effects, &target, action, &body)
}

fn deliver(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    target: &Target<'_>,
    action: &str,
    body: &Value,
) -> Result<ReportsReply, EngineError> {
    let replied = report_reply(ctx, notes, effects, target.session_id, body)?;
    notes.push(Note::Report(ReportNote::Answered {
        report_id: target.report_id.to_string(),
        version: target.version,
        action: action.to_string(),
        schedulable_restored: replied.schedulable_restored,
    }));
    journal(
        ctx,
        "report.answered",
        target.host,
        Some(target.session_id),
        &format!("report {} version {} {action}", target.report_id, target.version),
        json!({
            "report_id": target.report_id,
            "version": target.version,
            "action": action,
            "schedulable_restored": replied.schedulable_restored,
            "postmortem": replied.postmortem,
        }),
    )?;
    Ok(ReportsReply::Resolved {
        report_id: target.report_id.to_string(),
        version: target.version,
        session_id: target.session_id.to_string(),
        turn_id: replied.turn_id,
        notes: std::mem::take(notes),
    })
}

fn feedback(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    report_id: &str,
    version: i64,
    text: &str,
) -> Result<ReportsReply, EngineError> {
    if text.trim().is_empty() {
        return Err(EngineError::new(INVALID_ARGUMENT, "the feedback is empty"));
    }
    let (host, kind) = host_row(ctx, report_id)?;
    if kind != Kind::Presentation.code() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("report {report_id} is a review report; answer or skip it instead of giving feedback"),
        ));
    }
    let (given, session_id) = version_session(ctx, report_id, version, "feedback")?;
    let mut list = match given {
        None => Vec::new(),
        Some(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(items)) => items,
            _ => {
                return Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("version {version} of report {report_id} keeps feedback that is not a JSON list: {text}"),
                ));
            }
        },
    };
    list.push(json!({ "text": text, "at": ctx.clock.now_ms() }));
    ctx.tx.execute(
        "UPDATE report_versions SET feedback = ?3 WHERE report_id = ?1 AND version = ?2",
        params![report_id, version, Value::Array(list).to_string()],
    )?;
    let body = json!({ "text": text, "report_id": report_id, "version": version, "action": "feedback" });
    let target = Target {
        host: &host,
        session_id: &session_id,
        report_id,
        version,
    };
    deliver(ctx, notes, effects, &target, "feedback", &body)
}

fn share(ctx: &Ctx<'_>, notes: &mut Vec<Note>, report_id: &str, version: i64, token: Option<String>) -> Result<ReportsReply, EngineError> {
    let (host, _) = host_row(ctx, report_id)?;
    let (current, session_id) = version_session(ctx, report_id, version, "share_token")?;
    let (to, action) = match (&current, token) {
        (Some(_), Some(_)) | (None, None) => (current.clone(), None),
        (None, Some(token)) => (Some(token), Some("share")),
        (Some(_), None) => (None, Some("unshare")),
    };
    if let Some(action) = action {
        ctx.tx.execute(
            "UPDATE report_versions SET share_token = ?3 WHERE report_id = ?1 AND version = ?2",
            params![report_id, version, to],
        )?;
        notes.push(Note::Report(ReportNote::Share {
            report_id: report_id.to_string(),
            version,
            action: action.to_string(),
        }));
        journal(
            ctx,
            "report.share",
            &host,
            Some(&session_id),
            &format!("report {report_id} version {version} {action}"),
            json!({ "report_id": report_id, "version": version, "action": action }),
        )?;
    }
    Ok(ReportsReply::Shared {
        report_id: report_id.to_string(),
        version,
        token: to,
        notes: std::mem::take(notes),
    })
}

pub(crate) fn push_review(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    session_id: &str,
    title: &str,
    question: &Value,
) -> Result<(), EngineError> {
    let s = load_session(ctx, session_id)?;
    push(ctx, notes, &s, Kind::Review, title, &Carrier::Question(question.to_string())).map(drop)
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}
