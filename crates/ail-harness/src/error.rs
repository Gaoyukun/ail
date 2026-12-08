use std::fmt;

use crate::adapter::ConfigKnob;

pub const NON_INTERACTIVE_SESSION: &str = "NON_INTERACTIVE_SESSION";
pub const TURN_ALREADY_ACTIVE: &str = "TURN_ALREADY_ACTIVE";
pub const SESSION_CLOSED: &str = "SESSION_CLOSED";
pub const BOOT_FAILED: &str = "BOOT_FAILED";
pub const RESUME_UNSUPPORTED: &str = "RESUME_UNSUPPORTED";
pub const INVALID_CONFIG_VALUE: &str = "INVALID_CONFIG_VALUE";
pub const CONFIG_KNOB_UNAVAILABLE: &str = "CONFIG_KNOB_UNAVAILABLE";
pub const PROTOCOL_ERROR: &str = "PROTOCOL_ERROR";
pub const TURN_FAILED: &str = "TURN_FAILED";
pub const CLOSE_FAILED: &str = "CLOSE_FAILED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessError {
    NonInteractiveSession,
    TurnAlreadyActive,
    SessionClosed,
    BootFailed {
        reason: String,
    },
    ResumeUnsupported,
    InvalidConfigValue {
        knob: ConfigKnob,
        value: String,
    },
    ConfigKnobUnavailable {
        knob: ConfigKnob,
    },
    ProtocolError {
        code: i64,
        message: String,
    },
    TurnFailed {
        reason: String,
        exit_code: Option<i32>,
        signal: Option<i32>,
        output_tail: String,
    },
    CloseFailed {
        surviving_pids: Vec<u32>,
    },
}

impl HarnessError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NonInteractiveSession => NON_INTERACTIVE_SESSION,
            Self::TurnAlreadyActive => TURN_ALREADY_ACTIVE,
            Self::SessionClosed => SESSION_CLOSED,
            Self::BootFailed { .. } => BOOT_FAILED,
            Self::ResumeUnsupported => RESUME_UNSUPPORTED,
            Self::InvalidConfigValue { .. } => INVALID_CONFIG_VALUE,
            Self::ConfigKnobUnavailable { .. } => CONFIG_KNOB_UNAVAILABLE,
            Self::ProtocolError { .. } => PROTOCOL_ERROR,
            Self::TurnFailed { .. } => TURN_FAILED,
            Self::CloseFailed { .. } => CLOSE_FAILED,
        }
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            Self::NonInteractiveSession => {
                write!(f, "{code}: the session takes no human messages")
            }
            Self::TurnAlreadyActive => write!(f, "{code}: a turn is already running"),
            Self::SessionClosed => write!(f, "{code}: the session is closed"),
            Self::BootFailed { reason } => write!(f, "{code}: {reason}"),
            Self::ResumeUnsupported => {
                write!(f, "{code}: the harness cannot resume a session")
            }
            Self::InvalidConfigValue { knob, value } => {
                write!(f, "{code}: {value:?} is not a value of {}", knob.name())
            }
            Self::ConfigKnobUnavailable { knob } => {
                write!(f, "{code}: the harness has no {} option", knob.name())
            }
            Self::ProtocolError { code: rpc, message } => write!(f, "{code}: {rpc} {message}"),
            Self::TurnFailed {
                reason,
                exit_code,
                signal,
                output_tail,
            } => write!(
                f,
                "{code}: {reason} (exit code {exit_code:?}, signal {signal:?}); output tail: {output_tail}"
            ),
            Self::CloseFailed { surviving_pids } => {
                write!(f, "{code}: processes {surviving_pids:?} survived")
            }
        }
    }
}

impl std::error::Error for HarnessError {}
