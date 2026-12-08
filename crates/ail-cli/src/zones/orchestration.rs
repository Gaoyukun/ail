use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ail_proto::{ErrBody, post_json};
use clap::Subcommand;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpStream;

use crate::runner;

const EVENTS_PATH: &str = "/api/events";

#[derive(Debug, Subcommand)]
pub enum OrchestrationCommand {
    Event {
        #[command(subcommand)]
        command: EventCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum EventCommand {
    Emit {
        #[arg(long, value_name = "ADDR")]
        control: String,
        #[arg(long, value_name = "NAME")]
        plugin: String,
        #[arg(long, value_name = "KIND")]
        kind: String,
        #[arg(long, value_name = "TEXT")]
        summary: String,
        #[arg(long, value_name = "FILE")]
        payload_file: Option<PathBuf>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
    },
}

#[derive(Deserialize)]
struct Queued {
    id: i64,
}

pub(crate) fn run(command: OrchestrationCommand) -> ExitCode {
    let OrchestrationCommand::Event {
        command:
            EventCommand::Emit {
                control,
                plugin,
                kind,
                summary,
                payload_file,
                idempotency_key,
            },
    } = command;
    runner::run(|_, runtime| {
        let payload = payload_file.map(|path| read_payload(&path)).transpose()?;
        let body = json!({
            "plugin": plugin,
            "kind": kind,
            "summary": summary,
            "payload": payload,
            "idempotency_key": idempotency_key,
        });
        let queued = runtime.block_on(emit(&control, &body))?;
        println!("id: {}", queued.id);
        Ok(())
    })
}

fn read_payload(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("IO: read the payload file {}: {e}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("INVALID_ARGUMENT: the payload file {} is not JSON: {e}", path.display()))
}

async fn emit(control: &str, body: &Value) -> Result<Queued, String> {
    let tcp = TcpStream::connect(control)
        .await
        .map_err(|e| format!("IO: connect to the control plane {control}: {e}"))?;
    let response = post_json(tcp, control, EVENTS_PATH, body)
        .await
        .map_err(|e| format!("IO: {e}"))?;
    if response.status != 200 {
        let err: ErrBody = serde_json::from_value(response.body.clone()).map_err(|e| {
            format!(
                "IO: POST {EVENTS_PATH} answered HTTP {} with an unexpected body ({e}): {}",
                response.status, response.body
            )
        })?;
        return Err(format!("{}: {}", err.code, err.message));
    }
    serde_json::from_value(response.body)
        .map_err(|e| format!("IO: POST {EVENTS_PATH} answered with an unexpected body: {e}"))
}
