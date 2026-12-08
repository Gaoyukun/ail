use std::fmt;

use ail_proto::ProtoError;

pub const DATA_DIR_LOCKED: &str = "DATA_DIR_LOCKED";
pub const DATA_DIR_FOREIGN: &str = "DATA_DIR_FOREIGN";
pub const INSTANCE_MISMATCH: &str = "INSTANCE_MISMATCH";
pub const CONFIG_MISSING: &str = "CONFIG_MISSING";
pub const CONFIG_PARSE: &str = "CONFIG_PARSE";
pub const IDENTITY_INVALID: &str = "IDENTITY_INVALID";
pub const ALREADY_JOINED: &str = "ALREADY_JOINED";
pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const IO: &str = "IO";
pub const ALREADY_INSTALLED: &str = "ALREADY_INSTALLED";
pub const NOT_INSTALLED: &str = "NOT_INSTALLED";
pub const SERVICE_FAILED: &str = "SERVICE_FAILED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonError {
    code: String,
    message: String,
}

impl DaemonError {
    pub fn new(code: &str, message: impl Into<String>) -> DaemonError {
        DaemonError {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub(crate) fn io(context: impl fmt::Display, err: impl fmt::Display) -> DaemonError {
        DaemonError::new(IO, format!("{context}: {err}"))
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<ProtoError> for DaemonError {
    fn from(err: ProtoError) -> Self {
        let message = if err.remote {
            format!("{} (reported by the desk)", err.message)
        } else {
            err.message
        };
        DaemonError::new(&err.code, message)
    }
}

impl fmt::Display for DaemonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for DaemonError {}
