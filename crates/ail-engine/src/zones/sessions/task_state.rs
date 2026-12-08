use rusqlite::params;
use serde_json::{Value, json};

use crate::command::Effect;
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::tools::jobs;

use super::inbox::{clear, deliver, dequeue, enqueue, mark_interrupt};
use super::row::{SessionRow, load_session, set_status, set_task_state, settle};
use super::schedule::restore;
use super::subcall;
use super::turn::cancel_turn;
use super::{CLOSE_FAILED, Note, TASK_STATE_CONFLICT};

pub(super) const ACTIVE: &str = "active";
pub(super) const TERMINATED: &str = "terminated";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartBy {
    ReportReply,
    WorkflowSend,
    Revise,
}

impl StartBy {
    fn name(self) -> &'static str {
        match self {
            Self::ReportReply => "report_reply",
            Self::WorkflowSend => "workflow_send",
            Self::Revise => "revise",
        }
    }

    fn inbox_kind(self) -> &'static str {
        match self {
            Self::ReportReply => "report_reply",
            Self::WorkflowSend | Self::Revise => "instruction",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    By(StartBy),
    Wakeup,
}

impl Start {
    fn of_kind(kind: &str) -> Result<Option<Start>, EngineError> {
        match kind {
            "instruction" => Ok(Some(Start::By(StartBy::WorkflowSend))),
            "report_reply" => Ok(Some(Start::By(StartBy::ReportReply))),
            "call_return" | "wake" | "resume" => Ok(Some(Start::Wakeup)),
            "user_message" => Ok(None),
            other => Err(EngineError::new(INVALID_ARGUMENT, format!("inbox kind {other:?} is unknown"))),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::By(by) => by.name(),
            Self::Wakeup => "async_wakeup",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReportState {
    Progress,
    Waiting,
    Blocked,
    Done,
}

impl ReportState {
    fn name(self) -> &'static str {
        match self {
            Self::Progress => "progress",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskState {
    Active,
    Waiting,
    Blocked,
    Done,
    Terminated,
}

impl TaskState {
    fn of(s: &SessionRow) -> Result<Option<TaskState>, EngineError> {
        s.task_state
            .as_deref()
            .map(|name| match name {
                ACTIVE => Ok(Self::Active),
                "waiting" => Ok(Self::Waiting),
                "blocked" => Ok(Self::Blocked),
                "done" => Ok(Self::Done),
                TERMINATED => Ok(Self::Terminated),
                other => Err(EngineError::new(
                    INVALID_ARGUMENT,
                    format!("session {} keeps task_state {other:?}", s.id),
                )),
            })
            .transpose()
    }

    fn require(s: &SessionRow) -> Result<TaskState, EngineError> {
        Self::of(s)?.ok_or_else(|| {
            EngineError::new(
                INVALID_ARGUMENT,
                format!("session {} belongs to a {}; only workflow sessions have a task_state", s.id, s.owner),
            )
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Active => ACTIVE,
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Terminated => TERMINATED,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    TurnStart(Start),
    TurnEnd(ReportState),
    Terminate,
}

impl Event {
    fn name(self) -> String {
        match self {
            Self::TurnStart(_) => "TurnStart".to_string(),
            Self::TurnEnd(outcome) => format!("TurnEnd({})", outcome.name()),
            Self::Terminate => "Terminate".to_string(),
        }
    }
}

enum Next {
    To(TaskState),
    Hold,
    Refused,
}

fn next(from: TaskState, event: Event) -> Next {
    use TaskState::{Active, Blocked, Done, Terminated, Waiting};
    match (from, event) {
        (Terminated, Event::TurnStart(_)) => Next::Refused,
        (Active, Event::TurnStart(_)) => Next::To(Active),
        (Waiting | Blocked | Done, Event::TurnStart(Start::Wakeup)) => Next::Hold,
        (Waiting, Event::TurnStart(Start::By(StartBy::ReportReply | StartBy::WorkflowSend)))
        | (Blocked, Event::TurnStart(Start::By(StartBy::WorkflowSend)))
        | (Done, Event::TurnStart(Start::By(StartBy::Revise | StartBy::WorkflowSend))) => Next::To(Active),
        (Waiting | Blocked | Done, Event::TurnStart(Start::By(_))) => Next::Refused,
        (Active, Event::TurnEnd(ReportState::Progress)) => Next::To(Active),
        (Active, Event::TurnEnd(ReportState::Waiting)) => Next::To(Waiting),
        (Active, Event::TurnEnd(ReportState::Blocked)) => Next::To(Blocked),
        (Active, Event::TurnEnd(ReportState::Done)) => Next::To(Done),
        (Waiting | Blocked | Done | Terminated, Event::TurnEnd(_)) => Next::Refused,
        (Active | Waiting | Blocked, Event::Terminate) => Next::To(Terminated),
        (Done | Terminated, Event::Terminate) => Next::To(from),
    }
}

fn refused(s: &SessionRow, from: TaskState, event: Event) -> EngineError {
    let by = match event {
        Event::TurnStart(start) => Some(start.name()),
        Event::TurnEnd(_) | Event::Terminate => None,
    };
    let what = match by {
        Some(by) => format!("{} by {by}", event.name()),
        None => event.name(),
    };
    EngineError::new(
        TASK_STATE_CONFLICT,
        format!("session {} is {}; it takes no {what}", s.id, from.name()),
    )
    .with_details(json!({
        "session_id": s.id,
        "task_state": from.name(),
        "event": event.name(),
        "by": by,
    }))
}

pub(super) struct TurnStart {
    pub(super) index: usize,
    jump: Option<(TaskState, Event)>,
}

impl TurnStart {
    pub(super) fn land(&self, ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow) -> Result<(), EngineError> {
        match self.jump {
            Some((to, event)) => set_task_state(ctx, notes, s, to.name(), &event.name()),
            None => Ok(()),
        }
    }
}

pub(super) fn turn_start(s: &SessionRow, kinds: &[&str]) -> Result<Option<TurnStart>, EngineError> {
    let Some(from) = TaskState::of(s)? else {
        return Ok((!kinds.is_empty()).then_some(TurnStart { index: 0, jump: None }));
    };
    let mut wakeup = None;
    for (index, kind) in kinds.iter().enumerate() {
        let Some(start) = Start::of_kind(kind)? else {
            continue;
        };
        let event = Event::TurnStart(start);
        let Next::To(to) = next(from, event) else {
            continue;
        };
        let found = TurnStart {
            index,
            jump: Some((to, event)),
        };
        match start {
            Start::By(_) => return Ok(Some(found)),
            Start::Wakeup => {
                wakeup.get_or_insert(found);
            }
        }
    }
    Ok(wakeup)
}

pub(super) fn turn_end(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, outcome: ReportState) -> Result<(), EngineError> {
    let from = TaskState::require(s)?;
    let event = Event::TurnEnd(outcome);
    match next(from, event) {
        Next::To(to) => set_task_state(ctx, notes, s, to.name(), &event.name()),
        Next::Hold | Next::Refused => Err(refused(s, from, event)),
    }
}

pub(crate) fn post(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    by: StartBy,
    origin_kind: &str,
    body: &Value,
) -> Result<Option<String>, EngineError> {
    let s = load_session(ctx, session_id)?;
    let from = TaskState::require(&s)?;
    if !body.is_object() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("the {} body for session {} is not a JSON object: {body}", by.name(), s.id),
        ));
    }
    let event = Event::TurnStart(Start::By(by));
    match next(from, event) {
        Next::To(_) | Next::Hold => {}
        Next::Refused => return Err(refused(&s, from, event)),
    }
    if by == StartBy::ReportReply {
        restore(ctx, notes, &s)?;
    }
    enqueue(ctx, notes, &s, by.inbox_kind(), origin_kind, body)?;
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, &s, &event.name(), None)?;
    Ok(turn_id)
}

fn recover(ctx: &Ctx<'_>, notes: &mut Vec<Note>, s: &SessionRow, trigger: &str) -> Result<bool, EngineError> {
    if s.close_failed {
        return Err(EngineError::new(
            CLOSE_FAILED,
            format!("session {} left processes behind when it closed; only a person clears that on the operations side", s.id),
        ));
    }
    if s.status != "failed" {
        return Ok(false);
    }
    set_status(ctx, notes, s, "ready", None, trigger)?;
    Ok(true)
}

pub(crate) fn send_instruction(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
    origin_kind: &str,
    body: &Value,
    interrupt: bool,
) -> Result<bool, EngineError> {
    let by = StartBy::WorkflowSend;
    let s = load_session(ctx, session_id)?;
    recover(ctx, notes, &s, by.name())?;
    let interrupting = interrupt && s.status == "running" && s.schedulable;
    if interrupting && cancel_turn(ctx, effects, &s)?.is_none() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} is running but has no open turn to interrupt", s.id),
        ));
    }
    post(ctx, notes, effects, session_id, by, origin_kind, body)?;
    if interrupting {
        mark_interrupt(ctx, session_id)?;
    }
    Ok(interrupting)
}

