use serde_json::json;

use crate::spec::{ALWAYS, HostParam, ToolExec, ToolSpec};

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "inspect",
        permission: ALWAYS,
        description: "Inspect this session (target \"self\": its id, owner, permissions, machine set and \
                      first prompt) or, with observe_detail, another session by id."
            .to_string(),
        params: json!({
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "self, or the id of a session, goal or workflow; anything but self needs observe_detail." },
                "view": { "type": "string", "enum": ["summary", "result", "events", "transcript"], "description": "What to show (default summary)." },
                "after_seq": { "type": "integer", "description": "Page after this sequence number." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50, "description": "Max items per page." }
            },
            "required": ["target"]
        }),
        host: HostParam::Single,
        output_max_bytes: 32768,
        exec: ToolExec::Desk,
    }]
}
