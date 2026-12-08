use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ail_git::{CliGit, GitOps};
use ail_proto::{Dialer, Identity, WsDialer, cert_from_pem, key_from_pem};
use serde::{Deserialize, Serialize};

use crate::adapters::{AdapterSelect, BuiltinAdapters};
use crate::error::{CONFIG_MISSING, CONFIG_PARSE, DaemonError, IDENTITY_INVALID};
use crate::terminal::PtyGate;
use crate::ui_build::NodeEnv;

pub const CONFIG_FILE: &str = "daemon.toml";
pub const IDENTITY_DIR: &str = "identity";
const CLIENT_CERT: &str = "client.pem";
const CLIENT_KEY: &str = "client.key";
const CA_CERT: &str = "ca.pem";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DaemonToml {
    pub(crate) desk: String,
    pub(crate) client_name: String,
    pub(crate) projects_dir: PathBuf,
}

#[derive(Clone)]
pub struct DaemonConfig {
    pub state_dir: PathBuf,
    pub instance: String,
    pub dialer: Arc<dyn Dialer>,
    pub git: Arc<dyn GitOps>,
    pub adapters: Arc<dyn AdapterSelect>,
    pub harness_programs: BTreeMap<String, String>,
    pub heartbeat: Duration,
    pub request_timeout: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    pub config_poll: Duration,
    pub node: NodeEnv,
    pub pty_gate: PtyGate,
    pub home: Option<PathBuf>,
    pub supervised: bool,
}

impl DaemonConfig {
    pub fn new(state_dir: impl Into<PathBuf>, instance: impl Into<String>) -> DaemonConfig {
        let instance = instance.into();
        DaemonConfig {
            home: std::env::home_dir(),
            state_dir: state_dir.into(),
            dialer: Arc::new(WsDialer),
            git: Arc::new(CliGit::new()),
            adapters: Arc::new(BuiltinAdapters::new(instance.clone())),
            harness_programs: BTreeMap::new(),
            instance,
            heartbeat: Duration::from_secs(15),
            request_timeout: Duration::from_secs(60),
            reconnect_min: Duration::from_secs(1),
            reconnect_max: Duration::from_secs(30),
            config_poll: Duration::from_secs(5),
            node: NodeEnv::from_process(),
            pty_gate: PtyGate::default(),
            supervised: false,
        }
    }
}

pub(crate) fn read_toml(state_dir: &Path) -> Result<DaemonToml, DaemonError> {
    let path = state_dir.join(CONFIG_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(DaemonError::new(
                CONFIG_MISSING,
                format!("{} does not exist; run ail join first", path.display()),
            ));
        }
        Err(e) => return Err(DaemonError::io(format!("read {}", path.display()), e)),
    };
    toml::from_str(&text)
        .map_err(|e| DaemonError::new(CONFIG_PARSE, format!("{}: {e}", path.display())))
}

fn read_identity_file(dir: &Path, name: &str) -> Result<String, DaemonError> {
    let path = dir.join(name);
    fs::read_to_string(&path).map_err(|e| {
        DaemonError::new(IDENTITY_INVALID, format!("read {}: {e}", path.display()))
    })
}

pub(crate) fn read_identity(state_dir: &Path) -> Result<Identity, DaemonError> {
    let dir = state_dir.join(IDENTITY_DIR);
    let invalid = |e: ail_proto::ProtoError| DaemonError::new(IDENTITY_INVALID, e.to_string());
    Ok(Identity {
        cert: cert_from_pem(&read_identity_file(&dir, CLIENT_CERT)?).map_err(invalid)?,
        key: key_from_pem(&read_identity_file(&dir, CLIENT_KEY)?).map_err(invalid)?,
        ca: cert_from_pem(&read_identity_file(&dir, CA_CERT)?).map_err(invalid)?,
    })
}

pub(crate) fn joined(state_dir: &Path) -> bool {
    state_dir.join(CONFIG_FILE).exists() || state_dir.join(IDENTITY_DIR).exists()
}

#[cfg(unix)]
fn restrict(options: &mut OpenOptions, secret: bool) {
    use std::os::unix::fs::OpenOptionsExt;
    if secret {
        options.mode(0o600);
    }
}

#[cfg(not(unix))]
fn restrict(_options: &mut OpenOptions, _secret: bool) {}

fn write_file(path: &Path, text: &str, secret: bool) -> Result<(), DaemonError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    restrict(&mut options, secret);
    let mut file = options
        .open(path)
        .map_err(|e| DaemonError::io(format!("create {}", path.display()), e))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| DaemonError::io(format!("write {}", path.display()), e))
}

pub(crate) struct NewIdentity<'a> {
    pub(crate) key_pem: &'a str,
    pub(crate) cert_pem: &'a str,
    pub(crate) ca_pem: &'a str,
}

pub(crate) fn write_joined(
    state_dir: &Path,
    identity: NewIdentity<'_>,
    toml: &DaemonToml,
) -> Result<(), DaemonError> {
    let dir = state_dir.join(IDENTITY_DIR);
    fs::create_dir(&dir).map_err(|e| DaemonError::io(format!("create {}", dir.display()), e))?;
    write_file(&dir.join(CLIENT_KEY), identity.key_pem, true)?;
    write_file(&dir.join(CLIENT_CERT), identity.cert_pem, false)?;
    write_file(&dir.join(CA_CERT), identity.ca_pem, false)?;
    let text = toml::to_string(toml)
        .map_err(|e| DaemonError::io(format!("encode {CONFIG_FILE}"), e))?;
    write_file(&state_dir.join(CONFIG_FILE), &text, false)
}