pub(crate) fn retry_failed(
    ctx: &Ctx<'_>,
    notes: &mut Vec<Note>,
    effects: &mut Vec<Effect>,
    session_id: &str,
) -> Result<Option<String>, EngineError> {
    let s = load_session(ctx, session_id)?;
    let error: Option<String> = ctx
        .tx
        .query_row("SELECT error FROM sessions WHERE id = ?1", params![s.id], |row| row.get(0))?;
    let trigger = "clear_fault";
    if !recover(ctx, notes, &s, trigger)? {
        return Ok(None);
    }
    if s.task_state.as_deref() == Some(ACTIVE) {
        let body = json!({
            "text": "a person cleared the failure; carry on from where the failed turn stopped",
            "error": error,
        });
        enqueue(ctx, notes, &s, "resume", "engine", &body)?;
    }
    let turn_id = deliver(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, &s, trigger, None)?;
    Ok(turn_id)
}

pub(crate) fn terminate(ctx: &Ctx<'_>, notes: &mut Vec<Note>, effects: &mut Vec<Effect>, session_id: &str) -> Result<(), EngineError> {
    let s = load_session(ctx, session_id)?;
    let from = TaskState::require(&s)?;
    let event = Event::Terminate;
    let to = match next(from, event) {
        Next::To(to) => to,
        Next::Hold | Next::Refused => return Err(refused(&s, from, event)),
    };
    if to == from {
        return Ok(());
    }
    set_task_state(ctx, notes, &s, to.name(), &event.name())?;
    ctx.tx.execute(
        "UPDATE sessions SET quota_retry_at = NULL WHERE id = ?1",
        params![s.id],
    )?;
    cancel_turn(ctx, effects, &s)?;
    clear(ctx, notes, &s)?;
    dequeue(ctx, notes, &s, "terminate")?;
    subcall::cancel(ctx, notes, effects, &s)?;
    jobs::stop_session(ctx, notes, effects, &s.id)?;
    settle(ctx, notes, effects, &s, &event.name(), None)
}
