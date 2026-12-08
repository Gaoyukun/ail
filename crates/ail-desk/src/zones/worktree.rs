use std::sync::Arc;

use ail_config::Permission;
use ail_engine::zones::sessions::{InspectFailure, Inspection, TurnInspect};
use ail_engine::zones::worktree::{
    Located, SPEC_DIR, SPEC_WRITE_DENIED, Settled, WorktreeCommand, WorktreeEffect, WorktreeReply, inspect_effect_id,
    touches_spec,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, Effect, EffectAction, EngineError, INVALID_ARGUMENT, NOT_FOUND, Reply};
use ail_proto::{
    Msg, ProtoError, WorktreeAdd, WorktreeAdded, WorktreeDiscard, WorktreeInspect, WorktreeInspected,
    WorktreeLand, WorktreeLanded,
};
use ail_tools::{ToolCtx, ToolError, ToolOutput, tool_specs};
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hub::Hub;
use crate::routes::Route;
use crate::zones::{Messages, Tools, announce};

const TOOL: &str = "worktree";
const PARAMS: [&str; 4] = ["action", "project", "name", "message"];

pub(crate) fn routes() -> Vec<Route> {
    Vec::new()
}

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn tools() -> Tools {
    vec![(TOOL, worktree)]
}

pub(crate) fn run_effect(hub: &Arc<Hub>, id: String, client: String, effect: WorktreeEffect) {
    let hub_task = hub.clone();
    hub.spawn(async move {
        let (project, name) = subject(&effect);
        let (project, name) = (project.to_string(), name.to_string());
        let worktree_id = worktree_of(&effect);
        let landing = matches!(effect, WorktreeEffect::Land { .. });
        let settled = match perform(&hub_task, id, client.clone(), effect).await {
            Ok(Performed::Added(added)) => Some(Settled::Added {
                path: added.path,
                branch: added.branch,
                base: added.base,
            }),
            Ok(_) => None,
            Err(err) if landing => Some(Settled::LandFailed {
                code: err.code,
                message: err.message,
            }),
            Err(err) => {
                rejected(&hub_task, &project, &name, err);
                None
            }
        };
        if let Some(settled) = settled
            && let Err(err) = settle(&hub_task, &client, worktree_id, settled).await
        {
            rejected(&hub_task, &project, &name, err);
        }
    });
}

pub(crate) async fn inspect_turn(
    hub: &Arc<Hub>,
    client: &str,
    turn_id: &str,
    inspect: TurnInspect,
) -> Result<Inspection, InspectFailure> {
    let TurnInspect {
        worktree_id,
        project,
        name,
        base,
    } = inspect;
    let effect = WorktreeEffect::Inspect {
        worktree_id,
        project: project.clone(),
        name: name.clone(),
        base,
    };
    match perform(hub, inspect_effect_id(turn_id), client.to_string(), effect).await {
        Ok(Performed::Inspected(inspected)) => Ok(Inspection {
            head: inspected.head,
            clean: inspected.clean,
            changed_paths: inspected.changed_paths,
        }),
        Ok(other) => unreachable!("an inspect effect answered {other:?}"),
        Err(err) => {
            let err = rejected(hub, &project, &name, err);
            Err(InspectFailure {
                code: err.code,
                message: err.message,
            })
        }
    }
}

fn worktree_of(effect: &WorktreeEffect) -> i64 {
    match effect {
        WorktreeEffect::Add { worktree_id, .. }
        | WorktreeEffect::Inspect { worktree_id, .. }
        | WorktreeEffect::Land { worktree_id, .. }
        | WorktreeEffect::Discard { worktree_id, .. } => *worktree_id,
    }
}

#[derive(Debug)]
enum Performed {
    Added(WorktreeAdded),
    Inspected(WorktreeInspected),
    Landed(String),
    Discarded,
}

struct Step {
    located: Located,
    requested_head: Option<String>,
    id: String,
    client: String,
    effect: WorktreeEffect,
}

enum Action {
    Start { project: String },
    Finish { project: Option<String>, message: String },
    Drop { project: Option<String> },
}

fn subject(effect: &WorktreeEffect) -> (&str, &str) {
    match effect {
        WorktreeEffect::Add { project, name, .. }
        | WorktreeEffect::Inspect { project, name, .. }
        | WorktreeEffect::Land { project, name, .. }
        | WorktreeEffect::Discard { project, name, .. } => (project, name),
    }
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn parse(args: &Map<String, Value>) -> Result<(Action, String), ToolError> {
    if let Some(unknown) = args.keys().find(|key| !PARAMS.contains(&key.as_str())) {
        return Err(invalid(format!(
            "unknown parameter {unknown:?}; the worktree tool takes {PARAMS:?}"
        )));
    }
    let text = |key: &str| match args.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(other) => Err(invalid(format!("{key} must be a string, not {other}"))),
    };
    let name = text("name")?.ok_or_else(|| invalid("name is required"))?;
    let project = text("project")?;
    let action = match text("action")?.as_deref() {
        Some("start") => Action::Start {
            project: project.ok_or_else(|| invalid("start needs project"))?,
        },
        Some("finish") => Action::Finish {
            project,
            message: text("message")?
                .filter(|message| !message.trim().is_empty())
                .ok_or_else(|| invalid("finish needs a non-empty message for the squash commit"))?,
        },
        Some("drop") => Action::Drop { project },
        Some(other) => {
            return Err(invalid(format!(
                "action {other:?} is not start, finish or drop"
            )));
        }
        None => return Err(invalid("action is required")),
    };
    Ok((action, name))
}

