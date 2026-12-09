mod closing;
mod config;
mod epoch;
mod idle;
mod inbox;
mod inject;
mod lifecycle;
mod policy;
mod quota;
mod recover;
mod reply;
mod report;
mod resume;
mod row;
mod schedule;
mod subcall;
mod task_state;
mod truth;
mod turn;
mod wake;

use std::collections::BTreeMap;

use ail_store::ReadConn;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::command::{Actor, Outcome, Reply};
use crate::engine::{Ctx, Ticked, require};
use crate::error::{AUTHZ_DENIED, EngineError};
use crate::zones::reports::ReportNote;
use crate::zones::tools::machines::{MachineDir, Placement};
use crate::zones::tools::seats::SeatNote;

use closing::{close, close_failed, closed, confirm_close_failed};
use config::{config_applied, config_failed, configure};
use inbox::{dequeue, message};
use lifecycle::{open_failed, opened_session};
use resume::retry;
use row::{from_client, refs, set_alive};
use schedule::{handback, seize, takeover};
use subcall::{Called, call};
use turn::{cancel_turn, turn_ended, turn_failed};

pub(crate) use epoch::rebuild_router;
pub(crate) use inbox::{admit, deliver, occupy};
pub(crate) use lifecycle::{Launch, Opening, acp_launch, open_placed, open_session, opening_of};
pub(crate) use row::{Refs, SessionRow, load_session, new_id, record, settle};
pub(crate) use turn::{start_batch, summary_of};
pub use recover::RESTART_LIMIT;
pub use report::{IDLE_WAKE_TURNS_MAX, WAKE_AFTER_MAX_S, WAKE_REPORTS_MAX};
pub(crate) use recover::recover;
pub(crate) use reply::report_reply;
pub use task_state::StartBy;
pub(crate) use task_state::{post, retry_failed, send_instruction, terminate};
pub(crate) use wake::post_wake;

pub(crate) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    wake::tick(ctx, ticked)?;
    idle::tick(ctx, ticked)?;
    quota::tick(ctx, ticked)
}

pub(crate) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    let wake = wake::next_deadline(conn)?;
    let idle = idle::next_deadline(conn)?;
    let quota = quota::next_deadline(conn)?;
    Ok(wake.into_iter().chain(idle).chain(quota).min())
}

pub const NOT_FOUND: &str = "NOT_FOUND";
pub const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED";
pub const NON_INTERACTIVE_SESSION: &str = "NON_INTERACTIVE_SESSION";
pub const TURN_ALREADY_ACTIVE: &str = "TURN_ALREADY_ACTIVE";
pub const SESSION_CLOSED: &str = "SESSION_CLOSED";
pub const CLOSE_FAILED: &str = "CLOSE_FAILED";
pub const CONFIG_PENDING: &str = "CONFIG_PENDING";
pub const INVALID_REPORT: &str = "INVALID_REPORT";
pub const WAITING_WITHOUT_REVIEW_REPORT: &str = "WAITING_WITHOUT_REVIEW_REPORT";
pub const CONFLICTING_REPORT_STATE: &str = "CONFLICTING_REPORT_STATE";
pub const PLAYBOOK_TOPOLOGY_FROZEN: &str = "PLAYBOOK_TOPOLOGY_FROZEN";
pub const TASK_STATE_CONFLICT: &str = "TASK_STATE_CONFLICT";
pub const HANDBACK_NO_DRIVER: &str = "HANDBACK_NO_DRIVER";
pub const QUOTA_EXHAUSTED: &str = "QUOTA_EXHAUSTED";
pub const DAEMON_RESTARTED: &str = "DAEMON_RESTARTED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    Workflow { workflow_id: String, node_id: String },
    Session { parent_session_id: String },
    Server,
    User,
}

