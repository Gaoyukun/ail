use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{self, Path, PathBuf};
use std::time::Duration;

use ail_proto::{
    CLIENT_UNKNOWN, DialTarget, Dialer, Empty, ErrBody, JOIN_CODE_INVALID,
    JOIN_FINGERPRINT_MISMATCH, JoinCode, LINK_DIAL_FAILED, LinkConfig, Msg, PAIR_PATH,
    PairRequest, PairResponse, ProtoError, WsDialer, cert_from_pem, connect, fingerprint, hex,
    pairing_config, post_json, server_name, valid_client_name,
};
use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::config::{self, DaemonToml, NewIdentity};
use crate::daemon::{self, VERSION};
use crate::dir;
use crate::error::{
    ALREADY_JOINED, CONFIG_MISSING, DATA_DIR_LOCKED, DaemonError, INVALID_ARGUMENT,
};
use crate::probe;

const PAIR_TIMEOUT: Duration = Duration::from_secs(30);

pub struct JoinRequest {
    pub desk: String,
    pub code: String,
    pub name: String,
    pub state_dir: PathBuf,
    pub projects_dir: PathBuf,
    pub instance: String,
}

pub async fn join(request: JoinRequest) -> Result<String, DaemonError> {
    let code = JoinCode::parse(&request.code).ok_or_else(|| {
        DaemonError::new(
            JOIN_CODE_INVALID,
            "the join code is malformed; pass the code printed by ail desk join-code",
        )
    })?;
    if !valid_client_name(&request.name) {
        return Err(DaemonError::new(
            INVALID_ARGUMENT,
            format!(
                "client name {:?} must be 1-64 characters of A-Z a-z 0-9 . _ -",
                request.name
            ),
        ));
    }
    let projects_dir = path::absolute(&request.projects_dir).map_err(|e| {
        DaemonError::io(
            format!("resolve --projects-dir {}", request.projects_dir.display()),
            e,
        )
    })?;
    let state_dir = request.state_dir.clone();
    let instance = request.instance.clone();
    let local_projects = projects_dir.clone();
    let lock = tokio::task::spawn_blocking(move || {
        let lock = dir::claim(&state_dir, &instance)?;
        if config::joined(&state_dir) {
            return Err(DaemonError::new(
                ALREADY_JOINED,
                format!(
                    "{} already holds {} or {}/; this state directory has joined a desk",
                    state_dir.display(),
                    config::CONFIG_FILE,
                    config::IDENTITY_DIR
                ),
            ));
        }
        fs::create_dir_all(&local_projects).map_err(|e| {
            DaemonError::io(
                format!("create projects directory {}", local_projects.display()),
                e,
            )
        })?;
        Ok(lock)
    })
    .await
    .map_err(|e| DaemonError::io("prepare the state and projects directories", e))??;
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| DaemonError::io("generate the client key", e))?;
    let pair = PairRequest {
        code: code.render(),
        name: request.name.clone(),
        public_key: hex(key.public_key_raw()),
        os: env::consts::OS.to_string(),
        arch: env::consts::ARCH.to_string(),
        version: VERSION.to_string(),
    };
    let paired = match tokio::time::timeout(PAIR_TIMEOUT, pair_with(&request.desk, &code, &pair))
        .await
    {
        Ok(paired) => paired?,
        Err(_) => {
            return Err(DaemonError::new(
                LINK_DIAL_FAILED,
                format!(
                    "{}: pairing did not finish within {} s",
                    request.desk,
                    PAIR_TIMEOUT.as_secs()
                ),
            ));
        }
    };
    let ca = cert_from_pem(&paired.ca_pem)?;
    if fingerprint(&ca) != code.fingerprint {
        return Err(DaemonError::new(
            JOIN_FINGERPRINT_MISMATCH,
            "the CA certificate returned by the desk does not match the join code",
        ));
    }
    if paired.client_name != request.name {
        return Err(DaemonError::new(
            INVALID_ARGUMENT,
            format!(
                "the desk registered {:?} instead of the requested {:?}",
                paired.client_name, request.name
            ),
        ));
    }
    let toml = DaemonToml {
        desk: request.desk.clone(),
        client_name: paired.client_name.clone(),
        projects_dir,
    };
    let key_pem = key.serialize_pem();
    let state_dir = request.state_dir.clone();
    let client_name = paired.client_name.clone();
    tokio::task::spawn_blocking(move || {
        config::write_joined(
            &state_dir,
            NewIdentity {
                key_pem: &key_pem,
                cert_pem: &paired.cert_pem,
                ca_pem: &paired.ca_pem,
            },
            &toml,
        )?;
        drop(lock);
        Ok::<_, DaemonError>(())
    })
    .await
    .map_err(|e| DaemonError::io("write the identity", e))??;
    Ok(client_name)
}

