use ail_config::valid_name;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::engine::Ctx;
use crate::error::EngineError;
use crate::zones::orchestration::{self, At, Move};
use crate::zones::worktree;

use super::row::{SessionRow, record, refs};
use super::task_state::ReportState;
use super::{CONFLICTING_REPORT_STATE, INVALID_REPORT, Note, PLAYBOOK_TOPOLOGY_FROZEN, WAITING_WITHOUT_REVIEW_REPORT};

const REPORT_KEYS: [&str; 8] = [
    "state",
    "summary",
    "verdict",
    "reason",
    "next",
    "wake_after_s",
    "task_id",
    "blocking_count",
];

const STATES: [&str; 4] = ["done", "blocked", "progress", "waiting"];
const GIT_ARCHIVE: &str = "git_archive";
pub const WAKE_AFTER_MAX_S: u64 = 1800;
pub const IDLE_WAKE_TURNS_MAX: i64 = 2;
pub const WAKE_REPORTS_MAX: i64 = 8;

pub(super) struct Guard {
    pub(super) rule: &'static str,
    pub(super) count: i64,
}

pub(super) struct Counted {
    pub(super) verdict: Verdict,
    pub(super) wake: bool,
    pub(super) guard: Option<Guard>,
}

pub(super) enum Verdict {
    Done(Move, Option<String>),
    Blocked(String),
    Progress { wake_at: Option<i64> },
    Waiting,
}

impl Verdict {
    pub(super) fn state(&self) -> ReportState {
        match self {
            Self::Done(step, _) if step.holds_the_node() => ReportState::Waiting,
            Self::Done(..) => ReportState::Done,
            Self::Blocked(_) => ReportState::Blocked,
            Self::Progress { .. } => ReportState::Progress,
            Self::Waiting => ReportState::Waiting,
        }
    }
}

pub(super) fn at(s: &SessionRow) -> At<'_> {
    At {
        workflow_id: s.workflow_id.as_deref().expect("a workflow session has a workflow"),
        node_id: s.node_id.as_deref().expect("a workflow session has a node"),
        session_id: &s.id,
        rounds: s.rounds,
    }
}

