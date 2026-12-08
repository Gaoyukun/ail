use serde_json::json;

use crate::spec::{HostParam, ToolExec, ToolSpec};

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "assistant_call",
        permission: "assistant_call",
        description: "Hand a request to an assistant sub-session and return at once with its session_id and call_id. \
                      preset names the assistant role (<plugin>/<role>, or an official role name); the sub-session \
                      gets that role's permissions, which must be a subset of yours. When it finishes, its final reply \
                      comes back to you as a call_return message; if it fails, the error comes back instead."
            .to_string(),
        params: json!({
            "type": "object",
            "properties": {
                "preset": { "type": "string", "description": "the assistant role: <plugin>/<role> or an official role name" },
                "request": { "type": "string", "description": "what the assistant should do" },
                "paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "files or directories the assistant should look at"
                }
            },
            "required": ["preset", "request"],
            "additionalProperties": false
        }),
        host: HostParam::Single,
        output_max_bytes: 1024,
        exec: ToolExec::Desk,
    }]
}