impl Owner {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Workflow { .. } => "workflow",
            Self::Session { .. } => "session",
            Self::Server => "server",
            Self::User => "user",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    pub owner: Owner,
    pub role: String,
    pub permissions: Vec<String>,
    pub harness: String,
    pub settings: Settings,
    pub client: String,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub machines: Option<Vec<MachineDir>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCopy {
    pub plugin: String,
    pub snapshot: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputBlock {
    pub kind: String,
    pub origin_kind: String,
    pub summary: String,
    pub content: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectFile {
    pub path: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectItem {
    pub name: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Injection {
    pub files: Vec<InjectFile>,
    pub items: Vec<InjectItem>,
    pub file_limit: u64,
    pub total_limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInput {
    pub blocks: Vec<InputBlock>,
    pub script: Option<Value>,
    pub inject: Option<Injection>,
    pub handoff: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigChoice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub current: String,
    pub options: Vec<ConfigChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedInfo {
    pub external_session_id: String,
    pub cwd: String,
    pub interactive: bool,
    pub boot_duration_ms: u64,
    pub process_alive: bool,
    pub configs: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: String,
    pub summary: String,
    pub content: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost_microusd: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolTiming {
    pub call_id: String,
    pub name: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnd {
    pub stop_reason: String,
    pub blocks: Vec<Block>,
    pub raw: String,
    pub usage: Option<Usage>,
    pub context: Option<ContextUsage>,
    pub tool_spans: Vec<ToolTiming>,
    pub report: Option<Value>,
    pub duration_ms: u64,
    pub ttft_ms: Option<u64>,
    pub process_alive: bool,
    pub injection: Option<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFailure {
    pub code: String,
    pub message: String,
    pub reason: Option<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub output_tail: String,
    pub duration_ms: Option<u64>,
    pub process_alive: Option<bool>,
    pub injection: Option<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInspect {
    pub client: String,
    pub worktree_id: i64,
    pub project: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub head: String,
    pub clean: bool,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectFailure {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub output_tail: String,
    pub surviving_pids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    GoalCreated {
        goal_id: String,
        kind: String,
        project: String,
        template: String,
        input_valid: bool,
    },
    GoalTransition {
        goal_id: String,
        from: String,
        to: String,
        trigger: String,
    },
    BudgetRaised {
        goal_id: String,
        module_name: Option<String>,
        graph: String,
        from: i64,
        to: i64,
    },
    GoalDeadlock {
        goal_id: String,
        workflows: Vec<String>,
    },
    GoalCascadeTerminated {
        goal_id: String,
        workflows: Vec<String>,
    },
    GoalEscalationSnapshot {
        goal_id: String,
        by_module: Value,
    },
    WorkflowCreated {
        workflow_id: String,
        role_class: String,
        graph: String,
        budget_exempt: bool,
        module_name: Option<String>,
        parent_workflow_id: Option<String>,
        basis: Vec<String>,
        closing_mode: String,
    },
    WorkflowTransition {
        workflow_id: String,
        from: String,
        to: String,
        trigger: String,
    },
    ReportRejected {
        workflow_id: String,
        session_id: String,
        code: String,
        message: String,
    },
    TaskBindRejected {
        workflow_id: String,
        task_id: String,
        code: String,
    },
    StallGuard {
        session_id: String,
        workflow_id: String,
        rule: String,
        count: i64,
    },
    JobSilentAlert {
        job_id: String,
        session_id: String,
        silent_ms: i64,
    },
    ChainMoved {
        workflow_id: String,
        from_node: String,
        to_node: String,
        rounds: i64,
        max_rounds: Option<u64>,
    },
    WorkflowFault {
        workflow_id: String,
        kind: String,
        reason: String,
        action: String,
    },
    WorkflowClosing {
        workflow_id: String,
        closing_state: String,
    },
    VerifiedCommit {
        workflow_id: String,
        node_id: String,
        commit: String,
        ok: bool,
    },
    WorktreeRejected {
        project: String,
        name: String,
        code: String,
        message: String,
    },
    DriverLost {
        workflow_id: String,
        snapshot: Value,
    },
    SendResolved {
        workflow_id: String,
        target_node_id: String,
        target_session_id: String,
    },
    SessionCreated {
        session_id: String,
        owner: String,
        role_class: Option<String>,
        graph: Option<String>,
        permissions: Vec<String>,
        schedulable: bool,
        task_state: Option<String>,
        harness: String,
        client: String,
    },
    SessionState {
        session_id: String,
        field: String,
        from: String,
        to: String,
        trigger: String,
    },
    TurnEnded {
        session_id: String,
        turn_id: String,
        stop: String,
        duration_ms: u64,
        ttft_ms: Option<u64>,
    },
    CloseFailed {
        session_id: String,
        surviving_pids: Vec<u32>,
    },
    ResumeRequired {
        session_id: String,
        reason: String,
    },
    EpochRotated {
        session_id: String,
        epoch: i64,
        snapshot_ref: String,
    },
    EpochHandoffFailed {
        session_id: String,
        epoch: i64,
        reason: String,
    },
    Inbox {
        session_id: String,
        op: String,
        count: usize,
    },
    SubCall {
        call_id: String,
        parent_session_id: String,
        from: String,
        to: String,
    },
    EventIngested {
        event_id: i64,
        source: String,
        origin_kind: String,
        kind: String,
        dedup_hit: bool,
        target: Option<String>,
    },
    EventBatch {
        target: Option<String>,
        session_id: String,
        turn_id: String,
        event_ids: Vec<i64>,
        bytes: i64,
    },
    EventDropped {
        event_ids: Vec<i64>,
        reason: String,
        target: Option<String>,
    },
    EventMigrated {
        from: String,
        to: String,
        event_ids: Vec<i64>,
    },
    Seat(SeatNote),
    Report(ReportNote),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsCommand {
    Create(NewSession),
    Opened { session_id: String, opened: OpenedInfo },
    OpenFailed { session_id: String, code: String, message: String },
    Message { session_id: String, text: String },
    TurnEnded {
        session_id: String,
        turn_id: String,
        input: TurnInput,
        end: TurnEnd,
        inspected: Option<Result<Inspection, InspectFailure>>,
    },
    TurnFailed { session_id: String, turn_id: String, input: TurnInput, failure: TurnFailure },
    Cancel { session_id: String },
    Takeover { session_id: String },
    Handback { session_id: String },
    Close { session_id: String },
    Retry { session_id: String },
    Configure { session_id: String, config_id: String, value: String },
    ConfigApplied { session_id: String, change_id: String, configs: Vec<ConfigEntry> },
    ConfigFailed { session_id: String, change_id: String, code: String, message: String },
    ConfirmCloseFailed { session_id: String },
    Closed { session_id: String, killed_pids: Vec<u32> },
    CloseFailed { session_id: String, message: String, surviving_pids: Vec<u32> },
    Exited { session_id: String, exit: Exit },
    Post { session_id: String, by: StartBy, origin_kind: String, body: Value },
    Terminate { session_id: String },
    Call { preset: String, request: String, paths: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsReply {
    Applied {
        session_id: String,
        turn_id: Option<String>,
        notes: Vec<Note>,
    },
    Called {
        session_id: String,
        call_id: String,
        notes: Vec<Note>,
    },
    Configuring {
        session_id: String,
        change_id: String,
        notes: Vec<Note>,
    },
    Recovered {
        notes: Vec<Note>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsEffect {
    Open {
        session_id: String,
        harness: Value,
        settings: Settings,
        project: Option<String>,
        cwd: Option<String>,
        permissions: Vec<String>,
        machines: Vec<MachineDir>,
        plugin: Option<PluginCopy>,
        resume: Option<String>,
    },
    Turn {
        session_id: String,
        turn_id: String,
        input: TurnInput,
        inspect: Option<TurnInspect>,
    },
    Cancel {
        session_id: String,
        turn_id: String,
    },
    Configure {
        session_id: String,
        config_id: String,
        value: String,
    },
    Close {
        session_id: String,
    },
}

pub(crate) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: SessionsCommand) -> Result<Outcome, EngineError> {
    let mut notes = Vec::new();
    let mut effects = Vec::new();
    let mut appends = Vec::new();
    let (session_id, turn_id) = match command {
        SessionsCommand::Create(new) => {
            if actor != Actor::Engine {
                require(&actor, &Actor::Human, "create a session")?;
                if new.owner != Owner::User {
                    return Err(EngineError::new(
                        AUTHZ_DENIED,
                        format!("a person creates only owner = user sessions, not owner = {}", new.owner.name()),
                    ));
                }
            }
            let placement = Placement {
                cwd: new.cwd.clone(),
                machines: new.machines.clone(),
            };
            let opening = opening_of(ctx, new)?;
            let (session_id, effect) = open_placed(ctx, &mut notes, opening, placement)?;
            effects.push(effect);
            (session_id, None)
        }
        SessionsCommand::Opened { session_id, opened } => {
            let s = from_client(ctx, &actor, &session_id)?;
            let turn_id = opened_session(ctx, &mut notes, &mut effects, &mut appends, &s, opened)?;
            (session_id, turn_id)
        }
        SessionsCommand::OpenFailed { session_id, code, message } => {
            let s = from_client(ctx, &actor, &session_id)?;
            open_failed(ctx, &mut notes, &mut effects, &s, &code, &message)?;
            (session_id, None)
        }
        SessionsCommand::Message { session_id, text } => {
            require(&actor, &Actor::Human, "send a message to a session")?;
            let s = load_session(ctx, &session_id)?;
            let turn_id = message(ctx, &mut notes, &mut effects, &s, text)?;
            (session_id, turn_id)
        }
        SessionsCommand::TurnEnded {
            session_id,
            turn_id,
            input,
            end,
            inspected,
        } => {
            let s = from_client(ctx, &actor, &session_id)?;
            turn_ended(ctx, &mut notes, &mut effects, &mut appends, &s, &turn_id, &input, end, inspected)?;
            (session_id, Some(turn_id))
        }
        SessionsCommand::TurnFailed { session_id, turn_id, input, failure } => {
            let s = from_client(ctx, &actor, &session_id)?;
            turn_failed(ctx, &mut notes, &mut effects, &mut appends, &s, &turn_id, &input, failure)?;
            (session_id, Some(turn_id))
        }
        SessionsCommand::Cancel { session_id } => {
            require(&actor, &Actor::Human, "cancel a turn")?;
            let s = load_session(ctx, &session_id)?;
            let turn_id = cancel_turn(ctx, &mut effects, &s)?;
            if turn_id.is_some() || dequeue(ctx, &mut notes, &s, "cancel")? {
                seize(ctx, &mut notes, &mut effects, &s, "cancel")?;
            }
            (session_id, turn_id)
        }
        SessionsCommand::Takeover { session_id } => {
            require(&actor, &Actor::Human, "take a session over")?;
            let s = load_session(ctx, &session_id)?;
            takeover(ctx, &mut notes, &mut effects, &s)?;
            (session_id, None)
        }
        SessionsCommand::Handback { session_id } => {
            require(&actor, &Actor::Human, "hand a session back")?;
            let s = load_session(ctx, &session_id)?;
            let turn_id = handback(ctx, &mut notes, &mut effects, &s)?;
            (session_id, turn_id)
        }
        SessionsCommand::Close { session_id } => {
            require(&actor, &Actor::Human, "close a session")?;
            let s = load_session(ctx, &session_id)?;
            close(ctx, &mut notes, &mut effects, &s)?;
            (session_id, None)
        }
        SessionsCommand::Retry { session_id } => {
            require(&actor, &Actor::Human, "retry a failed session")?;
            let s = load_session(ctx, &session_id)?;
            let turn_id = retry(ctx, &mut notes, &mut effects, &s, "retry")?;
            (session_id, turn_id)
        }
        SessionsCommand::Configure {
            session_id,
            config_id,
            value,
        } => {
            require(&actor, &Actor::Human, "change the configuration of a session")?;
            let s = load_session(ctx, &session_id)?;
            let change_id = configure(ctx, &mut notes, &mut effects, &s, config_id, value)?;
            return Ok(Outcome {
                reply: Reply::Sessions(SessionsReply::Configuring {
                    session_id,
                    change_id,
                    notes,
                }),
                effects,
                appends,
            });
        }
        SessionsCommand::ConfigApplied {
            session_id,
            change_id,
            configs,
        } => {
            let s = from_client(ctx, &actor, &session_id)?;
            let turn_id = config_applied(ctx, &mut notes, &mut effects, &s, &change_id, configs)?;
            (session_id, turn_id)
        }
        SessionsCommand::ConfigFailed {
            session_id,
            change_id,
            code,
            message,
        } => {
            let s = from_client(ctx, &actor, &session_id)?;
            let turn_id = config_failed(ctx, &mut notes, &mut effects, &s, &change_id, code, message)?;
            (session_id, turn_id)
        }
        SessionsCommand::ConfirmCloseFailed { session_id } => {
            require(&actor, &Actor::Human, "confirm a failed close")?;
            let s = load_session(ctx, &session_id)?;
            confirm_close_failed(ctx, &mut effects, &s)?;
            (session_id, None)
        }
        SessionsCommand::Closed { session_id, killed_pids } => {
            let s = from_client(ctx, &actor, &session_id)?;
            let turn_id = closed(ctx, &mut notes, &mut effects, &s, killed_pids)?;
            (session_id, turn_id)
        }
        SessionsCommand::CloseFailed { session_id, message, surviving_pids } => {
            let s = from_client(ctx, &actor, &session_id)?;
            close_failed(ctx, &mut notes, &mut effects, &s, &message, surviving_pids)?;
            (session_id, None)
        }
        SessionsCommand::Exited { session_id, exit } => {
            let s = from_client(ctx, &actor, &session_id)?;
            set_alive(ctx, &mut notes, &s, false, "exited")?;
            record(
                ctx,
                "session.exited",
                refs(&s),
                &format!("the process of session {} exited", s.id),
                json!({
                    "exit_code": exit.exit_code,
                    "signal": exit.signal,
                    "output_tail": exit.output_tail,
                    "surviving_pids": exit.surviving_pids,
                }),
            )?;
            (session_id, None)
        }
        SessionsCommand::Post {
            session_id,
            by,
            origin_kind,
            body,
        } => {
            require(&actor, &Actor::Engine, "post into a workflow session")?;
            let turn_id = post(ctx, &mut notes, &mut effects, &session_id, by, &origin_kind, &body)?;
            (session_id, turn_id)
        }
        SessionsCommand::Terminate { session_id } => {
            require(&actor, &Actor::Engine, "terminate a workflow session")?;
            terminate(ctx, &mut notes, &mut effects, &session_id)?;
            (session_id, None)
        }
        SessionsCommand::Call { preset, request, paths } => {
            let Called { session_id, call_id } = call(ctx, &mut notes, &mut effects, &actor, &preset, &request, paths)?;
            return Ok(Outcome {
                reply: Reply::Sessions(SessionsReply::Called {
                    session_id,
                    call_id,
                    notes,
                }),
                effects,
                appends,
            });
        }
    };
    Ok(Outcome {
        reply: Reply::Sessions(SessionsReply::Applied {
            session_id,
            turn_id,
            notes,
        }),
        effects,
        appends,
    })
}