pub(super) fn check_report(ctx: &Ctx<'_>, s: &SessionRow, report: Option<&Value>) -> Result<Verdict, EngineError> {
    let invalid = |message: String| EngineError::new(INVALID_REPORT, message);
    let Some(Value::Object(report)) = report else {
        return Err(invalid("the turn ended without an ail-report object".to_string()));
    };
    if let Some(key) = report.keys().find(|key| !REPORT_KEYS.contains(&key.as_str())) {
        return Err(invalid(format!("the ail-report has an unknown key {key:?}")));
    }
    let text = |key: &str| report.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    let Some(state) = report.get("state").and_then(Value::as_str) else {
        return Err(invalid("the ail-report needs state".to_string()));
    };
    if !STATES.contains(&state) {
        return Err(invalid(format!("state {state:?} is not done, blocked, progress or waiting")));
    }
    let Some(summary) = text("summary") else {
        return Err(invalid("the ail-report needs a non-empty summary".to_string()));
    };
    let kind: String = ctx.tx.query_row(
        "SELECT kind FROM goals WHERE id = ?1",
        params![s.goal_id],
        |row| row.get(0),
    )?;
    if report.contains_key("next") && kind == orchestration::PLAYBOOK {
        return Err(EngineError::new(
            PLAYBOOK_TOPOLOGY_FROZEN,
            "a Playbook node cannot ask for a next step",
        ));
    }
    let next = match report.get("next") {
        None => None,
        Some(Value::String(next)) if !next.trim().is_empty() => Some(next.clone()),
        Some(_) => return Err(invalid("next is not a non-empty string".to_string())),
    };
    if next.is_some() && state != "done" {
        return Err(invalid(format!("next goes only with state done, not {state:?}")));
    }
    if next.is_some() && kind != orchestration::STORY {
        return Err(invalid(format!("only a Story hands off with next; this goal is an {kind}")));
    }
    if let Some(next) = &next {
        orchestration::fits_event("next", next).map_err(invalid)?;
    }
    let raw_verdict = match report.get("verdict") {
        None => None,
        Some(Value::String(verdict)) if state == "done" => Some(verdict.as_str()),
        Some(Value::String(_)) => return Err(invalid(format!("verdict goes only with state done, not {state:?}"))),
        Some(other) => return Err(invalid(format!("verdict {other} is not a string"))),
    };
    let blocking_count = match report.get("blocking_count") {
        None => None,
        Some(_) if raw_verdict.is_none() => {
            return Err(invalid("blocking_count goes only with a review verdict on state done".to_string()));
        }
        Some(Value::Number(num)) => match num.as_u64() {
            Some(count) => Some(count),
            None => return Err(invalid(format!("blocking_count {num} is not a non-negative whole number"))),
        },
        Some(other) => return Err(invalid(format!("blocking_count {other} is not a non-negative whole number"))),
    };
    let auto_pass = raw_verdict == Some("revise") && blocking_count == Some(0);
    let verdict = if auto_pass { Some("pass") } else { raw_verdict };
    let wake_at = wake_after(ctx.clock.now_ms(), state, report.get("wake_after_s"))?;
    let review = review_waiting(ctx, s)?;
    if let Some(review) = review.as_deref().filter(|_| state != "waiting") {
        return Err(EngineError::new(
            CONFLICTING_REPORT_STATE,
            format!(
                "the report says {state}, but review report {review} of workflow {:?} still waits for an answer; report waiting or withdraw it first",
                s.workflow_id
            ),
        ));
    }
    match state {
        "done" => {
            if next.is_none() && raw_verdict.is_none() && orchestration::orchestrator_fast_hold(ctx, &at(s))? {
                record(
                    ctx,
                    "workflow.orchestrator_fast_hold",
                    refs(s),
                    &format!(
                        "orchestrator session {} fast-held without re-entering review because all open children are already verified",
                        s.id
                    ),
                    json!({ "summary": summary }),
                )?;
                return Ok(Verdict::Progress { wake_at: None });
            }
            let step = orchestration::check_done(ctx, &at(s), verdict, text("reason"), summary)?;
            if next.is_some() && !matches!(step, Move::Exit { .. }) {
                return Err(invalid(
                    "next goes only with the report that finishes the chain; this one moves on inside it".to_string(),
                ));
            }
            if auto_pass {
                record(
                    ctx,
                    "workflow.review_auto_passed",
                    refs(s),
                    &format!("review session {} auto-passed revise report with zero blocking items", s.id),
                    json!({ "blocking_count": blocking_count, "reason": text("reason") }),
                )?;
            }
            Ok(Verdict::Done(step, next))
        }
        "blocked" => {
            let reason = text("reason").ok_or_else(|| invalid("a blocked report needs a reason".to_string()))?;
            orchestration::fits_event("the blocked reason", reason).map_err(invalid)?;
            Ok(Verdict::Blocked(reason.to_string()))
        }
        "waiting" if review.is_some() || reply_queued(ctx, s)? => Ok(Verdict::Waiting),
        "waiting" => Err(EngineError::new(
            WAITING_WITHOUT_REVIEW_REPORT,
            format!("the report says waiting, but workflow {:?} has no review report waiting for an answer", s.workflow_id),
        )),
        _ if wake_at.is_some() => Ok(Verdict::Progress { wake_at }),
        _ if orchestration::session_async(ctx.tx, &s.id)?.is_some() || orchestration::dispatches(ctx, &s.id)? => {
            Ok(Verdict::Progress { wake_at: None })
        }
        _ => Err(invalid("a progress report needs a pending wait, and this session has none".to_string())),
    }
}

fn review_waiting(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<String>, EngineError> {
    Ok(ctx
        .tx
        .prepare(
            "SELECT r.id FROM reports r JOIN report_versions v ON v.report_id = r.id \
             WHERE r.workflow_id = ?1 AND r.kind = 'R' AND v.state = 'waiting' ORDER BY r.id LIMIT 1",
        )?
        .query_map(params![s.workflow_id], |row| row.get::<_, String>(0))?
        .next()
        .transpose()?)
}

fn reply_queued(ctx: &Ctx<'_>, s: &SessionRow) -> Result<bool, EngineError> {
    Ok(ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM session_inbox WHERE session_id = ?1 AND kind = 'report_reply')",
        params![s.id],
        |row| row.get(0),
    )?)
}

pub(super) fn wake_after(now: i64, state: &str, value: Option<&Value>) -> Result<Option<i64>, EngineError> {
    let invalid = |message: String| EngineError::new(INVALID_REPORT, message);
    let Some(value) = value else {
        return Ok(None);
    };
    match (state, value.as_u64()) {
        ("progress", Some(seconds)) if seconds > WAKE_AFTER_MAX_S => Err(invalid(format!(
            "wake_after_s {seconds} is over the limit of {WAKE_AFTER_MAX_S}; report again within it"
        ))),
        ("progress", Some(seconds)) if seconds > 0 => wake_time(now, seconds)
            .map(Some)
            .ok_or_else(|| invalid(format!("wake_after_s {seconds} reaches past the end of time"))),
        ("progress", _) => Err(invalid(format!("wake_after_s {value} is not a positive whole number of seconds"))),
        (other, _) => Err(invalid(format!("wake_after_s goes only with state progress, not {other:?}"))),
    }
}