fn worktree<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { call(hub, ctx, &args).await.map_err(bounded) })
}

async fn call(hub: &Arc<Hub>, ctx: &ToolCtx, args: &Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let (action, name) = parse(args)?;
    let session = Actor::Session(ctx.session_id.clone());
    match action {
        Action::Start { project } => {
            let step = apply(hub, session, WorktreeCommand::Start { project, name }).await?;
            let Performed::Added(added) = run(hub, step).await? else {
                unreachable!("an add effect answers with the added worktree");
            };
            Ok(ToolOutput::text(added.path))
        }
        Action::Finish { project, message } => {
            let step = apply(hub, session.clone(), WorktreeCommand::Finish { project, name }).await?;
            let located = step.located.clone();
            let expected_head = landing_head(hub, ctx, step)
                .await
                .map_err(|err| rejected(hub, &located.project, &located.name, err))?;
            let command = WorktreeCommand::Land {
                worktree_id: located.worktree_id,
                expected_head,
                message,
            };
            let step = apply(hub, session, command).await?;
            let Performed::Landed(commit) = run(hub, step).await? else {
                unreachable!("a land effect answers with the squash commit");
            };
            Ok(ToolOutput::text(commit))
        }
        Action::Drop { project } => {
            let step = apply(hub, session, WorktreeCommand::Drop { project, name }).await?;
            let located = step.located.clone();
            run(hub, step).await?;
            Ok(ToolOutput::text(format!(
                "dropped worktree {} of project {}",
                located.name, located.project
            )))
        }
    }
}

async fn landing_head(hub: &Arc<Hub>, ctx: &ToolCtx, step: Step) -> Result<String, ToolError> {
    let Step {
        located,
        requested_head,
        id,
        client,
        effect,
    } = step;
    let inspected = match perform(hub, id, client, effect).await {
        Ok(Performed::Inspected(inspected)) => inspected,
        Ok(other) => unreachable!("an inspect effect answered {other:?}"),
        Err(err) => {
            return match requested_head {
                Some(head) if err.code == NOT_FOUND => Ok(head),
                _ => Err(err),
            };
        }
    };
    if !ctx.permissions.contains(Permission::SpecWrite.name())
        && let Some(path) = inspected.changed_paths.iter().find(|path| touches_spec(path))
    {
        return Err(ToolError::new(
            SPEC_WRITE_DENIED,
            format!(
                "worktree {} changes {path} under {SPEC_DIR}; landing it needs the spec_write permission",
                located.name
            ),
        ));
    }
    Ok(inspected.head)
}

async fn apply(hub: &Arc<Hub>, actor: Actor, command: WorktreeCommand) -> Result<Step, ToolError> {
    let outcome = hub
        .domain()
        .apply(actor, Command::Worktree(command))
        .await
        .map_err(|err| refused(hub, err))?;
    let (located, requested_head) = match outcome.reply {
        Reply::Worktree(WorktreeReply::Finishing {
            located,
            requested_head,
        }) => (located, requested_head),
        Reply::Worktree(
            WorktreeReply::Started(located) | WorktreeReply::Landing(located) | WorktreeReply::Dropping(located),
        ) => (located, None),
        other => unreachable!("a worktree tool command answered {other:?}"),
    };
    match <[Effect; 1]>::try_from(outcome.effects) {
        Ok(
            [Effect {
                id,
                client,
                action: EffectAction::Worktree(effect),
            }],
        ) => Ok(Step {
            located,
            requested_head,
            id,
            client,
            effect,
        }),
        other => unreachable!("a worktree tool command yields one worktree effect, not {other:?}"),
    }
}

async fn run(hub: &Arc<Hub>, step: Step) -> Result<Performed, ToolError> {
    let Step {
        located,
        id,
        client,
        effect,
        ..
    } = step;
    perform(hub, id, client, effect)
        .await
        .map_err(|err| rejected(hub, &located.project, &located.name, err))
}

