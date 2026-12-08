use std::sync::Arc;

use ail_engine::zones::sessions::{
    Block, CLOSE_FAILED, ConfigChoice, ConfigEntry, ContextUsage, Exit, Injection, InputBlock, OpenedInfo, SessionsCommand,
    SessionsEffect, SessionsReply, ToolTiming, TurnEnd, TurnFailure, Usage,
};
use ail_engine::{Actor, Command, EngineError, Reply};
use ail_proto::fam::session as wire;
use ail_proto::fam::tool::MachineDir;
use ail_proto::{Msg, PROTO_DECODE_ERROR, ProtoError};
use serde::Deserialize;
use serde_json::Value;

use crate::hub::Hub;
use crate::push::DeltaKind;
use crate::zones::worktree::inspect_turn;

use super::announce;

const TURN_FAILED: &str = "TURN_FAILED";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Surviving {
    surviving_pids: Vec<u32>,
}

pub(super) async fn apply(hub: &Arc<Hub>, actor: Actor, command: SessionsCommand) -> Result<(String, Option<String>), EngineError> {
    match hub.domain().apply_and_dispatch(hub, actor, Command::Sessions(command)).await? {
        Reply::Sessions(SessionsReply::Applied {
            session_id,
            turn_id,
            notes,
        }) => {
            announce(hub, &notes);
            Ok((session_id, turn_id))
        }
        other => Err(EngineError::new("IO", format!("unexpected engine reply {other:?}"))),
    }
}

async fn settle(hub: &Arc<Hub>, client: &str, session_id: &str, command: SessionsCommand) {
    let what = match &command {
        SessionsCommand::Opened { .. } => "opened",
        SessionsCommand::OpenFailed { .. } => "open_failed",
        SessionsCommand::TurnEnded { .. } => "turn_ended",
        SessionsCommand::TurnFailed { .. } => "turn_failed",
        SessionsCommand::Closed { .. } => "closed",
        SessionsCommand::CloseFailed { .. } => "close_failed",
        SessionsCommand::ConfigApplied { .. } => "config_applied",
        SessionsCommand::ConfigFailed { .. } => "config_failed",
        SessionsCommand::Exited { .. } => "exited",
        _ => "command",
    };
    if let Err(err) = apply(hub, Actor::Client(client.to_string()), command).await {
        tracing::error!(
            event = "session.apply_failed",
            instance = %hub.instance(),
            client,
            session_id,
            command = what,
            code = %err.code,
            detail = %err.message,
        );
    }
}

async fn exchange(hub: &Arc<Hub>, client: &str, msg: Result<Msg, ProtoError>) -> Option<Result<Msg, ProtoError>> {
    let msg = match msg {
        Ok(msg) => msg,
        Err(err) => return Some(Err(err)),
    };
    tokio::select! {
        _ = hub.stopped() => None,
        result = hub.request(client, msg) => Some(result),
    }
}

fn effect_failed(hub: &Hub, client: &str, session_id: &str, effect: &str, err: &ProtoError) {
    tracing::warn!(
        event = "session.effect_failed",
        instance = %hub.instance(),
        client,
        session_id,
        effect,
        code = %err.code,
        detail = %err.message,
    );
}

fn block(block: wire::ChatBlock) -> Block {
    Block {
        kind: block.kind.name().to_string(),
        summary: block.summary,
        content: block.content,
    }
}

fn wire_inject(inject: &Injection) -> wire::Inject {
    wire::Inject {
        files: inject
            .files
            .iter()
            .map(|file| wire::InjectFile {
                path: file.path.clone(),
                text: file.text.clone(),
            })
            .collect(),
        items: inject
            .items
            .iter()
            .map(|item| wire::InjectItem {
                name: item.name.clone(),
                value: item.value.clone(),
            })
            .collect(),
        file_limit: inject.file_limit,
        total_limit: inject.total_limit,
    }
}

fn turn_end(end: wire::TurnEnd) -> TurnEnd {
    TurnEnd {
        stop_reason: end.stop_reason.name().to_string(),
        blocks: end.blocks.into_iter().map(block).collect(),
        raw: end.raw,
        usage: end.usage.map(|usage| Usage {
            input_tokens: usage.input_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            output_tokens: usage.output_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            cost_microusd: usage.cost_microusd,
        }),
        context: end.context.map(|context| ContextUsage {
            used: context.used,
            size: context.size,
        }),
        tool_spans: end
            .tool_spans
            .into_iter()
            .map(|span| ToolTiming {
                call_id: span.call_id,
                name: span.name,
                start_ms: span.start_ms,
                duration_ms: span.duration_ms,
                outcome: span.outcome.name().to_string(),
            })
            .collect(),
        report: end.report,
        duration_ms: end.duration_ms,
        ttft_ms: end.ttft_ms,
        process_alive: end.process_alive,
        injection: end.injection.map(block),
    }
}