pub(super) fn stall_guard(ctx: &Ctx<'_>, s: &SessionRow, verdict: Verdict) -> Result<Counted, EngineError> {
    let Verdict::Progress { wake_at } = verdict else {
        return Ok(Counted { verdict, wake: false, guard: None });
    };
    let wake = wake_at.is_some();
    let (idle, wakes): (i64, i64) = ctx.tx.query_row(
        "SELECT idle_wake_turns, wake_reports FROM sessions WHERE id = ?1",
        params![s.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let wakes = wakes + i64::from(wake);
    let guard = if wake && wakes > WAKE_REPORTS_MAX {
        Some(Guard { rule: "wake_reports", count: wakes })
    } else if idle >= IDLE_WAKE_TURNS_MAX {
        Some(Guard { rule: "idle_wake_turns", count: idle })
    } else {
        None
    };
    let verdict = match &guard {
        Some(Guard { rule: "wake_reports", count }) => Verdict::Blocked(format!(
            "stall guard: this session reported progress with wake_after_s {count} times, over the limit of {WAKE_REPORTS_MAX}; it needs someone to look"
        )),
        Some(Guard { count, .. }) => Verdict::Blocked(format!(
            "stall guard: {count} turns in a row started by a wake made no tool call and still reported progress"
        )),
        None => Verdict::Progress { wake_at },
    };
    Ok(Counted { verdict, wake, guard })
}

pub(super) fn task_binding(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    s: &SessionRow,
    report: Option<&Value>,
    verdict: &Verdict,
) -> Result<Option<String>, EngineError> {
    let workflow_id = s.workflow_id.as_deref().expect("a workflow session has a workflow");
    let (project, bound, closing_mode): (String, Option<String>, String) = ctx.tx.query_row(
        "SELECT project, task_id, closing_mode FROM workflows WHERE id = ?1",
        params![workflow_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if closing_mode != GIT_ARCHIVE {
        return Ok(None);
    }
    let reported = match report.and_then(|report| report.get("task_id")) {
        None => None,
        Some(Value::String(task_id)) => Some(task_id.as_str()),
        Some(other) => {
            return Err(EngineError::new(INVALID_REPORT, format!("task_id {other} is not a string")));
        }
    };
    let mut refuse = |task_id: &str, message: String| -> Result<Option<String>, EngineError> {
        notes.push(Note::TaskBindRejected {
            workflow_id: workflow_id.to_string(),
            task_id: task_id.to_string(),
            code: INVALID_REPORT.to_string(),
        });
        Err(EngineError::new(INVALID_REPORT, message))
    };
    match (bound.as_deref(), reported) {
        (Some(bound), Some(reported)) if bound != reported => refuse(
            reported,
            format!("workflow {workflow_id} is bound to task {bound}; a bound task cannot change to {reported}"),
        ),
        (Some(_), _) => Ok(None),
        (None, Some(reported)) if !valid_name(reported) => refuse(
            reported,
            format!("task_id {reported:?} must be 1-64 letters, digits, '.', '_' or '-' and must not start with '.'"),
        ),
        (None, Some(reported)) => {
            if let Some(other) = task_holder(ctx, &project, reported, workflow_id)? {
                return refuse(
                    reported,
                    format!("task {reported} of project {project} is held by {other}; a task binds to one live workflow"),
                );
            }
            Ok(Some(reported.to_string()))
        }
        (None, None) if matches!(verdict, Verdict::Done(Move::Exit { .. }, _)) => Err(EngineError::new(
            INVALID_REPORT,
            format!(
                "git_archive workflow {workflow_id} finishes its chain without a task; report the task_id of its .ail/tasks record"
            ),
        )),
        (None, None) => Ok(None),
    }
}

fn task_holder(ctx: &Ctx<'_>, project: &str, task_id: &str, workflow_id: &str) -> Result<Option<String>, EngineError> {
    let live: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM workflows WHERE project = ?1 AND task_id = ?2 AND id <> ?3 AND state NOT IN ('done', 'terminated')",
            params![project, task_id, workflow_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(live) = live {
        return Ok(Some(format!("workflow {live}")));
    }
    Ok(worktree::holder(ctx, project, task_id)?.map(|(open, opener)| format!("worktree {open} ({opener})")))
}

fn wake_time(now: i64, seconds: u64) -> Option<i64> {
    let ms = i64::try_from(seconds).ok()?.checked_mul(1000)?;
    now.checked_add(ms)
}
