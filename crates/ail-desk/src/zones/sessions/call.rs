use std::sync::Arc;

use ail_engine::zones::sessions::{SessionsCommand, SessionsReply};
use ail_engine::{Actor, Command, INVALID_ARGUMENT, Reply};
use ail_tools::{ToolCtx, ToolError, ToolOutput};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use crate::hub::Hub;
use crate::zones::Tools;

use super::announce;

const TOOL: &str = "assistant_call";
const PARAMS: [&str; 3] = ["preset", "request", "paths"];

pub(super) fn tools() -> Tools {
    vec![(TOOL, assistant_call)]
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn parse(args: &Map<String, Value>) -> Result<SessionsCommand, ToolError> {
    if let Some(unknown) = args.keys().find(|key| !PARAMS.contains(&key.as_str())) {
        return Err(invalid(format!("unknown parameter {unknown:?}; {TOOL} takes {PARAMS:?}")));
    }
    let text = |key: &str| match args.get(key) {
        Some(Value::String(value)) => Ok(value.clone()),
        Some(other) => Err(invalid(format!("{key} must be a string, not {other}"))),
        None => Err(invalid(format!("{key} is required"))),
    };
    let paths = match args.get("paths") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(path) => Ok(path.clone()),
                other => Err(invalid(format!("paths must hold strings, not {other}"))),
            })
            .collect::<Result<_, _>>()?,
        Some(other) => return Err(invalid(format!("paths must be a list of strings, not {other}"))),
    };
    Ok(SessionsCommand::Call {
        preset: text("preset")?,
        request: text("request")?,
        paths,
    })
}

fn assistant_call<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        let command = parse(&args)?;
        let actor = Actor::Session(ctx.session_id.clone());
        match hub.domain().apply_and_dispatch(hub, actor, Command::Sessions(command)).await {
            Ok(Reply::Sessions(SessionsReply::Called {
                session_id,
                call_id,
                notes,
            })) => {
                announce(hub, &notes);
                Ok(ToolOutput::text(
                    json!({ "session_id": session_id, "call_id": call_id }).to_string(),
                ))
            }
            Ok(other) => Err(ToolError::new("IO", format!("unexpected engine reply {other:?}"))),
            Err(err) => {
                let detail = |key: &str| err.details.as_ref().and_then(|d| d.get(key)).cloned().unwrap_or(Value::Null);
                tracing::warn!(
                    event = "session.rejected",
                    instance = %hub.instance(),
                    owner = "session",
                    role_class = %detail("role_class"),
                    code = %err.code,
                    permission = %detail("permission"),
                    detail = %err.message,
                );
                Err(ToolError::new(&err.code, err.message))
            }
        }
    })
}
