use futures_util::FutureExt;
use serde_json::{Map, Value, json};

use crate::ctx::ToolCtx;
use crate::host::ToolHost;
use crate::output::{ToolError, ToolOutput};
use crate::spec::{HostParam, ToolExec, ToolSpec};
use crate::workspace;
use futures_util::future::BoxFuture;

const WORKSPACE_READ: &str = "workspace_read";
const WORKSPACE_WRITE: &str = "workspace_write";
const READ_MAX_BYTES: usize = 8192;
const WRITE_MAX_BYTES: usize = 2048;

fn view<'a>(host: &'a ToolHost, ctx: &'a ToolCtx, args: Map<String, Value>) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    workspace::call(host, ctx, "view", args, READ_MAX_BYTES).boxed()
}

fn grep<'a>(host: &'a ToolHost, ctx: &'a ToolCtx, args: Map<String, Value>) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    workspace::call(host, ctx, "grep", args, READ_MAX_BYTES).boxed()
}

fn glob<'a>(host: &'a ToolHost, ctx: &'a ToolCtx, args: Map<String, Value>) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    workspace::call(host, ctx, "glob", args, READ_MAX_BYTES).boxed()
}

fn edit<'a>(host: &'a ToolHost, ctx: &'a ToolCtx, args: Map<String, Value>) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    workspace::call(host, ctx, "edit", args, WRITE_MAX_BYTES).boxed()
}

fn write<'a>(host: &'a ToolHost, ctx: &'a ToolCtx, args: Map<String, Value>) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    workspace::call(host, ctx, "write", args, WRITE_MAX_BYTES).boxed()
}

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "view",
            permission: WORKSPACE_READ,
            description: "Read text files (with 1-based line numbers), list directories, view images \
                          (PNG/JPEG/GIF/WebP/BMP), or extract PDF text. Paths resolve relative to the \
                          session's working directory unless absolute. Output is capped around 8 KB with \
                          a continuation offset."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File or directory path. Omit if using paths." },
                    "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 16, "description": "Batch 1-16 text files or directories in one call." },
                    "offset": { "type": "integer", "minimum": 1, "description": "1-based start line (text), start page (PDF), or start entry (dir)." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Max lines, pages, or entries to return." },
                    "encoding": { "type": "string", "description": "Optional source encoding for text files." }
                }
            }),
            host: HostParam::Multi,
            output_max_bytes: READ_MAX_BYTES,
            exec: ToolExec::Daemon(view),
        },
        ToolSpec {
            name: "grep",
            permission: WORKSPACE_READ,
            description: "Regex content search (Rust regex, ripgrep engine). Respects .gitignore, skips .git \
                          and binaries. Output capped around 8 KB."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Rust regular expression to search for." },
                    "path": { "type": "string", "description": "File or directory to search (default \".\")." },
                    "glob": { "type": "string", "description": "Filename glob filter, e.g. \"*.py\" or \"!tests/**\"." },
                    "mode": { "type": "string", "enum": ["content", "files", "count"], "description": "Output mode." },
                    "context": { "type": "integer", "minimum": 0, "maximum": 20, "description": "Context lines before and after each match." },
                    "case_insensitive": { "type": "boolean", "description": "Case-insensitive match." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Skip first N results." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Max results (default 100)." }
                },
                "required": ["pattern"]
            }),
            host: HostParam::Multi,
            output_max_bytes: READ_MAX_BYTES,
            exec: ToolExec::Daemon(grep),
        },
        ToolSpec {
            name: "glob",
            permission: WORKSPACE_READ,
            description: "Find files by glob pattern (e.g. \"**/*.py\"). Respects .gitignore and skips .git. \
                          Output capped around 8 KB."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern relative to search directory." },
                    "path": { "type": "string", "description": "Directory to search (default \".\")." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Skip first N paths." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Max paths (default 100)." }
                },
                "required": ["pattern"]
            }),
            host: HostParam::Multi,
            output_max_bytes: READ_MAX_BYTES,
            exec: ToolExec::Daemon(glob),
        },
        ToolSpec {
            name: "edit",
            permission: WORKSPACE_WRITE,
            description: "Exact string replacement in an existing text file. Fails if old_text is not found \
                          or matches more than once unless replace_all is true. Preserves encoding and line \
                          endings."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path." },
                    "old_text": { "type": "string", "description": "Exact existing text to replace." },
                    "new_text": { "type": "string", "description": "Replacement text." },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)." }
                },
                "required": ["path", "old_text", "new_text"]
            }),
            host: HostParam::Multi,
            output_max_bytes: WRITE_MAX_BYTES,
            exec: ToolExec::Daemon(edit),
        },
        ToolSpec {
            name: "write",
            permission: WORKSPACE_WRITE,
            description: "Write full text content to a file, creating parent directories if needed and \
                          overwriting existing content."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path." },
                    "content": { "type": "string", "description": "Full text content to write." }
                },
                "required": ["path", "content"]
            }),
            host: HostParam::Multi,
            output_max_bytes: WRITE_MAX_BYTES,
            exec: ToolExec::Daemon(write),
        },
    ]
}
