mod board;
mod chain;
mod closing;
mod dispatch;
mod dispatch_rules;
mod escalation;
mod escalation_ratio;
mod events;
mod materialize;
mod playbook;
mod replace;
mod send;
mod verify;

use ail_store::ReadConn;
use serde::Serialize;
use serde_json::Value;

use crate::command::{Actor, Outcome};
use crate::engine::{Ctx, Ticked, require};
use crate::error::EngineError;
use crate::zones::sessions::Note;

pub use board::{PAGE_DEFAULT, PAGE_LIMIT_EXCEEDED, PAGE_MAX, QueryRow};
pub use chain::PENDING_ASYNC_ON_DONE;
pub(crate) use chain::{At, Move, advance, check_done, orchestrator_fast_hold, review_answered, review_author_node};
pub use closing::CLOSING_TIMEOUT_MS;
pub(crate) use closing::{closing_settled, delivery_gate, turn_inspect, verified};
pub use dispatch::{GraphBudget, ScopeBudget, scope_budget};
pub(crate) use dispatch::{project_session_client, session_client_placement};
pub use dispatch_rules::{
    EXPLORATION_NOT_CLEARED, GOAL_TERMINATED, IDEMPOTENCY_CONFLICT, INVALID_EXPLORE_BASIS, SCOPE_WORKFLOW_BUDGET_EXCEEDED,
};
pub use escalation::{ORCHESTRATOR_UNAVAILABLE, ORPHAN_BLOCKED_DROPPED, ORPHAN_BLOCKED_UNHANDLED};
pub(crate) use escalation::{Raise, dispatches, fits_event, raise, stalled, turn_lost, turn_over, turn_resumed};
pub(crate) use events::{deliver_events, events_due};
pub use events::{EVENT_MAX_BYTES, EVENT_TOO_LARGE, ORCHESTRATOR_CLOSED, RESERVED_EVENT_KIND, event_bytes};
pub use escalation_ratio::escalation_ratio;
pub(crate) use materialize::{session_async, settle};
pub use materialize::{goal_state, workflow_state, workflow_subtitle};
pub use replace::WORKFLOW_ALREADY_DONE;

