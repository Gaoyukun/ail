use serde_json::json;

use crate::spec::{HostParam, ToolExec, ToolSpec};

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "worktree",
        permission: "worktree_manage",
        description: "Open, land or drop a git worktree of a registered project. start creates \
                      <projects-dir>/.worktrees/<name>/<project> on branch ail/<name> and returns its path; \
                      finish lands all its commits on the project's default branch as one squash commit, \
                      deletes the worktree directory and branch, and returns the commit hash; drop deletes \
                      them without landing. finish refuses changes under .ail/spec/ without spec_write."
            .to_string(),
        params: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["start", "finish", "drop"] },
                "project": { "type": "string", "description": "the registered project; required for start" },
                "name": { "type": "string", "description": "the worktree name" },
                "message": { "type": "string", "description": "the squash commit message; required for finish" }
            },
            "required": ["action", "name"],
            "additionalProperties": false
        }),
        host: HostParam::Single,
        output_max_bytes: 2048,
        exec: ToolExec::Desk,
    }]
}
