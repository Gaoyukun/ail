use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTO_VERSION_UNSUPPORTED: &str = "PROTO_VERSION_UNSUPPORTED";
pub const PROTO_DECODE_ERROR: &str = "PROTO_DECODE_ERROR";
pub const PROTO_UNKNOWN_MESSAGE: &str = "PROTO_UNKNOWN_MESSAGE";
pub const PROTO_HANDSHAKE_REQUIRED: &str = "PROTO_HANDSHAKE_REQUIRED";
pub const PROTO_FRAME_TOO_LARGE: &str = "PROTO_FRAME_TOO_LARGE";
pub const PROTO_UNMATCHED_RESPONSE: &str = "PROTO_UNMATCHED_RESPONSE";
pub const CAPABILITY_NOT_NEGOTIATED: &str = "CAPABILITY_NOT_NEGOTIATED";
pub const LINK_TIMEOUT: &str = "LINK_TIMEOUT";
pub const LINK_CLOSED: &str = "LINK_CLOSED";
pub const LINK_DIAL_FAILED: &str = "LINK_DIAL_FAILED";
pub const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED";
pub const CLIENT_UNKNOWN: &str = "CLIENT_UNKNOWN";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrBody {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ErrBody {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> ErrBody {
        ErrBody {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtoError {
    pub code: String,
    pub message: String,
    pub fam: String,
    pub t: String,
    pub request: Option<u64>,
    pub remote: bool,
    pub details: Option<Value>,
}

impl ProtoError {
    pub fn new(code: &str, message: impl Into<String>) -> ProtoError {
        ProtoError {
            code: code.to_string(),
            message: message.into(),
            fam: String::new(),
            t: String::new(),
            request: None,
            remote: false,
            details: None,
        }
    }

    pub fn remote(body: ErrBody) -> ProtoError {
        ProtoError {
            code: body.code,
            message: body.message,
            fam: String::new(),
            t: String::new(),
            request: None,
            remote: true,
            details: body.details,
        }
    }

    pub fn at(mut self, fam: &str, t: &str) -> ProtoError {
        self.fam = fam.to_string();
        self.t = t.to_string();
        self
    }

    pub fn for_request(mut self, id: Option<u64>) -> ProtoError {
        self.request = id;
        self
    }

    pub fn closes(&self) -> bool {
        !self.remote
            && matches!(
                self.code.as_str(),
                PROTO_VERSION_UNSUPPORTED
                    | PROTO_DECODE_ERROR
                    | PROTO_UNKNOWN_MESSAGE
                    | PROTO_HANDSHAKE_REQUIRED
                    | PROTO_FRAME_TOO_LARGE
            )
    }

    pub fn body(&self) -> ErrBody {
        ErrBody {
            code: self.code.clone(),
            message: self.message.clone(),
            details: self.details.clone(),
        }
    }
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if !self.fam.is_empty() {
            write!(f, " ({}.{})", self.fam, self.t)?;
        }
        if self.remote {
            write!(f, " [reported by the peer]")?;
        }
        Ok(())
    }
}

impl std::error::Error for ProtoError {}