pub const STORY: &str = "Story";
pub const EPIC: &str = "Epic";
pub const PLAYBOOK: &str = "Playbook";
pub const INVALID_PLAYBOOK_INPUT: &str = "INVALID_PLAYBOOK_INPUT";
const TERMINAL: [&str; 2] = ["done", "terminated"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dispatch {
    pub project: String,
    pub template: String,
    pub title: String,
    pub request: String,
    pub goal_id: Option<String>,
    pub task_id: Option<String>,
    pub depends_on: Vec<String>,
    pub basis: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_paths: Vec<String>,
    pub replaces: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModuleDispatch {
    pub project: String,
    pub module_name: String,
    pub title: String,
    pub request: String,
    pub template: Option<String>,
    pub task_id: Option<String>,
    pub depends_on: Vec<String>,
    pub basis: Vec<String>,
    pub replaces: Option<String>,
    pub adopt_children: Option<bool>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationCommand {
    CreateGoal {
        kind: String,
        project: String,
        title: String,
        request: Option<String>,
        template: Option<String>,
        inputs: Option<Value>,
        idempotency_key: Option<String>,
    },
    WorkflowDispatch(Dispatch),
    ModuleDispatch(ModuleDispatch),
    RaiseBudget {
        goal_id: String,
        module_name: Option<String>,
        explore_limit: Option<i64>,
        execute_limit: Option<i64>,
    },
    ArchitectReplace {
        goal_id: String,
        request: String,
        project: Option<String>,
        template: Option<String>,
        adopt_children: Option<bool>,
        idempotency_key: Option<String>,
    },
    ReplaceWorkflow {
        workflow_id: String,
        request: Option<String>,
        template: Option<String>,
        adopt_children: Option<bool>,
    },
    WorkflowTerminate {
        workflow_id: Option<String>,
        goal_id: Option<String>,
        reason: String,
    },
    WorkflowSend {
        workflow_id: String,
        message: String,
        node_id: Option<String>,
        interrupt: Option<bool>,
        images: Vec<String>,
        idempotency_key: Option<String>,
    },
    ClearFault {
        workflow_id: String,
    },
    VerifyWorkflow {
        workflow_id: String,
    },
    EventEmit {
        kind: String,
        summary: String,
        payload: Option<Value>,
        goal_id: Option<String>,
        dedup_key: Option<String>,
    },
    EventDrop {
        event_id: i64,
        reason: String,
    },
    RouterMessage {
        text: String,
    },
    RouterRebuild,
    JournalAppend {
        summary: String,
        detail: Option<Value>,
        goal_id: Option<String>,
        project: Option<String>,
    },
    RunShortcut {
        name: String,
    },
    RetryClosing {
        workflow_id: String,
    },
    RetryHandoff {
        workflow_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationReply {
    GoalCreated {
        goal_id: String,
        workflow_ids: Vec<String>,
        session_ids: Vec<String>,
        notes: Vec<Note>,
    },
    Dispatched {
        workflow_id: String,
        state: String,
        session_id: Option<String>,
        budget_exempt: bool,
        scope_budget: Option<ScopeBudget>,
        notes: Vec<Note>,
    },
    BudgetRaised {
        budget: ScopeBudget,
        notes: Vec<Note>,
    },
    Sent {
        workflow_id: String,
        target_node_id: String,
        target_session_id: String,
        notes: Vec<Note>,
    },
    Verified {
        workflow_id: String,
        state: String,
        session_id: Option<String>,
        notes: Vec<Note>,
    },
    Terminated {
        goal_id: String,
        workflow_id: Option<String>,
        workflow_ids: Vec<String>,
        notes: Vec<Note>,
    },
    EventQueued {
        event_id: i64,
        dedup_hit: bool,
        notes: Vec<Note>,
    },
    RouterRebuilt {
        session_id: String,
        harness: String,
        model: Option<String>,
        thinking: Option<String>,
        client: String,
        context_epoch: i64,
        notes: Vec<Note>,
    },
    Journaled {
        journal_id: i64,
    },
    ShortcutStarted {
        session_id: String,
        notes: Vec<Note>,
    },
    Settled {
        notes: Vec<Note>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationEffect {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub tail: bool,
    pub before_seq: Option<i64>,
    pub after_seq: Option<i64>,
    pub limit: Option<u32>,
    pub max_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationQuery {
    Goals {
        project: Option<String>,
        state: Option<String>,
        page: Page,
    },
    Goal {
        goal_id: String,
    },
    Workflow {
        workflow_id: String,
    },
    Board {
        goal_id: Option<String>,
        project: Option<String>,
        include_completed: bool,
        full: bool,
        max_bytes: usize,
    },
    Journal {
        goal_id: Option<String>,
        project: Option<String>,
        about: Option<String>,
        text: Option<String>,
        since: Option<i64>,
        until: Option<i64>,
        page: Page,
    },
    Projects {
        name: Option<String>,
        text: Option<String>,
        offset: i64,
        limit: Option<u32>,
        max_bytes: usize,
    },
}

pub(crate) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: OrchestrationCommand) -> Result<Outcome, EngineError> {
    match command {
        OrchestrationCommand::CreateGoal {
            kind,
            project,
            title,
            request,
            template,
            inputs,
            idempotency_key,
        } => dispatch::create_goal(
            ctx,
            &actor,
            dispatch::NewGoal {
                kind,
                project,
                title,
                request,
                template,
                inputs,
                idempotency_key,
            },
        ),
        OrchestrationCommand::WorkflowDispatch(request) => dispatch::workflow_dispatch(ctx, &actor, request),
        OrchestrationCommand::ModuleDispatch(request) => dispatch::module_dispatch(ctx, &actor, request),
        OrchestrationCommand::RaiseBudget {
            goal_id,
            module_name,
            explore_limit,
            execute_limit,
        } => dispatch_rules::raise_budget(
            ctx,
            &actor,
            dispatch_rules::Raise {
                goal_id,
                module_name,
                explore_limit,
                execute_limit,
            },
        ),
        OrchestrationCommand::ArchitectReplace {
            goal_id,
            request,
            project,
            template,
            adopt_children,
            idempotency_key,
        } => replace::architect_replace(
            ctx,
            &actor,
            replace::ArchitectSwap {
                goal_id,
                request,
                project,
                template,
                adopt_children,
                idempotency_key,
            },
        ),
        OrchestrationCommand::ReplaceWorkflow {
            workflow_id,
            request,
            template,
            adopt_children,
        } => replace::replace_workflow(ctx, &actor, &workflow_id, request, template, adopt_children),
        OrchestrationCommand::WorkflowTerminate {
            workflow_id,
            goal_id,
            reason,
        } => replace::workflow_terminate(ctx, &actor, workflow_id.as_deref(), goal_id.as_deref(), &reason),
        OrchestrationCommand::WorkflowSend {
            workflow_id,
            message,
            node_id,
            interrupt,
            images,
            idempotency_key,
        } => send::workflow_send(
            ctx,
            &actor,
            send::Send {
                workflow_id,
                message,
                node_id,
                interrupt: interrupt == Some(true),
                images,
                idempotency_key,
            },
        ),
        OrchestrationCommand::ClearFault { workflow_id } => send::clear_fault(ctx, &actor, &workflow_id),
        OrchestrationCommand::VerifyWorkflow { workflow_id } => verify::verify_workflow(ctx, &actor, &workflow_id),
        OrchestrationCommand::EventEmit {
            kind,
            summary,
            payload,
            goal_id,
            dedup_key,
        } => events::emit(ctx, &actor, &kind, &summary, payload.as_ref(), goal_id.as_deref(), dedup_key.as_deref()),
        OrchestrationCommand::EventDrop { event_id, reason } => {
            require(&actor, &Actor::Human, "drop an event")?;
            events::drop_event(ctx, event_id, &reason)
        }
        OrchestrationCommand::RouterMessage { text } => {
            require(&actor, &Actor::Human, "message the Router")?;
            events::router_message(ctx, &text)
        }
        OrchestrationCommand::RouterRebuild => {
            require(&actor, &Actor::Human, "rebuild the Router")?;
            events::router_rebuild(ctx)
        }
        OrchestrationCommand::JournalAppend {
            summary,
            detail,
            goal_id,
            project,
        } => {
            require(&actor, &Actor::Human, "append to the journal")?;
            board::journal_append(ctx, &summary, detail, goal_id.as_deref(), project.as_deref())
        }
        OrchestrationCommand::RunShortcut { name } => {
            require(&actor, &Actor::Human, "run a shortcut")?;
            board::run_shortcut(ctx, &name)
        }
        OrchestrationCommand::RetryClosing { workflow_id } => closing::retry(ctx, &actor, &workflow_id),
        OrchestrationCommand::RetryHandoff { workflow_id } => escalation::retry_handoff(ctx, &actor, &workflow_id),
    }
}

pub(crate) fn query(conn: &ReadConn<'_>, query: OrchestrationQuery) -> Result<Value, EngineError> {
    board::query(conn, query)
}

pub(crate) fn tick(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    events::tick(ctx, ticked)?;
    closing::tick(ctx, ticked)
}

pub(crate) fn next_deadline(conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok([events::next_deadline(conn)?, closing::next_deadline(conn)?].into_iter().flatten().min())
}

pub(crate) fn recover(ctx: &mut Ctx<'_>, ticked: &mut Ticked) -> Result<(), EngineError> {
    closing::recover(ctx, ticked)
}
