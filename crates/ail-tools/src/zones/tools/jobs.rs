use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use crate::ctx::ToolCtx;
use crate::host::ToolHost;
use crate::output::{ToolError, ToolOutput};
use crate::spec::{HostParam, ToolExec, ToolSpec};

const WORKSPACE_WRITE: &str = "workspace_write";
const JOB_MAX_BYTES: usize = 16384;

fn run<'a>(
    host: &'a ToolHost,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    host.jobs()
        .run(ctx, args, host.resources(), JOB_MAX_BYTES)
        .boxed()
}

fn job<'a>(
    host: &'a ToolHost,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    host.jobs().job(ctx, args, JOB_MAX_BYTES).boxed()
}

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "run",
            permission: WORKSPACE_WRITE,
            description: "Run a non-interactive shell command (PowerShell on Windows, Bash on Linux; stdin \
                          closed). Returns merged stdout+stderr and exit code. Waits up to wait_s (default 30, \
                          max 45); if still running, converts to a background job and returns its job_id. \
                          Long output returns only its tail plus the log_path of the full log."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Command string in the target host's shell." },
                    "wait_s": { "type": "integer", "minimum": 0, "maximum": 45, "description": "Seconds to wait before moving to background (default 30, max 45)." },
                    "cwd": { "type": "string", "description": "Optional working directory relative to the session's working directory." }
                },
                "required": ["command"]
            }),
            host: HostParam::Multi,
            output_max_bytes: JOB_MAX_BYTES,
            exec: ToolExec::Daemon(run),
        },
        ToolSpec {
            name: "job",
            permission: WORKSPACE_WRITE,
            description: "Inspect or stop background jobs started by run. Omit id to list this session's jobs; \
                          with id returns the status and the output since the last look."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Background job id (omit to list jobs)." },
                    "wait_s": { "type": "integer", "minimum": 0, "maximum": 45, "description": "Seconds to wait for completion (default 0, max 45)." },
                    "kill": { "type": "boolean", "description": "Stop the job and its process tree." }
                }
            }),
            host: HostParam::Multi,
            output_max_bytes: JOB_MAX_BYTES,
            exec: ToolExec::Daemon(job),
        },
    ]
}