fn config_entries(entries: Vec<wire::ConfigEntry>) -> Vec<ConfigEntry> {
    entries
        .into_iter()
        .map(|entry| ConfigEntry {
            id: entry.id,
            name: entry.name,
            category: entry.category.name().to_string(),
            current: entry.current,
            options: entry
                .options
                .into_iter()
                .map(|choice| ConfigChoice {
                    id: choice.id,
                    name: choice.name,
                })
                .collect(),
        })
        .collect()
}

fn wire_block(block: &InputBlock) -> wire::InputBlock {
    let kind = serde_json::from_value(Value::String(block.kind.clone()))
        .unwrap_or_else(|e| panic!("the engine made an input block of kind {:?}: {e}", block.kind));
    wire::InputBlock {
        kind,
        origin_kind: block.origin_kind.clone(),
        summary: block.summary.clone(),
        content: block.content.clone(),
    }
}

fn turn_failure(err: ProtoError) -> TurnFailure {
    let bare = |code: String, message: String| TurnFailure {
        code,
        message,
        reason: None,
        exit_code: None,
        signal: None,
        output_tail: String::new(),
        duration_ms: None,
        process_alive: None,
        injection: None,
    };
    match (err.code.as_str(), err.details) {
        (TURN_FAILED, Some(details)) => match serde_json::from_value::<wire::TurnFailure>(details) {
            Ok(failed) => TurnFailure {
                code: err.code,
                message: err.message,
                reason: Some(failed.reason),
                exit_code: failed.exit_code,
                signal: failed.signal,
                output_tail: failed.output_tail,
                duration_ms: Some(failed.duration_ms),
                process_alive: Some(failed.process_alive),
                injection: failed.injection.map(block),
            },
            Err(e) => bare(
                PROTO_DECODE_ERROR.to_string(),
                format!("{}; the TURN_FAILED details do not match: {e}", err.message),
            ),
        },
        _ => bare(err.code, err.message),
    }
}

fn close_failure(err: ProtoError) -> Result<(String, Vec<u32>), ProtoError> {
    if err.code != CLOSE_FAILED {
        return Err(err);
    }
    match err.details.clone().map(serde_json::from_value::<Surviving>) {
        Some(Ok(surviving)) => Ok((err.message, surviving.surviving_pids)),
        _ => Err(ProtoError::new(
            PROTO_DECODE_ERROR,
            format!("{}; the CLOSE_FAILED details do not name surviving_pids: {:?}", err.message, err.details),
        )),
    }
}

