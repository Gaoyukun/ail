use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::error::{ErrBody, PROTO_DECODE_ERROR, ProtoError};
use crate::registry::{DOWN, MsgType, ONE, REQ, UP, ty};

pub(crate) static TYPES: [MsgType; 6] = [
    ty("term", "open", DOWN, REQ).reply("ok").cap("pty"),
    ty("term", "input", DOWN, ONE).cap("pty"),
    ty("term", "resize", DOWN, ONE).cap("pty"),
    ty("term", "close", DOWN, REQ).reply("ok").cap("pty"),
    ty("term", "output", UP, ONE).cap("pty"),
    ty("term", "exit", UP, ONE).cap("pty"),
];

pub const PTY_CAPACITY: &str = "PTY_CAPACITY";
pub const SHELL_NOT_AVAILABLE: &str = "SHELL_NOT_AVAILABLE";
pub const TERMINAL_NOT_FOUND: &str = "TERMINAL_NOT_FOUND";
pub const TERMINAL_FAILED: &str = "TERMINAL_FAILED";
pub const SIZE_MAX: u16 = i16::MAX as u16;

pub fn size_ok(cols: u16, rows: u16) -> bool {
    (1..=SIZE_MAX).contains(&cols) && (1..=SIZE_MAX).contains(&rows)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub terminal: String,
    pub shell: Option<String>,
    pub cwd: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub capacity: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opened {
    pub shell: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub terminal: String,
    pub data: String,
}

impl Input {
    pub fn new(terminal: &str, bytes: &[u8]) -> Input {
        Input {
            terminal: terminal.to_string(),
            data: STANDARD.encode(bytes),
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, ProtoError> {
        decode(&self.data, "input")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resize {
    pub terminal: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub terminal: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub terminal: String,
    pub data: String,
}

impl Output {
    pub fn new(terminal: &str, bytes: &[u8]) -> Output {
        Output {
            terminal: terminal.to_string(),
            data: STANDARD.encode(bytes),
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, ProtoError> {
        decode(&self.data, "output")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub terminal: String,
    pub code: Option<u32>,
    pub error: Option<ErrBody>,
}

fn decode(text: &str, t: &str) -> Result<Vec<u8>, ProtoError> {
    STANDARD.decode(text.as_bytes()).map_err(|e| {
        ProtoError::new(PROTO_DECODE_ERROR, format!("data is not base64: {e}")).at("term", t)
    })
}
