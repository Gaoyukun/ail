use ail_engine::zones::sessions::Note;
use serde_json::json;

use crate::hub::Hub;
use crate::push::ChangeKind;
use crate::zones::orchestration;

const ORPHANED: [&str; 2] = ["orphan_blocked", "handoff_failed"];

pub(crate) fn announce(hub: &Hub, notes: &[Note]) {
    let instance = hub.instance();
    let push = hub.push();
    for note in notes {
        match note {
            Note::GoalCreated {
                goal_id,
                kind,
                project,
                template,
                input_valid,
            } => {
                tracing::info!(
                    event = "goal.created",
                    instance = %instance,
                    goal_id = %goal_id,
                    kind = %kind,
                    project = %project,
                    template = %template,
                    input_valid = *input_valid,
                );
                push.changed(ChangeKind::Goals, None);
                push.changed(ChangeKind::Goal, Some(goal_id.clone()));
            }
            Note::GoalTransition { goal_id, from, to, trigger } => {
                tracing::info!(
                    event = "goal.transition",
                    instance = %instance,
                    goal_id = %goal_id,
                    from = %from,
                    to = %to,
                    trigger = %trigger,
                );
                push.changed(ChangeKind::Goals, None);
                push.changed(ChangeKind::Goal, Some(goal_id.clone()));
            }
            Note::BudgetRaised {
                goal_id,
                module_name,
                graph,
                from,
                to,
            } => {
                tracing::info!(
                    event = "goal.budget_raised",
                    instance = %instance,
                    goal_id = %goal_id,
                    module_name = %json!(module_name),
                    graph = %graph,
                    from = *from,
                    to = *to,
                );
                push.changed(ChangeKind::Goal, Some(goal_id.clone()));
            }
            Note::GoalDeadlock { goal_id, workflows } => {
                tracing::error!(
                    event = "goal.deadlock",
                    instance = %instance,
                    goal_id = %goal_id,
                    workflows = %json!(workflows),
                );
                push.changed(ChangeKind::Goal, Some(goal_id.clone()));
            }
            Note::GoalCascadeTerminated { goal_id, workflows } => {
                tracing::info!(
                    event = "goal.cascade_terminated",
                    instance = %instance,
                    goal_id = %goal_id,
                    workflows = %json!(workflows),
                );
                push.changed(ChangeKind::Goals, None);
                push.changed(ChangeKind::Goal, Some(goal_id.clone()));
            }
            Note::GoalEscalationSnapshot { goal_id, by_module } => {
                tracing::info!(
                    event = "goal.escalation_snapshot",
                    instance = %instance,
                    goal_id = %goal_id,
                    by_module = %by_module,
                );
            }
            Note::WorkflowCreated {
                workflow_id,
                role_class,
                graph,
                budget_exempt,
                module_name,
                parent_workflow_id,
                basis,
                closing_mode,
            } => {
                tracing::info!(
                    event = "workflow.created",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    role_class = %role_class,
                    graph = %graph,
                    budget_exempt = *budget_exempt,
                    module_name = %json!(module_name),
                    parent_workflow_id = %json!(parent_workflow_id),
                    basis = %json!(basis),
                    closing_mode = %closing_mode,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::WorkflowTransition { workflow_id, from, to, trigger } => {
                tracing::info!(
                    event = "workflow.transition",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    from = %from,
                    to = %to,
                    trigger = %trigger,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::ReportRejected {
                workflow_id,
                session_id,
                code,
                message,
            } => {
                tracing::warn!(
                    event = "workflow.report_rejected",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    session_id = %session_id,
                    code = %code,
                    detail = %message,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::ChainMoved {
                workflow_id,
                from_node,
                to_node,
                rounds,
                max_rounds,
            } => {
                tracing::info!(
                    event = "workflow.chain_moved",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    from_node = %from_node,
                    to_node = %to_node,
                    rounds = *rounds,
                    max_rounds = %json!(max_rounds),
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::WorkflowFault {
                workflow_id,
                kind,
                reason,
                action,
            } => {
                tracing::warn!(
                    event = "workflow.fault",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    kind = %kind,
                    reason = %reason,
                    action = %action,
                );
                if action == "set" && ORPHANED.contains(&kind.as_str()) {
                    tracing::error!(
                        event = "workflow.orphan_failed",
                        instance = %instance,
                        workflow_id = %workflow_id,
                        kind = %kind,
                        reason = %reason,
                    );
                }
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::WorkflowClosing {
                workflow_id,
                closing_state,
            } => {
                tracing::info!(
                    event = "workflow.closing",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    closing_state = %closing_state,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::VerifiedCommit {
                workflow_id,
                node_id,
                commit,
                ok,
            } => {
                tracing::info!(
                    event = "workflow.verified_commit",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    node_id = %node_id,
                    commit = %commit,
                    ok = *ok,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::WorktreeRejected {
                project,
                name,
                code,
                message,
            } => {
                tracing::warn!(
                    event = "worktree.rejected",
                    instance = %instance,
                    project = %project,
                    name = %name,
                    code = %code,
                    detail = %message,
                );
            }
            Note::DriverLost { workflow_id, snapshot } => {
                tracing::error!(
                    event = "workflow.driver_lost",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    snapshot = %snapshot,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::SendResolved {
                workflow_id,
                target_node_id,
                target_session_id,
            } => {
                tracing::info!(
                    event = "workflow.send_resolved",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    target_node_id = %target_node_id,
                    target_session_id = %target_session_id,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::SessionCreated {
                session_id,
                owner,
                role_class,
                graph,
                permissions,
                schedulable,
                task_state,
                harness,
                client,
            } => {
                tracing::info!(
                    event = "session.created",
                    instance = %instance,
                    session_id = %session_id,
                    owner = %owner,
                    role_class = %json!(role_class),
                    graph = %json!(graph),
                    permissions = %json!(permissions),
                    schedulable = *schedulable,
                    task_state = %json!(task_state),
                    harness = %harness,
                    client = %client,
                );
                push.changed(ChangeKind::Sessions, None);
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::SessionState {
                session_id,
                field,
                from,
                to,
                trigger,
            } => {
                tracing::info!(
                    event = "session.state",
                    instance = %instance,
                    session_id = %session_id,
                    field = %field,
                    from = %from,
                    to = %to,
                    trigger = %trigger,
                );
                push.changed(ChangeKind::Sessions, None);
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::TurnEnded {
                session_id,
                turn_id,
                stop,
                duration_ms,
                ttft_ms,
            } => {
                tracing::info!(
                    event = "session.turn_ended",
                    instance = %instance,
                    session_id = %session_id,
                    turn_id = %turn_id,
                    stop = %stop,
                    duration_ms = *duration_ms,
                    ttft_ms = %json!(ttft_ms),
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::CloseFailed {
                session_id,
                surviving_pids,
            } => {
                tracing::error!(
                    event = "session.close_failed",
                    instance = %instance,
                    session_id = %session_id,
                    surviving_pids = %json!(surviving_pids),
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::ResumeRequired { session_id, reason } => {
                tracing::warn!(
                    event = "session.resume_required",
                    instance = %instance,
                    session_id = %session_id,
                    reason = %reason,
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::EpochRotated {
                session_id,
                epoch,
                snapshot_ref,
            } => {
                tracing::info!(
                    event = "session.epoch_rotated",
                    instance = %instance,
                    session_id = %session_id,
                    epoch = *epoch,
                    snapshot_ref = %snapshot_ref,
                );
                push.changed(ChangeKind::Sessions, None);
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::EpochHandoffFailed {
                session_id,
                epoch,
                reason,
            } => {
                tracing::warn!(
                    event = "session.epoch_handoff_failed",
                    instance = %instance,
                    session_id = %session_id,
                    epoch = *epoch,
                    reason = %reason,
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::Inbox { session_id, op, count } => {
                tracing::info!(
                    event = "session.inbox",
                    instance = %instance,
                    session_id = %session_id,
                    op = %op,
                    count = *count,
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::SubCall {
                call_id,
                parent_session_id,
                from,
                to,
            } => {
                tracing::info!(
                    event = "session.subcall",
                    instance = %instance,
                    call_id = %call_id,
                    parent_session_id = %parent_session_id,
                    from = %from,
                    to = %to,
                );
                push.changed(ChangeKind::Session, Some(parent_session_id.clone()));
            }
            Note::TaskBindRejected {
                workflow_id,
                task_id,
                code,
            } => {
                tracing::warn!(
                    event = "workflow.task_bind_rejected",
                    instance = %instance,
                    workflow_id = %workflow_id,
                    task_id = %task_id,
                    code = %code,
                );
                push.changed(ChangeKind::Workflow, Some(workflow_id.clone()));
            }
            Note::StallGuard {
                session_id,
                workflow_id,
                rule,
                count,
            } => {
                tracing::warn!(
                    event = "session.stall_guard",
                    instance = %instance,
                    session_id = %session_id,
                    workflow_id = %workflow_id,
                    rule = %rule,
                    count = *count,
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::JobSilentAlert {
                job_id,
                session_id,
                silent_ms,
            } => {
                tracing::warn!(
                    event = "job.silent_alert",
                    instance = %instance,
                    job_id = %job_id,
                    session_id = %session_id,
                    silent_ms = *silent_ms,
                );
                push.changed(ChangeKind::Session, Some(session_id.clone()));
            }
            Note::EventIngested { .. } | Note::EventBatch { .. } | Note::EventDropped { .. } | Note::EventMigrated { .. } => {
                orchestration::announce_event(hub, note);
            }
            Note::Seat(note) => crate::zones::tools::announce_seat(hub, note),
            Note::Report(note) => crate::zones::reports::announce(hub, note),
        }
    }
}