async fn perform(
    hub: &Arc<Hub>,
    effect_id: String,
    client: String,
    effect: WorktreeEffect,
) -> Result<Performed, ToolError> {
    let _lane = hub.project_lane(subject(&effect).0).await;
    match effect {
        WorktreeEffect::Add {
            worktree_id,
            project,
            name,
            base,
        } => {
            let body = WorktreeAdd {
                effect_id,
                project: project.clone(),
                name: name.clone(),
                base,
            };
            let added = match request::<WorktreeAdded>(hub, &client, "worktree_add", body).await {
                Ok(added) => added,
                Err(err) => {
                    let failed = Settled::AddFailed {
                        code: err.code.clone(),
                        message: err.message.clone(),
                    };
                    settle(hub, &client, worktree_id, failed).await?;
                    return Err(err);
                }
            };
            tracing::info!(
                event = "worktree.created",
                instance = %hub.instance(),
                project = %project,
                name = %name,
                path = %added.path,
                base = %added.base,
                branch = %added.branch,
                client = %client,
                worktree_id,
            );
            Ok(Performed::Added(added))
        }
        WorktreeEffect::Inspect {
            project, name, base, ..
        } => {
            let body = WorktreeInspect {
                effect_id,
                project,
                name,
                base,
            };
            let inspected = request::<WorktreeInspected>(hub, &client, "inspect", body).await?;
            Ok(Performed::Inspected(inspected))
        }
        WorktreeEffect::Land {
            worktree_id,
            project,
            name,
            target,
            expected_head,
            message,
        } => {
            let body = WorktreeLand {
                effect_id,
                project: project.clone(),
                name: name.clone(),
                worktree_id: worktree_id.to_string(),
                target,
                expected_head,
                message,
            };
            let landed = request::<WorktreeLanded>(hub, &client, "land", body).await?;
            let commit = landed.commit;
            let settled = Settled::Landed {
                commit: commit.clone(),
            };
            settle(hub, &client, worktree_id, settled).await?;
            tracing::info!(
                event = "worktree.landed",
                instance = %hub.instance(),
                project = %project,
                name = %name,
                commit = %commit,
                dir_removed = true,
                branch_deleted = true,
                worktree_id,
            );
            Ok(Performed::Landed(commit))
        }
        WorktreeEffect::Discard {
            worktree_id,
            project,
            name,
        } => {
            let body = WorktreeDiscard {
                effect_id,
                project: project.clone(),
                name: name.clone(),
            };
            let msg = Msg::new("project", "discard", body).map_err(proto_error)?;
            hub.request(&client, msg).await.map_err(proto_error)?;
            settle(hub, &client, worktree_id, Settled::Dropped).await?;
            tracing::info!(
                event = "worktree.discarded",
                instance = %hub.instance(),
                project = %project,
                name = %name,
                dir_removed = true,
                branch_deleted = true,
                worktree_id,
            );
            Ok(Performed::Discarded)
        }
    }
}

fn proto_error(err: ProtoError) -> ToolError {
    ToolError::new(&err.code, err.message)
}

async fn request<T: DeserializeOwned>(
    hub: &Arc<Hub>,
    client: &str,
    t: &str,
    body: impl Serialize,
) -> Result<T, ToolError> {
    let msg = Msg::new("project", t, body).map_err(proto_error)?;
    let reply = hub.request(client, msg).await.map_err(proto_error)?;
    reply.parse::<T>().map_err(proto_error)
}

async fn settle(hub: &Arc<Hub>, client: &str, worktree_id: i64, settled: Settled) -> Result<(), ToolError> {
    let reply = hub
        .domain()
        .apply_and_dispatch(
            hub,
            Actor::Client(client.to_string()),
            Command::Worktree(WorktreeCommand::Settle { worktree_id, settled }),
        )
        .await
        .map_err(|err| ToolError::new(&err.code, err.message))?;
    match reply {
        Reply::Worktree(WorktreeReply::Settled { notes }) => {
            announce(hub, &notes);
            Ok(())
        }
        other => unreachable!("a worktree settle answered {other:?}"),
    }
}

#[derive(Deserialize)]
struct Denied {
    project: String,
    name: String,
}

fn refused(hub: &Hub, err: EngineError) -> ToolError {
    let refusal = ToolError::new(&err.code, err.message);
    match err.details {
        Some(details) if refusal.code == AUTHZ_DENIED => {
            let Denied { project, name } = serde_json::from_value(details)
                .unwrap_or_else(|e| unreachable!("an AUTHZ_DENIED worktree refusal names the project and the worktree: {e}"));
            rejected(hub, &project, &name, refusal)
        }
        _ => refusal,
    }
}

fn rejected(hub: &Hub, project: &str, name: &str, err: ToolError) -> ToolError {
    tracing::warn!(
        event = "worktree.rejected",
        instance = %hub.instance(),
        project = %project,
        name = %name,
        code = %err.code,
        detail = %err.message,
    );
    err
}

fn bounded(err: ToolError) -> ToolError {
    let cap = tool_specs()
        .into_iter()
        .find(|spec| spec.name == TOOL)
        .expect("the worktree tool has a ToolSpec")
        .output_max_bytes;
    err.bounded(cap)
}
