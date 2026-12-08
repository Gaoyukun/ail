use std::sync::Arc;

use ail_config::UNKNOWN_CLIENT;
use ail_proto::fam::tool::{Exec, ToolResult};
use ail_proto::{Msg, ProtoError};
use ail_store::{HotDb, StoreError};
use ail_tools::{AUTHZ_DENIED, HOST_PARAM, ToolCtx, ToolError, ToolOutput, tool_outcome, tool_result};
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::api::{ControlApi, error};
use crate::config::Plane::Control;
use crate::hub::{CLIENT_OFFLINE, Hub, INVALID_ARGUMENT, new_effect_id};
use crate::routes::{Handler, Route, route};

const HUMAN_TOOL: &str = "view";
const HUMAN_PERMISSION: &str = "workspace_read";
const TOOL_NOT_ALLOWED: &str = "TOOL_NOT_ALLOWED";

pub(super) fn routes() -> Vec<Route> {
    vec![route("/api/tools/call", &[Control], Handler::Control(post(human_call)))]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HumanCall {
    host: String,
    tool: String,
    arguments: Map<String, Value>,
}

fn failed(err: ProtoError) -> ToolError {
    ToolError::new(&err.code, err.message)
}

pub(super) async fn exec(
    hub: &Arc<Hub>,
    ctx: &ToolCtx,
    host: &str,
    tool: &str,
    args: Map<String, Value>,
) -> Result<ToolOutput, ToolError> {
    let cwd = ctx.machine_set.cwd(host).ok_or_else(|| {
        ToolError::new(
            AUTHZ_DENIED,
            format!("host {host} is not in the machine set {:?} of session {}", ctx.machine_set.names(), ctx.session_id),
        )
    })?;
    if hub.roster().home(host).is_none() {
        return Err(ToolError::new(
            CLIENT_OFFLINE,
            format!("client {host} is not connected, so {tool} cannot run there"),
        ));
    }
    let exec = Exec {
        effect_id: new_effect_id().map_err(failed)?,
        session_id: Some(ctx.session_id.clone()),
        tool: tool.to_string(),
        args,
        cwd: cwd.to_string(),
        permissions: ctx.permissions.iter().cloned().collect(),
        resources: hub.domain().resource_rules(host),
    };
    send(hub, host, exec).await
}

async fn send(hub: &Arc<Hub>, host: &str, mut exec: Exec) -> Result<ToolOutput, ToolError> {
    exec.args.insert(HOST_PARAM.to_string(), Value::String(host.to_string()));
    let tool = exec.tool.clone();
    let msg = Msg::new("tool", "exec", &exec).map_err(failed)?;
    let result: ToolResult = hub.request(host, msg).await.map_err(failed)?.parse().map_err(failed)?;
    tool_outcome(result, &tool, &format!("client {host}"))
}

async fn joined(hub: &Hub, host: &str) -> Result<bool, StoreError> {
    let name = host.to_string();
    hub.store()
        .read(HotDb::Desk, move |conn| {
            conn.query_row(
                "SELECT 1 FROM clients WHERE name = ?1 AND state != 'left'",
                params![name],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(StoreError::from)
        })
        .await
        .map(|found| found.is_some())
}

async fn human_call(State(api): State<Arc<ControlApi>>, parsed: Result<Json<HumanCall>, JsonRejection>) -> Response {
    let call = match parsed {
        Ok(Json(call)) => call,
        Err(e) => return error(StatusCode::BAD_REQUEST, INVALID_ARGUMENT, e.body_text()),
    };
    if call.tool != HUMAN_TOOL {
        return error(
            StatusCode::BAD_REQUEST,
            TOOL_NOT_ALLOWED,
            format!("POST /api/tools/call runs only {HUMAN_TOOL}, not {}", call.tool),
        );
    }
    match joined(&api.hub, &call.host).await {
        Ok(true) => {}
        Ok(false) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                UNKNOWN_CLIENT,
                format!("no joined client named {}", call.host),
            );
        }
        Err(err) => return error(StatusCode::INTERNAL_SERVER_ERROR, err.code(), err.to_string()),
    }
    let Some(home) = api.hub.roster().home(&call.host) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CLIENT_OFFLINE,
            format!("client {} is not connected", call.host),
        );
    };
    let effect_id = match new_effect_id() {
        Ok(effect_id) => effect_id,
        Err(err) => return error(StatusCode::INTERNAL_SERVER_ERROR, &err.code, err.message),
    };
    let exec = Exec {
        effect_id,
        session_id: None,
        tool: call.tool,
        args: call.arguments,
        cwd: home,
        permissions: vec![HUMAN_PERMISSION.to_string()],
        resources: api.hub.domain().resource_rules(&call.host),
    };
    Json(tool_result(send(&api.hub, &call.host, exec).await)).into_response()
}
