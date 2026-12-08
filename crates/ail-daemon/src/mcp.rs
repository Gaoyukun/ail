use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ail_proto::fam::tool::{ToolCall, ToolResult};
use ail_proto::{LINK_CLOSED, Link, Msg};
use ail_tools::{
    ContentBlock, HOST_PARAM, ToolCtx, ToolError, ToolExec, ToolHost, ToolOutput, ToolSpec,
    WorkspaceCall, authorize, listing, tool_outcome, tool_specs, visible,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::error::{DaemonError, INVALID_ARGUMENT};
use crate::tokens::SessionTokens;

pub const MCP_FRAME_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const UNAUTHORIZED: &str = "UNAUTHORIZED";
pub const TOOL_RESULT_TOO_LARGE: &str = "TOOL_RESULT_TOO_LARGE";
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpFrame {
    pub auth: String,
    pub message: Value,
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Vec<u8>> {
    let len = reader.read_u32().await? as usize;
    if len > MCP_FRAME_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a frame of {len} bytes exceeds the {MCP_FRAME_MAX_BYTES}-byte limit"),
        ));
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).await?;
    Ok(bytes)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MCP_FRAME_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "a frame of {} bytes exceeds the {MCP_FRAME_MAX_BYTES}-byte limit",
                bytes.len()
            ),
        ));
    }
    let len = u32::try_from(bytes.len()).expect("the frame limit fits in u32");
    writer.write_u32(len).await?;
    writer.write_all(bytes).await?;
    writer.flush().await
}

pub trait DeskTools: Send + Sync {
    fn call<'a>(
        &'a self,
        ctx: &'a ToolCtx,
        tool: &'a str,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>>;
}

#[derive(Default)]
pub struct LinkDesk {
    link: Mutex<Option<Link>>,
}

impl LinkDesk {
    pub fn new() -> LinkDesk {
        LinkDesk::default()
    }

    pub fn attach(&self, link: Option<Link>) {
        *self.link.lock().expect("link desk mutex poisoned") = link;
    }

    async fn forward(
        &self,
        ctx: &ToolCtx,
        tool: &str,
        args: Map<String, Value>,
    ) -> Result<ToolOutput, ToolError> {
        let link = self
            .link
            .lock()
            .expect("link desk mutex poisoned")
            .clone()
            .ok_or_else(|| {
                ToolError::new(
                    LINK_CLOSED,
                    format!("{tool} runs on the Desk, and this Daemon is not linked to it"),
                )
            })?;
        let call = ToolCall {
            session_id: ctx.session_id.clone(),
            tool: tool.to_string(),
            args,
        };
        let failed = |err: ail_proto::ProtoError| ToolError::new(&err.code, err.message);
        let msg = Msg::new("tool", "call", call).map_err(failed)?;
        let result: ToolResult = link.request(msg).await.map_err(failed)?.parse().map_err(failed)?;
        tool_outcome(result, tool, "the Desk")
    }
}

impl DeskTools for LinkDesk {
    fn call<'a>(
        &'a self,
        ctx: &'a ToolCtx,
        tool: &'a str,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(self.forward(ctx, tool, args))
    }
}

pub struct McpEndpoint {
    addr: SocketAddr,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

struct Plane {
    instance: String,
    tokens: SessionTokens,
    specs: Vec<ToolSpec>,
    tools: Arc<ToolHost>,
    desk: Arc<dyn DeskTools>,
}

impl McpEndpoint {
    pub async fn start(
        instance: impl Into<String>,
        tokens: SessionTokens,
        tools: Arc<ToolHost>,
        desk: Arc<dyn DeskTools>,
    ) -> Result<McpEndpoint, DaemonError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| DaemonError::io("bind the MCP endpoint on 127.0.0.1", e))?;
        let addr = listener
            .local_addr()
            .map_err(|e| DaemonError::io("read the MCP endpoint address", e))?;
        let plane = Arc::new(Plane {
            instance: instance.into(),
            tokens,
            specs: tool_specs(),
            tools,
            desk,
        });
        let cancel = CancellationToken::new();
        let tasks = TaskTracker::new();
        tasks.spawn(accept(listener, plane, cancel.clone(), tasks.clone()));
        Ok(McpEndpoint {
            addr,
            cancel,
            tasks,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn shutdown(&self) {
        self.cancel.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
}

async fn accept(
    listener: TcpListener,
    plane: Arc<Plane>,
    cancel: CancellationToken,
    tasks: TaskTracker,
) {
    loop {
        let accepted = tokio::select! {
            _ = cancel.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(
                    event = "mcp.accept_failed",
                    instance = %plane.instance,
                    detail = %err,
                );
                continue;
            }
        };
        let (plane, cancel) = (plane.clone(), cancel.clone());
        tasks.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                () = plane.serve(stream, peer) => {}
            }
        });
    }
}

