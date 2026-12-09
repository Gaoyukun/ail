use serde_json::{Value, json};

use crate::spec::{HostParam, ToolExec, ToolSpec};

const RECEIPT_MAX_BYTES: usize = 4096;
const SEND_MAX_BYTES: usize = 2048;
const TERMINATE_MAX_BYTES: usize = 2048;
const VERIFY_MAX_BYTES: usize = 2048;
const EVENT_RECEIPT_MAX_BYTES: usize = 1024;
const OBSERVE_MAX_BYTES: usize = 16384;

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn ids(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}

fn spec(name: &'static str, permission: &'static str, description: &str, params: Value) -> ToolSpec {
    ToolSpec {
        name,
        permission,
        description: description.to_string(),
        params,
        host: HostParam::Single,
        output_max_bytes: RECEIPT_MAX_BYTES,
        exec: ToolExec::Desk,
    }
}

pub(crate) fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "goal_create",
            "goal_manage",
            "Create a goal. A Story starts one worker workflow, an Epic starts its architect, and a Playbook \
             lays out its template's workflows from inputs. Returns goal_id, workflow_ids and session_ids. \
             The same idempotency_key with the same request returns the first receipt.",
            json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["Story", "Epic", "Playbook"] },
                    "title": text("a short title for the goal"),
                    "project": text("the registered project the goal works in"),
                    "request": text("what the goal should achieve; defaults to the title"),
                    "template": text("the workflow template or intent to start from"),
                    "inputs": { "type": "object", "description": "Playbook inputs, checked against its input_schema" },
                    "idempotency_key": text("repeat a call safely: the same key and request return the same receipt")
                },
                "required": ["kind", "title", "project"],
                "additionalProperties": false
            }),
        ),
        spec(
            "architect_replace",
            "goal_manage",
            "Replace the architect of an Epic in one step: a new top-level architect starts on request, and the \
             latest architect ends as terminated and replaced. adopt_children (default true) hands its direct \
             children and pending events to the new architect; false terminates its whole subtree and drops \
             their pending events. Returns workflow_id, state, session_id, budget_exempt and the scope_budget \
             of the Epic's top scope.",
            json!({
                "type": "object",
                "properties": {
                    "goal_id": text("the Epic whose architect is replaced"),
                    "request": text("what the new architect should do"),
                    "project": text("the project of the new architect; defaults to the old architect's"),
                    "template": text("the architect template or intent; defaults to architect"),
                    "adopt_children": { "type": "boolean", "description": "hand the children and pending events over (default true)" },
                    "idempotency_key": text("repeat a call safely: the same key and request return the same receipt")
                },
                "required": ["goal_id", "request"],
                "additionalProperties": false
            }),
        ),
        spec(
            "workflow_dispatch",
            "workflow_dispatch",
            "Dispatch a worker workflow as a child of the calling orchestrator (the Router dispatches into a \
             Story named by goal_id). depends_on links finished siblings of the same scope and graph; basis \
             names done explore siblings an execute workflow builds on. Execute work waits until the scope's \
             explore workflows are done or terminated. Returns workflow_id, state, session_id, budget_exempt \
             and the scope_budget of both graphs.",
            json!({
                "type": "object",
                "properties": {
                    "project": text("the registered project the workflow works in"),
                    "template": text("the worker template or intent"),
                    "title": text("a short title for the workflow"),
                    "request": text("what the workflow should do"),
                    "goal_id": text("the goal to dispatch into; the Router names it, orchestrators dispatch in their own goal"),
                    "task_id": text("the task record the workflow binds to exclusively"),
                    "depends_on": ids("sibling workflow ids of the same graph that must be done first"),
                    "basis": ids("done explore sibling workflow ids this execute workflow builds on"),
                    "target_paths": ids("optional repo-relative file or directory paths to serialize concurrent edits in the same project"),
                    "replaces": text("a workflow this one replaces"),
                    "idempotency_key": text("repeat a call safely: the same key and request return the same receipt")
                },
                "required": ["project", "template", "title", "request"],
                "additionalProperties": false
            }),
        ),
        spec(
            "module_dispatch",
            "module_dispatch",
            "Dispatch the module owner of one module of an Epic; only the Epic's architect calls it, and a module \
             has one active owner. Returns workflow_id, state, session_id, budget_exempt and the scope_budget of \
             both graphs at the Epic's top scope.",
            json!({
                "type": "object",
                "properties": {
                    "project": text("the registered project the module lives in"),
                    "module_name": text("1-64 letters, digits, '.', '_' or '-'"),
                    "title": text("a short title for the module work"),
                    "request": text("what the module owner should achieve"),
                    "template": text("the module_owner template or intent; defaults to module-owner"),
                    "task_id": text("the task record the workflow binds to exclusively"),
                    "depends_on": ids("sibling workflow ids of the same graph that must be done first"),
                    "basis": ids("done explore sibling workflow ids this module builds on"),
                    "replaces": text("a module owner this one replaces"),
                    "adopt_children": { "type": "boolean", "description": "with replaces: keep the replaced owner's children" },
                    "idempotency_key": text("repeat a call safely: the same key and request return the same receipt")
                },
                "required": ["project", "module_name", "title", "request"],
                "additionalProperties": false
            }),
        ),
        ToolSpec {
            output_max_bytes: SEND_MAX_BYTES,
            ..spec(
                "workflow_send",
                "workflow_control",
                "Send a message to a workflow you orchestrate (the Router: a top-level workflow). While a node holds \
                 the token the message goes to that node, and node_id, if given, must name it. A done or \
                 closing_failed workflow is sent back to work: to node_id, or by default to the last node that ran \
                 with workspace_write, clearing verified_commit and rounds. interrupt cancels the node's running turn \
                 and delivers at once. A transient failure or fault is cleared. Returns workflow_id, target_node_id \
                 and target_session_id.",
                json!({
                    "type": "object",
                    "properties": {
                        "workflow_id": text("the workflow to send to"),
                        "message": text("the instruction for the node"),
                        "node_id": text("the chain node to send to; while a node holds the token it must be that node"),
                        "interrupt": { "type": "boolean", "description": "cancel the node's running turn and deliver now" },
                        "images": ids("image references to pass along with the message"),
                        "idempotency_key": text("repeat a call safely: the same key and request return the same receipt")
                    },
                    "required": ["workflow_id", "message"],
                    "additionalProperties": false
                }),
            )
        },
        ToolSpec {
            output_max_bytes: TERMINATE_MAX_BYTES,
            ..spec(
                "workflow_terminate",
                "workflow_control",
                "Terminate a workflow you orchestrate (the Router: a top-level workflow); its running nodes stop \
                 and it never runs again. Terminating it again succeeds; a done workflow answers \
                 WORKFLOW_ALREADY_DONE. With goal_id instead (the Router only) the whole goal ends: every \
                 unfinished workflow is terminated and its pending events are dropped. Returns goal_id, \
                 workflow_id and how many workflows this call terminated.",
                json!({
                    "type": "object",
                    "properties": {
                        "workflow_id": text("the workflow to terminate"),
                        "goal_id": text("the goal to terminate as a whole, instead of workflow_id"),
                        "reason": text("why, kept in the journal")
                    },
                    "required": ["reason"],
                    "additionalProperties": false
                }),
            )
        },
        ToolSpec {
            output_max_bytes: VERIFY_MAX_BYTES,
            ..spec(
                "workflow_verify",
                "workflow_verify",
                "Approve an execute workflow that the orchestrator of your chain dispatched; it waits in pending \
                 with verified false until approved. Only direct children of your own workflow can be approved. \
                 Once approved it starts at once if its depends_on are done. Approving it again changes nothing. \
                 Returns workflow_id, state, verified and session_id.",
                json!({
                    "type": "object",
                    "properties": {
                        "workflow_id": text("the child workflow to approve")
                    },
                    "required": ["workflow_id"],
                    "additionalProperties": false
                }),
            )
        },
        ToolSpec {
            output_max_bytes: EVENT_RECEIPT_MAX_BYTES,
            ..spec(
                "event_emit",
                "event_emit",
                "Queue an event for your orchestrator: the orchestrating workflow above yours, or the Router \
                 when there is none. summary plus payload is at most 8 KiB; kinds user_request, handoff and \
                 workflow.* are reserved. Returns the event id.",
                json!({
                    "type": "object",
                    "properties": {
                        "kind": text("the event kind, e.g. external.notice"),
                        "summary": text("one line the orchestrator reads first"),
                        "payload": { "type": "object", "description": "structured details" },
                        "goal_id": text("the goal this event is about; defaults to your own")
                    },
                    "required": ["kind", "summary"],
                    "additionalProperties": false
                }),
            )
        },
        ToolSpec {
            output_max_bytes: OBSERVE_MAX_BYTES,
            ..spec(
                "board_view",
                "observe_board",
                "Read the board: goals with their state and node summary (default: unfinished goals, newest \
                 first), or one goal with its two graphs, edges, node sessions and scope budgets. Output is \
                 capped at 16 KB; a cut answer says truncated and how to narrow it.",
                json!({
                    "type": "object",
                    "properties": {
                        "goal_id": { "type": "string", "description": "Show this goal only, with its DAG and scope budgets." },
                        "project": { "type": "string", "description": "Only goals with a workflow in this project." },
                        "include_completed": { "type": "boolean", "description": "Also list completed and terminated goals (default false)." },
                        "detail": { "type": "string", "enum": ["compact", "full"], "description": "compact (default) or full workflow rows." }
                    }
                }),
            )
        },
        ToolSpec {
            output_max_bytes: OBSERVE_MAX_BYTES,
            ..spec(
                "catalog_read",
                "observe_catalog",
                "Read registered projects, the public documents (embedded official files and plugin .ail \
                 files), or the Journal. Journal pages go back in time: pass next_until as until. Document \
                 lists and reads page with next_since as since.",
                json!({
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "enum": ["projects", "docs", "journal"], "description": "What to read." },
                        "name": { "type": "string", "description": "projects: exact project name; docs: the document to read; journal: a goal id or project." },
                        "query": { "type": "string", "description": "Substring filter: project names, document names or text, Journal kinds or summaries." },
                        "since": { "type": "integer", "description": "journal: earliest time (ms, inclusive); docs: offset of the page (entries for lists, bytes for a document)." },
                        "until": { "type": "integer", "description": "journal: latest time (ms, exclusive)." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max entries (default 50)." }
                    },
                    "required": ["kind"]
                }),
            )
        },
    ]
}
