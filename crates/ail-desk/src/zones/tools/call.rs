use std::sync::Arc;

use ail_proto::fam::tool::ToolCall;
use ail_proto::{Msg, Request};
use ail_tools::{AUTHZ_DENIED, ToolError, ToolExec, ToolOutput, authorize, tool_result, tool_specs};

use crate::hub::Hub;
use crate::zones::{Messages, Receive};

use super::machines;
use super::session::session;

pub(super) fn messages() -> Messages {
    vec![(("tool", "call"), Receive::Request(call))]
}

fn call(hub: &Arc<Hub>, client: &str, request: Request) {
    let (hub_task, client) = (hub.clone(), client.to_string());
    hub.spawn(async move {
        let call = match request.msg.parse::<ToolCall>() {
            Ok(call) => call,
            Err(err) => {
                hub_task.replied(&client, request.fail(err.body()));
                return;
            }
        };
        let result = tool_result(run(&hub_task, &client, call).await);
        let sent = Msg::new("tool", "result", result).and_then(|msg| request.reply(msg));
        hub_task.replied(&client, sent);
    });
}

async fn run(hub: &Arc<Hub>, client: &str, call: ToolCall) -> Result<ToolOutput, ToolError> {
    let ToolCall {
        session_id,
        tool,
        mut args,
    } = call;
    let ctx = session(hub, &session_id).await?;
    let specs = tool_specs();
    let checked = if ctx.machine_set.home() == client {
        authorize(&specs, &ctx, &tool, &mut args)
    } else {
        Err(ToolError::new(
            AUTHZ_DENIED,
            format!(
                "session {session_id} lives on {}, not on {client}",
                ctx.machine_set.home()
            ),
        ))
    };
    let authorized = checked.inspect_err(|err| {
        tracing::warn!(
            event = "mcp.authz_denied",
            instance = %hub.instance(),
            session_id = %session_id,
            tool = %tool,
            reason = %err.message,
        );
    })?;
    match authorized.spec.exec {
        ToolExec::Desk => hub.call_tool(&ctx, &tool, args).await,
        ToolExec::Daemon(_) => machines::exec(hub, &ctx, &authorized.host, &tool, args).await,
    }
}
