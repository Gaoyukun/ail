use std::fmt;

use ail_store::StoreError;

pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const NOT_FOUND: &str = "NOT_FOUND";
pub const TELEMETRY_REJECTED: &str = "TELEMETRY_REJECTED";

#[derive(Debug)]
pub enum TelemetryError {
    InvalidArgument { message: String },
    NotFound { what: String },
    Rejected { message: String },
    Store(StoreError),
}

impl TelemetryError {
    pub fn invalid(message: impl Into<String>) -> TelemetryError {
        TelemetryError::InvalidArgument {
            message: message.into(),
        }
    }

    pub fn rejected(message: impl Into<String>) -> TelemetryError {
        TelemetryError::Rejected {
            message: message.into(),
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::InvalidArgument { .. } => INVALID_ARGUMENT,
            Self::NotFound { .. } => NOT_FOUND,
            Self::Rejected { .. } => TELEMETRY_REJECTED,
            Self::Store(err) => err.raise_code().unwrap_or(err.code()),
        }
    }
}

impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument { message } => write!(f, "{INVALID_ARGUMENT}: {message}"),
            Self::NotFound { what } => write!(f, "{NOT_FOUND}: {what} not found"),
            Self::Rejected { message } => write!(f, "{TELEMETRY_REJECTED}: {message}"),
            Self::Store(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for TelemetryError {}

impl From<StoreError> for TelemetryError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}
