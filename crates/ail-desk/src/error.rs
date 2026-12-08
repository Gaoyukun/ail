use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use ail_store::StoreError;

use crate::config::Plane;

#[derive(Debug)]
pub enum DeskError {
    ConfigMissing {
        path: PathBuf,
    },
    ConfigParse {
        path: PathBuf,
        message: String,
    },
    ConfigSchema {
        path: PathBuf,
        message: String,
    },
    WildcardBindForbidden {
        plane: Plane,
        addr: SocketAddr,
    },
    ListenerAddressConflict {
        plane: Plane,
        addr: SocketAddr,
        detail: String,
    },
    TlsStateCorrupt {
        dir: PathBuf,
        present: Vec<String>,
    },
    Tls(String),
    Ui(String),
    Store(StoreError),
    Io {
        context: String,
        message: String,
    },
}

impl DeskError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ConfigMissing { .. } => "CONFIG_MISSING",
            Self::ConfigParse { .. } => "CONFIG_PARSE",
            Self::ConfigSchema { .. } => "CONFIG_SCHEMA",
            Self::WildcardBindForbidden { .. } => "WILDCARD_BIND_FORBIDDEN",
            Self::ListenerAddressConflict { .. } => "LISTENER_ADDRESS_CONFLICT",
            Self::TlsStateCorrupt { .. } => "TLS_STATE_CORRUPT",
            Self::Tls(_) => ail_proto::TLS_CONFIG,
            Self::Ui(_) => "UI_ASSETS_INVALID",
            Self::Store(err) => err.code(),
            Self::Io { .. } => "IO",
        }
    }

    pub(crate) fn io(context: impl Into<String>, err: impl fmt::Display) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for DeskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Self::Store(err) = self {
            return write!(f, "{err}");
        }
        write!(f, "{}: ", self.code())?;
        match self {
            Self::ConfigMissing { path } => write!(f, "{} does not exist", path.display()),
            Self::ConfigParse { path, message } => write!(f, "{}: {message}", path.display()),
            Self::ConfigSchema { path, message } => write!(f, "{}: {message}", path.display()),
            Self::WildcardBindForbidden { plane, addr } => write!(
                f,
                "{} must bind explicit addresses, not the wildcard {addr}",
                plane.name()
            ),
            Self::ListenerAddressConflict {
                plane,
                addr,
                detail,
            } => write!(f, "{} cannot bind {addr}: {detail}", plane.name()),
            Self::TlsStateCorrupt { dir, present } => write!(
                f,
                "{} holds only part of the CA and server credentials ({}); restore the missing files or remove the directory so a new CA is created",
                dir.display(),
                present.join(", ")
            ),
            Self::Tls(message) | Self::Ui(message) => write!(f, "{message}"),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
            Self::Store(_) => Ok(()),
        }
    }
}

impl std::error::Error for DeskError {}

impl From<StoreError> for DeskError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}
