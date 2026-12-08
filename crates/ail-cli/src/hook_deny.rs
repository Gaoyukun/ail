use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ail_harness::{
    ALLOW_MCP_SERVER_ENV, ALLOW_READ_DIR_ENV, ALLOW_READ_TOOL_ENV, ALLOW_TOOLS_ENV,
};
use serde_json::{Value, json};

const DISABLED: &str =
    "Local built-in tool is disabled in aiL sessions. Use the ail MCP tools instead.";

pub(crate) fn run(input: impl Read, output: impl Write) -> Result<(), String> {
    let input: Value =
        serde_json::from_reader(input).map_err(|e| format!("reading hook input JSON: {e}"))?;
    let response = if input.get("hook_event_name").and_then(Value::as_str) == Some("PreToolUse") {
        match allow_pre_tool_use(&input) {
            Ok(()) => json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow"
                }
            }),
            Err(reason) => json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": reason
                }
            }),
        }
    } else if let Some(call) = input
        .get("toolCall")
        .filter(|_| input.get("hook_event_name").is_none())
    {
        match allow_tool_call(call) {
            Ok(()) => json!({"decision": "allow"}),
            Err(reason) => json!({"decision": "deny", "reason": reason}),
        }
    } else {
        return Err(format!("unrecognized pre-tool hook input: {input}"));
    };
    serde_json::to_writer(output, &response).map_err(|e| format!("writing hook decision JSON: {e}"))
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn allowed_extra_tool(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let Some(raw) = env_non_empty(ALLOW_TOOLS_ENV) else {
        return false;
    };
    raw.split(',').any(|entry| entry.trim() == name)
}

fn allow_pre_tool_use(input: &Value) -> Result<(), String> {
    let tool = input
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("this tool");
    if allowed_extra_tool(tool) {
        return Ok(());
    }
    if let Some(server) = env_non_empty(ALLOW_MCP_SERVER_ENV) {
        if tool == "mcp_list_tools"
            && input.pointer("/tool_input/server_name").and_then(Value::as_str)
                == Some(server.as_str())
        {
            return Ok(());
        }
        let prefix = format!("mcp__{server}__");
        if let Some(rest) = tool.strip_prefix(&prefix)
            && !rest.is_empty()
            && !rest.contains("__")
            && input.get("tool_provenance").is_none_or(Value::is_null)
        {
            return Ok(());
        }
    }
    if let (Some(read_tool), Some(directory)) =
        (env_non_empty(ALLOW_READ_TOOL_ENV), env_non_empty(ALLOW_READ_DIR_ENV))
        && tool == read_tool
    {
        let Some(raw) = input
            .pointer("/tool_input/file_path")
            .or_else(|| input.pointer("/tool_input/Path"))
            .and_then(Value::as_str)
        else {
            return Err(format!(
                "Local `{tool}` denied: it needs a string file_path argument."
            ));
        };
        return inside(raw, &directory).map_err(|reason| {
            format!(
                "Local `{tool}` reads only regular files inside the session scratch directory {directory}. Denied {raw:?}: {reason}. Read the scratch path that `view` returned, or use the ail MCP tools."
            )
        });
    }
    Err(format!(
        "Local built-in tool {tool} is disabled in aiL sessions. Use the ail MCP tools instead."
    ))
}

fn allow_tool_call(call: &Value) -> Result<(), String> {
    let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
    if allowed_extra_tool(name) {
        return Ok(());
    }
    if let Some(server) = env_non_empty(ALLOW_MCP_SERVER_ENV)
        && name == "call_mcp_tool"
        && call.pointer("/args/ServerName").and_then(Value::as_str) == Some(server.as_str())
    {
        return Ok(());
    }
    allowed_read(call)
}

fn allowed_read(call: &Value) -> Result<(), String> {
    let (Some(tool), Some(directory)) =
        (env_non_empty(ALLOW_READ_TOOL_ENV), env_non_empty(ALLOW_READ_DIR_ENV))
    else {
        return Err(DISABLED.into());
    };
    let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
    if name != tool {
        return Err(DISABLED.into());
    }
    let Some(raw) = call.pointer("/args/Path").and_then(Value::as_str) else {
        return Err(format!(
            "Local `{name}` denied: it needs a string Path argument."
        ));
    };
    inside(raw, &directory).map_err(|reason| {
        format!(
            "Local `{name}` reads only regular files inside the session scratch directory {directory}. Denied {raw:?}: {reason}. Read the scratch path that `view` returned, or use the ail MCP tools."
        )
    })
}

fn inside(raw: &str, directory: &str) -> Result<(), String> {
    check_spelling(raw)?;
    let root = fs::canonicalize(directory)
        .map_err(|error| format!("cannot resolve the session scratch directory: {error}"))?;
    let path =
        fs::canonicalize(raw).map_err(|error| format!("cannot resolve the path: {error}"))?;
    if network_or_device(&path) {
        return Err(format!(
            "it resolves to a UNC or device path ({})",
            path.display()
        ));
    }
    if !below(&path, &root) {
        return Err(format!(
            "it resolves to {}, which is not inside the session scratch directory",
            path.display()
        ));
    }
    let metadata = fs::metadata(&path).map_err(|error| format!("cannot inspect it: {error}"))?;
    if !metadata.is_file() {
        return Err("it is not a regular file".into());
    }
    Ok(())
}

fn check_spelling(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("the path is empty".into());
    }
    if raw.contains('\0') {
        return Err("the path contains a NUL character".into());
    }
    if raw.trim() != raw {
        return Err("the path has leading or trailing whitespace".into());
    }
    let separator = |byte: u8| matches!(byte, b'/' | b'\\');
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && separator(bytes[0]) && separator(bytes[1]) {
        return Err("UNC, extended-length (\\\\?\\) and device (\\\\.\\) paths are refused".into());
    }
    if cfg!(windows) {
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !separator(bytes[2])
        {
            return Err("it is not an absolute path with a drive letter".into());
        }
        if raw[2..].contains(':') {
            return Err(
                "it has a colon after the drive letter (alternate data stream or URL)".into(),
            );
        }
    } else if !raw.starts_with('/') {
        return Err("it is not an absolute path".into());
    }
    Ok(())
}

#[cfg(windows)]
fn network_or_device(path: &Path) -> bool {
    use std::path::Prefix;
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(
            prefix.kind(),
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(..)
        )
    )
}

#[cfg(not(windows))]
fn network_or_device(_: &Path) -> bool {
    false
}

fn below(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components()
        .all(|part| parts.next().is_some_and(|other| same(part, other)))
        && parts.next().is_some()
}

fn same(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(windows) {
        let fold = |part: Component<'_>| {
            PathBuf::from(part.as_os_str())
                .to_string_lossy()
                .to_lowercase()
        };
        fold(a) == fold(b)
    } else {
        a == b
    }
}