pub struct Left {
    pub client_name: String,
    pub already_revoked: bool,
}

pub async fn leave(state_dir: &Path, instance: &str) -> Result<Left, DaemonError> {
    let dir = state_dir.to_path_buf();
    let owner = instance.to_string();
    let (lock, toml, identity, probed) = tokio::task::spawn_blocking(move || {
        if !config::joined(&dir) {
            return Err(DaemonError::new(
                CONFIG_MISSING,
                format!(
                    "{} holds neither {} nor {}/; this state directory has not joined a desk",
                    dir.display(),
                    config::CONFIG_FILE,
                    config::IDENTITY_DIR
                ),
            ));
        }
        let lock = dir::claim(&dir, &owner).map_err(|err| match err.code() {
            DATA_DIR_LOCKED => DaemonError::new(
                DATA_DIR_LOCKED,
                format!(
                    "{}; stop the running ail daemon run, or uninstall the resident service with ail daemon uninstall --instance {owner}, then run ail leave again",
                    err.message()
                ),
            ),
            _ => err,
        })?;
        let toml = config::read_toml(&dir)?;
        let identity = config::read_identity(&dir)?;
        let probed = probe::probe(&owner, &BTreeMap::new());
        Ok((lock, toml, identity, probed))
    })
    .await
    .map_err(|e| DaemonError::io("read the state directory", e))??;
    let target = DialTarget {
        desk: toml.desk.clone(),
        identity,
    };
    let already_revoked = match WsDialer.dial(&target).await {
        Ok(transport) => {
            let home = daemon::home_text(std::env::home_dir().as_deref())?;
            let hello = daemon::hello(toml.client_name.clone(), probed.capabilities, probed.harnesses, home);
            let config = LinkConfig::new(instance.to_string(), toml.client_name.clone());
            let (link, _welcome) = connect(transport, hello, config).await?;
            let answered = match Msg::new("link", "leave", Empty {}) {
                Ok(request) => link.request(request).await,
                Err(err) => Err(err),
            };
            link.close("the client left the desk").await;
            answered?;
            false
        }
        Err(err) if err.remote && err.code == CLIENT_UNKNOWN => true,
        Err(err) => return Err(err.into()),
    };
    let dir = state_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let identity = dir.join(config::IDENTITY_DIR);
        fs::remove_dir_all(&identity)
            .map_err(|e| DaemonError::io(format!("remove {}", identity.display()), e))?;
        let toml_path = dir.join(config::CONFIG_FILE);
        fs::remove_file(&toml_path)
            .map_err(|e| DaemonError::io(format!("remove {}", toml_path.display()), e))?;
        drop(lock);
        Ok::<_, DaemonError>(())
    })
    .await
    .map_err(|e| DaemonError::io("remove the identity", e))??;
    Ok(Left {
        client_name: toml.client_name,
        already_revoked,
    })
}

fn dial_failed(desk: &str, detail: impl std::fmt::Display) -> DaemonError {
    DaemonError::new(LINK_DIAL_FAILED, format!("{desk}: {detail}"))
}

async fn pair_with(
    desk: &str,
    code: &JoinCode,
    pair: &PairRequest,
) -> Result<PairResponse, DaemonError> {
    let (tls, pinned) = pairing_config(&code.fingerprint)?;
    let tcp = TcpStream::connect(desk)
        .await
        .map_err(|e| dial_failed(desk, format!("TCP connect: {e}")))?;
    let stream = match TlsConnector::from(tls).connect(server_name(), tcp).await {
        Ok(stream) => stream,
        Err(_) if pinned.mismatched() => {
            return Err(DaemonError::new(
                JOIN_FINGERPRINT_MISMATCH,
                format!(
                    "{desk} presented a certificate chain without the CA fingerprint in the join code; nothing was written"
                ),
            ));
        }
        Err(e) => return Err(dial_failed(desk, format!("TLS handshake: {e}"))),
    };
    let body = serde_json::to_value(pair).map_err(|e| DaemonError::io("encode the pairing request", e))?;
    let response = post_json(stream, desk, PAIR_PATH, &body)
        .await
        .map_err(|e| dial_failed(desk, e))?;
    if response.status != 200 {
        let err: ErrBody = serde_json::from_value(response.body.clone()).map_err(|e| {
            dial_failed(
                desk,
                format!(
                    "POST {PAIR_PATH} answered HTTP {} with an unexpected body ({e}): {}",
                    response.status, response.body
                ),
            )
        })?;
        return Err(ProtoError::remote(err).into());
    }
    serde_json::from_value(response.body).map_err(|e| {
        dial_failed(desk, format!("POST {PAIR_PATH} answered with an unexpected body: {e}"))
    })
}
