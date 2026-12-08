use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::registry::{DOWN, Dir, MsgType, ONE, REQ, RES, UP, ty};

pub(crate) static TYPES: [MsgType; 6] = [
    ty("link", "hello", UP, REQ).reply("welcome"),
    ty("link", "welcome", DOWN, RES),
    ty("link", "ping", UP, REQ).reply("pong"),
    ty("link", "pong", DOWN, RES),
    ty("link", "bye", Dir::Both, ONE),
    ty("link", "leave", UP, REQ).reply("ok"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtoRange {
    pub min: u32,
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub proto: ProtoRange,
    pub binary: String,
    pub client_name: String,
    pub os: String,
    pub arch: String,
    pub capabilities: Vec<String>,
    pub harnesses: Vec<HarnessInfo>,
    pub switch_id: Option<String>,
    pub home: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub proto: u32,
    pub capabilities: Vec<String>,
    pub capacity: Map<String, Value>,
    pub config: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bye {
    pub reason: String,
}
