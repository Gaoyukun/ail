use serde_json::json;

use crate::copy::{COPY_MAX_BYTES, COPY_WAIT_DEFAULT_S, COPY_WAIT_MAX_S};
use crate::spec::{HostParam, ToolExec, ToolSpec};

const WORKSPACE_WRITE: &str = "workspace_write";

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "copy",
        permission: WORKSPACE_WRITE,
        description: format!(
            "Copy a file or directory between two machines of this session's machine set, relayed through the \
             Desk in chunks and checked end to end with SHA-256. Relative paths resolve against each machine's \
             directory; a to_path ending in / receives the source under its own name. Directories copy file by \
             file, empty ones included. The copy finishes within wait_s (default {COPY_WAIT_DEFAULT_S}, max \
             {COPY_WAIT_MAX_S}) or stops and leaves no partial file; a dropped link fails it too, so retry or \
             copy in smaller parts."
        ),
        params: json!({
            "type": "object",
            "properties": {
                "from_host": { "type": "string", "description": "Machine to copy from." },
                "from_path": { "type": "string", "description": "File or directory on the source machine." },
                "to_host": { "type": "string", "description": "Machine to copy to." },
                "to_path": { "type": "string", "description": "Path of the copy on the destination machine; end it with / to copy into that directory." },
                "wait_s": { "type": "integer", "minimum": 1, "maximum": COPY_WAIT_MAX_S, "description": format!("Seconds the copy may take (default {COPY_WAIT_DEFAULT_S}, max {COPY_WAIT_MAX_S}).") }
            },
            "required": ["from_host", "from_path", "to_host", "to_path"]
        }),
        host: HostParam::OnlyMulti,
        output_max_bytes: COPY_MAX_BYTES,
        exec: ToolExec::Desk,
    }]
}