pub(crate) fn run_effect(hub: &Arc<Hub>, id: String, client: String, effect: SessionsEffect) {
    let task = hub.clone();
    match effect {
        SessionsEffect::Open {
            session_id,
            harness,
            settings,
            project,
            cwd,
            permissions,
            machines,
            plugin,
            resume,
        } => {
            let body = wire::Open {
                effect_id: id,
                session_id: session_id.clone(),
                harness,
                settings: wire::SessionSettings {
                    mode: settings.mode,
                    model: settings.model,
                    thinking: settings.thinking,
                },
                project,
                cwd,
                permissions,
                machines: machines
                    .into_iter()
                    .map(|machine| MachineDir {
                        name: machine.name,
                        cwd: machine.cwd,
                    })
                    .collect(),
                resume,
                plugin: plugin.map(|copy| wire::PluginFiles::new(copy.plugin, copy.snapshot, &copy.files)),
                resources: hub.domain().resource_rules(&client),
            };
            hub.spawn(async move {
                let Some(result) = exchange(&task, &client, Msg::new("session", "open", &body)).await else {
                    return;
                };
                let command = match result.and_then(|msg| msg.parse::<wire::Opened>()) {
                    Ok(opened) => SessionsCommand::Opened {
                        session_id: session_id.clone(),
                        opened: OpenedInfo {
                            external_session_id: opened.external_session_id,
                            cwd: opened.cwd,
                            interactive: opened.interactive,
                            boot_duration_ms: opened.boot_duration_ms,
                            process_alive: opened.process_alive,
                            configs: config_entries(opened.configs),
                        },
                    },
                    Err(err) => SessionsCommand::OpenFailed {
                        session_id: session_id.clone(),
                        code: err.code,
                        message: err.message,
                    },
                };
                settle(&task, &client, &session_id, command).await;
            });
        }
        SessionsEffect::Turn {
            session_id,
            turn_id,
            input,
            inspect,
        } => {
            let body = wire::Turn {
                effect_id: id,
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                blocks: input.blocks.iter().map(wire_block).collect(),
                script_input: input.script.clone(),
                inject: input.inject.as_ref().map(wire_inject),
            };
            hub.spawn(async move {
                let Some(result) = exchange(&task, &client, Msg::new("session", "turn", &body)).await else {
                    return;
                };
                let command = match result.and_then(|msg| msg.parse::<wire::TurnEnd>()) {
                    Ok(end) => {
                        let inspected = match inspect {
                            Some(inspect) => Some(inspect_turn(&task, &client, &turn_id, inspect).await),
                            None => None,
                        };
                        SessionsCommand::TurnEnded {
                            session_id: session_id.clone(),
                            turn_id,
                            input,
                            end: turn_end(end),
                            inspected,
                        }
                    }
                    Err(err) => SessionsCommand::TurnFailed {
                        session_id: session_id.clone(),
                        turn_id,
                        input,
                        failure: turn_failure(err),
                    },
                };
                settle(&task, &client, &session_id, command).await;
            });
        }
        SessionsEffect::Cancel { session_id, turn_id } => {
            let body = wire::Cancel {
                effect_id: id,
                session_id: session_id.clone(),
            };
            hub.spawn(async move {
                let Some(result) = exchange(&task, &client, Msg::new("session", "cancel", &body)).await else {
                    return;
                };
                if let Err(err) = result {
                    effect_failed(&task, &client, &session_id, &format!("cancel {turn_id}"), &err);
                }
            });
        }
        SessionsEffect::Configure {
            session_id,
            config_id,
            value,
        } => {
            let body = wire::Configure {
                effect_id: id.clone(),
                session_id: session_id.clone(),
                config_id,
                value,
            };
            hub.spawn(async move {
                let Some(result) = exchange(&task, &client, Msg::new("session", "configure", &body)).await else {
                    return;
                };
                let command = match result.and_then(|msg| msg.parse::<wire::Configured>()) {
                    Ok(configured) => SessionsCommand::ConfigApplied {
                        session_id: session_id.clone(),
                        change_id: id,
                        configs: config_entries(configured.configs),
                    },
                    Err(err) => {
                        effect_failed(&task, &client, &session_id, "configure", &err);
                        SessionsCommand::ConfigFailed {
                            session_id: session_id.clone(),
                            change_id: id,
                            code: err.code,
                            message: err.message,
                        }
                    }
                };
                settle(&task, &client, &session_id, command).await;
            });
        }
        SessionsEffect::Close { session_id } => {
            let body = wire::Close {
                effect_id: id,
                session_id: session_id.clone(),
            };
            hub.spawn(async move {
                let Some(result) = exchange(&task, &client, Msg::new("session", "close", &body)).await else {
                    return;
                };
                let command = match result.and_then(|msg| msg.parse::<wire::Closed>()) {
                    Ok(closed) => SessionsCommand::Closed {
                        session_id: session_id.clone(),
                        killed_pids: closed.killed_pids,
                    },
                    Err(err) => {
                        let (message, surviving_pids) = match close_failure(err) {
                            Ok(failed) => failed,
                            Err(err) => {
                                effect_failed(&task, &client, &session_id, "close", &err);
                                (format!("{}: {}", err.code, err.message), Vec::new())
                            }
                        };
                        SessionsCommand::CloseFailed {
                            session_id: session_id.clone(),
                            message,
                            surviving_pids,
                        }
                    }
                };
                settle(&task, &client, &session_id, command).await;
            });
        }
    }
}

pub(super) fn delta(hub: &Arc<Hub>, client: &str, msg: Msg) {
    match msg.parse::<wire::Delta>() {
        Ok(delta) => {
            let kind = match delta.kind {
                wire::DeltaKind::Text => DeltaKind::Text,
                wire::DeltaKind::Thought => DeltaKind::Thought,
                wire::DeltaKind::Tool => DeltaKind::Tool,
            };
            hub.push().delta(delta.session_id, delta.turn_id, kind, delta.text);
        }
        Err(err) => tracing::warn!(
            event = "link.protocol_violation",
            instance = %hub.instance(),
            client,
            code = %err.code,
            fam = "session",
            t = "delta",
            detail = %err.message,
        ),
    }
}

pub(super) fn exited(hub: &Arc<Hub>, client: &str, msg: Msg) {
    let exited = match msg.parse::<wire::Exited>() {
        Ok(exited) => exited,
        Err(err) => {
            tracing::warn!(
                event = "link.protocol_violation",
                instance = %hub.instance(),
                client,
                code = %err.code,
                fam = "session",
                t = "exited",
                detail = %err.message,
            );
            return;
        }
    };
    let task = hub.clone();
    let client = client.to_string();
    hub.spawn(async move {
        let session_id = exited.session_id.clone();
        let command = SessionsCommand::Exited {
            session_id: exited.session_id,
            exit: Exit {
                exit_code: exited.exit_code,
                signal: exited.signal,
                output_tail: exited.output_tail,
                surviving_pids: exited.surviving_pids,
            },
        };
        settle(&task, &client, &session_id, command).await;
    });
}
