use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use ail_proto::fam::tool::Exec;
use ail_proto::{ErrBody, Msg, Request};
use ail_tools::{
    AUTHZ_DENIED, HOST_PARAM, MachineDir, MachineSet, ToolCtx, ToolError, ToolExec, ToolOutput,
    WorkspaceCall, authorize, tool_result, tool_specs,
};

use crate::daemon::Running;
use crate::error::INVALID_ARGUMENT;
use crate::mcp::within;
use crate::zones::{Messages, Receive};

const HUMAN_TOOL: &str = "view";

pub(super) fn messages() -> Messages {
    vec![(("tool", "exec"), Receive::Request(exec))]
}

fn exec(running: &Arc<Running>, request: Request) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: Exec = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let effect_id = body.effect_id.clone();
        let outcome = tokio::select! {
            _ = running.cancel.cancelled() => return,
            outcome = running.ledger.run(&effect_id, || answer(running.clone(), body)) => outcome,
        };
        running.answer(request, outcome);
    });
}

async fn answer(running: Arc<Running>, body: Exec) -> Result<Msg, ErrBody> {
    let started = Instant::now();
    let session_id = body.session_id.clone();
    let tool = body.tool.clone();
    let outcome = execute(&running, body).await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        event = "mcp.tool_call",
        instance = %running.config.instance,
        session_id = session_id.as_deref().unwrap_or("-"),
        tool = %tool,
        host = %running.hello.client_name,
        via = "tool.exec",
        precision = "exact",
        duration_ms,
        outcome = outcome.as_ref().err().map_or("ok", |err| err.code.as_str()),
    );
    Msg::new("tool", "result", tool_result(outcome)).map_err(|e| e.body())
}

async fn execute(running: &Running, body: Exec) -> Result<ToolOutput, ToolError> {
    let Exec {
        session_id,
        tool,
        mut args,
        cwd,
        permissions,
        resources,
        ..
    } = body;
    let here = running.hello.client_name.clone();
    running.tools.set_resources(&resources)?;
    if session_id.is_none() && tool != HUMAN_TOOL {
        return Err(denied(running, None, &tool, format!("a person without a session may run only {HUMAN_TOOL}, not {tool}")));
    }
    if !args.contains_key(HOST_PARAM) {
        return Err(denied(
            running,
            session_id.as_deref(),
            &tool,
            format!("tool.exec names no host, so {here} cannot check that the call is meant for it"),
        ));
    }
    if !Path::new(&cwd).is_absolute() {
        return Err(ToolError::new(
            INVALID_ARGUMENT,
            format!("tool.exec names {cwd:?} as the directory on {here}, which is not an absolute path"),
        ));
    }
    let ctx = ToolCtx {
        session_id: session_id.clone().unwrap_or_default(),
        machine_set: MachineSet::new(MachineDir { name: here, cwd }, Vec::new())?,
        permissions: permissions.into_iter().collect(),
    };
    let specs = tool_specs();
    let authorized = authorize(&specs, &ctx, &tool, &mut args)
        .map_err(|err| denied(running, session_id.as_deref(), &tool, err.message))?;
    match authorized.spec.exec {
        ToolExec::Daemon(_) => {
            let call = WorkspaceCall { tool, args };
            running
                .tools
                .call(&ctx, call)
                .await
                .and_then(|output| within(authorized.spec, output))
        }
        ToolExec::Desk => Err(denied(
            running,
            session_id.as_deref(),
            &tool,
            format!("{tool} runs on the Desk, not through tool.exec"),
        )),
    }
}

fn denied(running: &Running, session_id: Option<&str>, tool: &str, reason: String) -> ToolError {
    tracing::warn!(
        event = "mcp.authz_denied",
        instance = %running.config.instance,
        session_id = session_id.unwrap_or("-"),
        tool,
        reason = %reason,
    );
    ToolError::new(AUTHZ_DENIED, reason)
}