impl Plane {
    async fn serve(&self, mut stream: TcpStream, peer: SocketAddr) {
        let reply = match read_frame(&mut stream).await {
            Ok(bytes) => self.answer(&bytes, peer).await,
            Err(err) => {
                tracing::warn!(
                    event = "mcp.frame_failed",
                    instance = %self.instance,
                    peer = %peer,
                    detail = %err,
                );
                return;
            }
        };
        let bytes = serde_json::to_vec(&reply).expect("a JSON-RPC response encodes");
        if let Err(err) = write_frame(&mut stream, &bytes).await {
            tracing::warn!(
                event = "mcp.frame_failed",
                instance = %self.instance,
                peer = %peer,
                detail = %err,
            );
        }
    }

    async fn answer(&self, bytes: &[u8], peer: SocketAddr) -> Value {
        let frame: McpFrame = match serde_json::from_slice(bytes) {
            Ok(frame) => frame,
            Err(err) => {
                return rpc_error(Value::Null, INVALID_REQUEST, format!("not an MCP frame: {err}"));
            }
        };
        let id = frame.message.get("id").cloned().unwrap_or(Value::Null);
        let Some(ctx) = self.tokens.resolve(&frame.auth) else {
            tracing::warn!(event = "mcp.unauthorized", instance = %self.instance, peer = %peer);
            return rpc_error(
                id,
                INVALID_REQUEST,
                format!("{UNAUTHORIZED}: the session token is missing, wrong or of an ended session"),
            );
        };
        match frame.message.get("method").and_then(Value::as_str) {
            Some("tools/list") => {
                let tools: Vec<Value> = self
                    .specs
                    .iter()
                    .filter(|spec| visible(spec, &ctx))
                    .map(|spec| listing(spec, &ctx))
                    .collect();
                response(id, json!({ "tools": tools }))
            }
            Some("tools/call") => {
                let Some(tool) = frame.message.pointer("/params/name").and_then(Value::as_str)
                else {
                    return rpc_error(id, INVALID_PARAMS, "tools/call needs params.name");
                };
                let outcome = match frame.message.pointer("/params/arguments") {
                    None | Some(Value::Null) => self.call(&ctx, tool, Map::new()).await,
                    Some(Value::Object(args)) => self.call(&ctx, tool, args.clone()).await,
                    Some(other) => Err(ToolError::new(
                        INVALID_ARGUMENT,
                        format!("arguments must be an object, not {other}"),
                    )),
                };
                response(id, tool_result(outcome))
            }
            Some(method) => rpc_error(
                id,
                METHOD_NOT_FOUND,
                format!("the Daemon answers tools/list and tools/call, not {method}"),
            ),
            None => rpc_error(id, INVALID_REQUEST, "the request has no method"),
        }
    }

    async fn call(
        &self,
        ctx: &ToolCtx,
        tool: &str,
        mut args: Map<String, Value>,
    ) -> Result<ToolOutput, ToolError> {
        let authorized = authorize(&self.specs, ctx, tool, &mut args).inspect_err(|err| {
            tracing::warn!(
                event = "mcp.authz_denied",
                instance = %self.instance,
                session_id = %ctx.session_id,
                tool,
                reason = %err.message,
            );
        })?;
        let (spec, host) = (authorized.spec, authorized.host);
        let started = Instant::now();
        let outcome = match spec.exec {
            ToolExec::Daemon(_) if host == ctx.machine_set.home() => {
                let call = WorkspaceCall {
                    tool: tool.to_string(),
                    args,
                };
                self.tools.call(ctx, call).await
            }
            ToolExec::Daemon(_) => {
                args.insert(HOST_PARAM.to_string(), Value::String(host.clone()));
                self.desk.call(ctx, tool, args).await
            }
            ToolExec::Desk => self.desk.call(ctx, tool, args).await,
        }
        .and_then(|output| within(spec, output));
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let code = outcome.as_ref().err().map_or("ok", |err| err.code.as_str());
        tracing::info!(
            event = "mcp.tool_call",
            instance = %self.instance,
            session_id = %ctx.session_id,
            tool,
            host = %host,
            precision = "exact",
            duration_ms,
            outcome = code,
        );
        outcome
    }
}

pub(crate) fn within(spec: &ToolSpec, output: ToolOutput) -> Result<ToolOutput, ToolError> {
    let text: usize = output
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.len(),
            ContentBlock::Image { .. } => 0,
        })
        .sum();
    if text > spec.output_max_bytes {
        return Err(ToolError::new(
            TOOL_RESULT_TOO_LARGE,
            format!(
                "{} returned {text} bytes of text, over its {}-byte limit",
                spec.name, spec.output_max_bytes
            ),
        ));
    }
    Ok(output)
}

fn tool_result(outcome: Result<ToolOutput, ToolError>) -> Value {
    match outcome {
        Ok(output) => json!({ "content": output.content, "isError": false }),
        Err(err) => json!({
            "content": [{ "type": "text", "text": err.to_string() }],
            "isError": true,
        }),
    }
}

fn response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}
