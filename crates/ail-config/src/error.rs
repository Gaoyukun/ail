use std::fmt;

use serde::{Deserialize, Serialize};

pub const CONFIG_PARSE: &str = "CONFIG_PARSE";
pub const CONFIG_SCHEMA: &str = "CONFIG_SCHEMA";
pub const CONFIG_MISSING: &str = "CONFIG_MISSING";
pub const DUPLICATE_NAME: &str = "DUPLICATE_NAME";
pub const META_DEPTH: &str = "META_DEPTH";
pub const UNKNOWN_CLIENT: &str = "UNKNOWN_CLIENT";
pub const UNKNOWN_PROJECT: &str = "UNKNOWN_PROJECT";
pub const UNKNOWN_ROLE: &str = "UNKNOWN_ROLE";
pub const UNKNOWN_TEMPLATE: &str = "UNKNOWN_TEMPLATE";
pub const UNKNOWN_HARNESS: &str = "UNKNOWN_HARNESS";
pub const PLUGIN_CROSS_REFERENCE: &str = "PLUGIN_CROSS_REFERENCE";
pub const PLUGIN_ENV_COUPLING_FORBIDDEN: &str = "PLUGIN_ENV_COUPLING_FORBIDDEN";
pub const INVALID_TEMPLATE: &str = "INVALID_TEMPLATE";
pub const INVALID_GOAL_TEMPLATE: &str = "INVALID_GOAL_TEMPLATE";
pub const PERMISSION_FORBIDDEN: &str = "PERMISSION_FORBIDDEN";
pub const MAIN_LOCK_VIOLATION: &str = "MAIN_LOCK_VIOLATION";
pub const PROJECT_BUSY: &str = "PROJECT_BUSY";
pub const UNBOUND_HARNESS: &str = "UNBOUND_HARNESS";
pub const CONFIG_INVALID: &str = "CONFIG_INVALID";

pub const CFG_FILE: &str = "cfg.db";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConfigError {
    pub file: String,
    pub key: String,
    pub code: String,
    pub message: String,
}

impl ConfigError {
    pub fn new(
        file: impl Into<String>,
        key: impl Into<String>,
        code: &str,
        message: impl Into<String>,
    ) -> ConfigError {
        ConfigError {
            file: file.into(),
            key: key.into(),
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.file)?;
        if !self.key.is_empty() {
            write!(f, " at {}", self.key)?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for ConfigError {}
