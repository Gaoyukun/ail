use std::fmt;

use ail_store::StoreError;
use serde_json::Value;

pub const AUTHZ_DENIED: &str = "AUTHZ_DENIED";
pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const NOT_FOUND: &str = "NOT_FOUND";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

impl EngineError {
    pub fn new(code: &str, message: impl Into<String>) -> EngineError {
        EngineError {
            code: code.to_string(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> EngineError {
        self.details = Some(details);
        self
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for EngineError {}

impl From<StoreError> for EngineError {
    fn from(err: StoreError) -> Self {
        let code = err.raise_code().unwrap_or(err.code()).to_string();
        EngineError {
            code,
            message: err.to_string(),
            details: None,
        }
    }
}

impl From<rusqlite::Error> for EngineError {
    fn from(err: rusqlite::Error) -> Self {
        StoreError::from(err).into()
    }
}
