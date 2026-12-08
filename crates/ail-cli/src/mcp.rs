use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ail_daemon::{MCP_FRAME_MAX_BYTES, McpFrame, read_frame, write_frame};
use ail_harness::{MCP_ENDPOINT_ENV, SESSION_AUTH_ENV};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

const TOOL_TIMEOUT: Duration = Duration::from_secs(55);
const INTERNAL_ERROR: i64 = -32603;

struct Daemon {
    addr: SocketAddr,
    auth: String,
}

fn env_text(name: &str) -> Result<String, String> {
    std::env::var_os(name)
        .ok_or_else(|| format!("{name} is not set; the Harness starts ail mcp with it"))?
        .into_string()
        .map_err(|raw: OsString| format!("{name} is not UTF-8: {raw:?}"))
}

impl Daemon {
    fn from_env() -> Result<Daemon, String> {
        let endpoint = env_text(MCP_ENDPOINT_ENV)?;
        let auth = env_text(SESSION_AUTH_ENV)?;
        let addr: SocketAddr = endpoint
            .parse()
            .map_err(|e| format!("{MCP_ENDPOINT_ENV} {endpoint:?} is not an address: {e}"))?;
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err(format!(
                "{MCP_ENDPOINT_ENV} {endpoint:?} must be a port on the loopback interface"
            ));
        }
        Ok(Daemon { addr, auth })
    }

    async fn exchange(&self, frame: &[u8]) -> Result<Value, String> {
        let mut stream = TcpStream::connect(self.addr)
            .await
            .map_err(|e| format!("connect to the local Daemon at {}: {e}", self.addr))?;
        write_frame(&mut stream, frame)
            .await
            .map_err(|e| format!("send to the local Daemon at {}: {e}", self.addr))?;
        let answer = read_frame(&mut stream)
            .await
            .map_err(|e| format!("read the answer of the local Daemon at {}: {e}", self.addr))?;
        serde_json::from_slice(&answer)
            .map_err(|e| format!("the local Daemon at {} answered no JSON: {e}", self.addr))
    }

    async fn forward(&self, message: Value) -> Value {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let call = message.get("method").and_then(Value::as_str) == Some("tools/call");
        let failed = |code: &str, reason: String| {
            let text = format!("{code}: {reason}");
            if call {
                response(id.clone(), json!({ "content": [{ "type": "text", "text": text }], "isError": true }))
            } else {
                rpc_error(id.clone(), INTERNAL_ERROR, text)
            }
        };
        let frame = serde_json::to_vec(&McpFrame {
            auth: self.auth.clone(),
            message,
        })
        .expect("a JSON-RPC request encodes");
        if frame.len() > MCP_FRAME_MAX_BYTES {
            return failed(
                "INVALID_ARGUMENT",
                format!("the request is over the {MCP_FRAME_MAX_BYTES}-byte frame limit"),
            );
        }
        match timeout(TOOL_TIMEOUT, self.exchange(&frame)).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(reason)) => failed("DAEMON_UNREACHABLE", reason),
            Err(_) => failed(
                "TOOL_TIMEOUT",
                format!("the local Daemon did not answer within {} seconds", TOOL_TIMEOUT.as_secs()),
            ),
        }
    }
}

pub(crate) fn run() -> ExitCode {
    let daemon = match Daemon::from_env() {
        Ok(daemon) => daemon,
        Err(reason) => {
            eprintln!("error: {reason}");
            return ExitCode::from(2);
        }
    };
    let served = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("start the tokio runtime: {e}"))
        .and_then(|runtime| runtime.block_on(serve(Arc::new(daemon))));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("error: {reason}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(daemon: Arc<Daemon>) -> Result<(), String> {
    let (tx, mut input) = mpsc::channel(32);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let failed = line.is_err();
            if tx.blocking_send(line).is_err() || failed {
                break;
            }
        }
    });
    let mut calls = JoinSet::new();
    loop {
        let answer = tokio::select! {
            biased;
            line = input.recv() => {
                let Some(line) = line else { return Ok(()) };
                let line = line.map_err(|e| format!("read MCP stdin: {e}"))?;
                if line.trim().is_empty() {
                    continue;
                }
                let message: Value = match serde_json::from_str(&line) {
                    Ok(message) => message,
                    Err(e) => {
                        write(rpc_error(Value::Null, -32700, format!("parse error: {e}")))?;
                        continue;
                    }
                };
                let Some(id) = message.get("id").cloned() else {
                    if message.get("method").and_then(Value::as_str).is_none() {
                        write(rpc_error(Value::Null, -32600, "invalid MCP request"))?;
                    }
                    continue;
                };
                if message["jsonrpc"] != "2.0" {
                    write(rpc_error(id, -32600, "expected a JSON-RPC 2.0 request"))?;
                    continue;
                }
                match message["method"].as_str() {
                    Some("initialize") => response(id, initialize(&message)),
                    Some("ping") => response(id, json!({})),
                    Some("resources/list") => response(id, json!({ "resources": [] })),
                    Some("resources/templates/list") => response(id, json!({ "resourceTemplates": [] })),
                    Some("prompts/list") => response(id, json!({ "prompts": [] })),
                    Some("tools/list" | "tools/call") => {
                        let daemon = daemon.clone();
                        calls.spawn(async move { daemon.forward(message).await });
                        continue;
                    }
                    Some(method) => rpc_error(id, -32601, format!("unknown method {method}")),
                    None => rpc_error(id, -32600, "expected method"),
                }
            }
            Some(answer) = calls.join_next(), if !calls.is_empty() => {
                answer.map_err(|e| format!("an MCP call task failed: {e}"))?
            }
        };
        write(answer)?;
    }
}

fn initialize(request: &Value) -> Value {
    let protocol = request
        .pointer("/params/protocolVersion")
        .and_then(Value::as_str)
        .filter(|version| {
            matches!(
                *version,
                "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
            )
        })
        .unwrap_or("2025-11-25");
    json!({
        "protocolVersion": protocol,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "ail", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn write(answer: Value) -> Result<(), String> {
    let mut wire = serde_json::to_vec(&answer).expect("a JSON-RPC answer encodes");
    wire.push(b'\n');
    let mut output = io::stdout().lock();
    output
        .write_all(&wire)
        .and_then(|()| output.flush())
        .map_err(|e| format!("write MCP stdout: {e}"))
}
