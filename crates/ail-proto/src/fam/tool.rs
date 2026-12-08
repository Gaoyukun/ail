use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::registry::{DOWN, Dir, MsgType, ONE, REQ, RES, UP, ty};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub session_id: String,
    pub tool: String,
    pub args: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineDir {
    pub name: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRule {
    pub key: String,
    pub matches: Vec<String>,
    pub capacity: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exec {
    pub effect_id: String,
    pub session_id: Option<String>,
    pub tool: String,
    pub args: Map<String, Value>,
    pub cwd: String,
    pub permissions: Vec<String>,
    pub resources: Vec<ResourceRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acquire {
    pub session_id: String,
    pub resource: String,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub session_id: String,
    pub resource: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Exited,
    Killed,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobStarted {
    pub job_id: String,
    pub session_id: String,
    pub call_id: String,
    pub command: String,
    pub resource: Option<String>,
    pub state: JobState,
    pub age_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobOutput {
    pub job_id: String,
    pub session_id: String,
    pub offset: u64,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobEnded {
    pub job_id: String,
    pub session_id: String,
    pub state: JobState,
    pub exit_code: Option<i32>,
    pub age_ms: u64,
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobKill {
    pub effect_id: String,
    pub job_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyRead {
    pub transfer_id: String,
    pub path: String,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chunk {
    pub transfer_id: String,
    pub offset: u64,
    pub data: String,
    pub eof: bool,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyWrite {
    pub transfer_id: String,
    pub path: String,
    pub offset: u64,
    pub data: String,
    pub eof: bool,
    pub sha256: Option<String>,
}

pub(crate) static TYPES: [MsgType; 13] = [
    ty("tool", "call", UP, REQ).reply("result").long(),
    ty("tool", "result", Dir::Both, RES),
    ty("tool", "exec", DOWN, REQ).reply("result").effect(),
    ty("tool", "acquire", UP, REQ).reply("grant").long(),
    ty("tool", "grant", DOWN, RES),
    ty("tool", "release", UP, REQ).reply("ok"),
    ty("tool", "job_started", UP, ONE),
    ty("tool", "job_output", UP, ONE),
    ty("tool", "job_ended", UP, ONE),
    ty("tool", "job_kill", DOWN, REQ).reply("ok").effect(),
    ty("tool", "copy_read", DOWN, REQ).reply("chunk"),
    ty("tool", "chunk", UP, RES),
    ty("tool", "copy_write", DOWN, REQ).reply("ok"),
];
