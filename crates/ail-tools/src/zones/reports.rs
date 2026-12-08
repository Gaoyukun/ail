use serde_json::json;

use crate::spec::{HostParam, ToolExec, ToolSpec};

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "report_review",
            permission: "report_review",
            description: "Push a Review Report that waits for the person's answer, or withdraw the one waiting. \
                          action push (the default) needs a title and either path, a folder or HTML file on your \
                          machine whose entry page loads /plugins/shell/static/sdk.js and the review kit, or question, \
                          a question card {title, ask, question, options?, recommend?, reason?, fields?, evidence?}; \
                          entry names the entry page when the folder has no index.html. A new review replaces the one \
                          waiting; end the turn with an ail-report of state waiting. action withdraw takes no other \
                          parameter. The answer or skip comes back to you as a new turn."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["push", "withdraw"], "description": "push (default) or withdraw" },
                    "title": { "type": "string", "description": "the report's title, one line" },
                    "path": { "type": "string", "description": "the folder or HTML file to push" },
                    "entry": { "type": "string", "description": "the entry page inside the folder" },
                    "question": { "type": "object", "description": "a question card instead of a page; not with path" }
                },
                "additionalProperties": false
            }),
            host: HostParam::Single,
            output_max_bytes: 1024,
            exec: ToolExec::Desk,
        },
        ToolSpec {
            name: "report_present",
            permission: "report_present",
            description: "Push a Presentation Report: a read-only page that shows your results and never waits. path \
                          is a folder or HTML file on your machine whose entry page loads the presentation kit \
                          (/plugins/shell/static/kit/present.js and present.css); entry names the entry page when the \
                          folder has no index.html. Feedback the person gives comes back to you as a new turn."
                .to_string(),
            params: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "the folder or HTML file to push" },
                    "title": { "type": "string", "description": "the report's title, one line" },
                    "entry": { "type": "string", "description": "the entry page inside the folder" }
                },
                "required": ["path", "title"],
                "additionalProperties": false
            }),
            host: HostParam::Single,
            output_max_bytes: 1024,
            exec: ToolExec::Desk,
        },
    ]
}
