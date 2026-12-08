use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ail_proto::fam::version::{Phase, Switch, SwitchOutcome, SwitchPhase, SwitchResult};
use ail_proto::{ErrBody, Link, Msg, Outcome, ProtoError, client_config, get_to, server_name};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio_rustls::TlsConnector;

use crate::daemon::{Running, VERSION};
use crate::error::{DaemonError, IO};
use crate::ui_upload::hex;
use crate::zones::sessions;

pub const SWITCH_EXIT_CODE: u8 = 75;
pub const LAUNCHER_ENV: &str = "AIL_LAUNCHER";
pub const SWITCH_NOT_SUPERVISED: &str = "SWITCH_NOT_SUPERVISED";
pub const SWITCH_ALREADY_ROLLED_BACK: &str = "SWITCH_ALREADY_ROLLED_BACK";
pub const DAEMON_RESTARTED: &str = "DAEMON_RESTARTED";
const HANDSHAKE_TIMEOUT_S: u64 = 30;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const BIN_DIR: &str = "bin";
const SWITCH_DIR: &str = "switch";
const PLAN: &str = "plan";
const TRIAL: &str = "trial";
const ACK: &str = "ack";
const RESULT: &str = "result";
const ROLLED_BACK_IDS: &str = "rolled_back_ids";
const LAUNCHER_LOG: &str = "logs/launcher.log";
const AUTHORITY: &str = "ail-desk";
const NOT_RUN: &str = "not run";

struct Queued {
    result: SwitchResult,
    report: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Switching {
    trial: Mutex<Option<String>>,
    results: Mutex<Vec<Queued>>,
    busy: Mutex<Option<String>>,
    exiting: AtomicBool,
}

struct Checked {
    sha256_ok: bool,
    probe: String,
    outcome: Result<(), String>,
}

pub fn launched_by_launcher(state_dir: &Path) -> Result<bool, DaemonError> {
    if !env::var_os(LAUNCHER_ENV).is_some_and(|value| value == "1") {
        return Ok(false);
    }
    let running = env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| DaemonError::io("locate the running ail executable", e))?;
    let installed = binary(state_dir, "");
    match fs::canonicalize(&installed) {
        Ok(installed) => Ok(installed == running),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(DaemonError::io(format!("resolve {}", installed.display()), e)),
    }
}

fn binary(state_dir: &Path, suffix: &str) -> PathBuf {
    state_dir
        .join(BIN_DIR)
        .join(format!("ail{}{suffix}", env::consts::EXE_SUFFIX))
}

fn record(state_dir: &Path, name: &str) -> PathBuf {
    state_dir.join(SWITCH_DIR).join(name)
}

fn read_values(path: &Path) -> Result<Option<BTreeMap<String, String>>, DaemonError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(DaemonError::io(format!("read {}", path.display()), e)),
    };
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let (key, value) = line.split_once('=').ok_or_else(|| {
            DaemonError::new(IO, format!("{} has a line that is not key=value: {line:?}", path.display()))
        })?;
        values.insert(key.to_string(), value.to_string());
    }
    Ok(Some(values))
}

fn value(values: &BTreeMap<String, String>, path: &Path, key: &str) -> Result<String, DaemonError> {
    values
        .get(key)
        .cloned()
        .ok_or_else(|| DaemonError::new(IO, format!("{} has no {key}=", path.display())))
}

fn write_values(path: &Path, values: &[(&str, &str)]) -> Result<(), DaemonError> {
    let dir = path.parent().expect("a switch record lives in the switch directory");
    fs::create_dir_all(dir).map_err(|e| DaemonError::io(format!("create {}", dir.display()), e))?;
    let text: String = values
        .iter()
        .map(|(key, value)| format!("{key}={}\n", value.replace(['\r', '\n'], " ")))
        .collect();
    let name = path.file_name().expect("a switch record has a file name").to_string_lossy();
    let staged = path.with_file_name(format!("{name}.tmp"));
    let mut file = File::create(&staged).map_err(|e| DaemonError::io(format!("create {}", staged.display()), e))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| DaemonError::io(format!("write {}", staged.display()), e))?;
    drop(file);
    fs::rename(&staged, path)
        .map_err(|e| DaemonError::io(format!("rename {} to {}", staged.display(), path.display()), e))
}

fn remove(path: &Path) -> Result<(), DaemonError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(DaemonError::io(format!("remove {}", path.display()), e)),
    }
}

fn rolled_back_ids(path: &Path) -> Result<Vec<String>, DaemonError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(str::to_string).collect()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(DaemonError::io(format!("read {}", path.display()), e)),
    }
}

fn sha256_file(path: &Path) -> Result<String, DaemonError> {
    let mut file = File::open(path).map_err(|e| DaemonError::io(format!("open {}", path.display()), e))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher).map_err(|e| DaemonError::io(format!("read {}", path.display()), e))?;
    Ok(hex(&hasher.finalize()))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), DaemonError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| DaemonError::io(format!("make {} executable", path.display()), e))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), DaemonError> {
    Ok(())
}

async fn blocking<T, F>(work: F) -> Result<T, DaemonError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DaemonError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| DaemonError::io("a blocking step of the version switch", e))?
}

fn now_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds since 1970 fit in i64")
}

impl Switching {
    pub(crate) fn load(state_dir: &Path, supervised: bool) -> Result<Switching, DaemonError> {
        let switching = Switching::default();
        if !supervised {
            return Ok(switching);
        }
        let trial = record(state_dir, TRIAL);
        if let Some(values) = read_values(&trial)? {
            *switching.trial.lock().expect("switching mutex poisoned") = Some(value(&values, &trial, "switch_id")?);
        }
        let result = record(state_dir, RESULT);
        if let Some(values) = read_values(&result)? {
            let reason = format!(
                "{}; {} was rolled back to {VERSION}; see {}",
                value(&values, &result, "reason")?,
                value(&values, &result, "to_version")?,
                state_dir.join(LAUNCHER_LOG).display()
            );
            switching.queue(
                SwitchResult {
                    switch_id: value(&values, &result, "switch_id")?,
                    outcome: SwitchOutcome::RolledBack,
                    version: VERSION.to_string(),
                    reason: Some(reason),
                },
                Some(result),
            );
        }
        Ok(switching)
    }

    pub(crate) fn trial(&self) -> Option<String> {
        self.trial.lock().expect("switching mutex poisoned").clone()
    }

    pub(crate) fn exiting(&self) -> bool {
        self.exiting.load(Ordering::SeqCst)
    }

    fn queue(&self, result: SwitchResult, report: Option<PathBuf>) {
        self.results
            .lock()
            .expect("switching mutex poisoned")
            .push(Queued { result, report });
    }
}

pub(crate) async fn welcomed(running: &Running, link: &Link) -> Result<(), DaemonError> {
    let trial = running.switching.trial.lock().expect("switching mutex poisoned").take();
    if let Some(switch_id) = trial {
        let ack = record(&running.config.state_dir, ACK);
        let id = switch_id.clone();
        blocking(move || write_values(&ack, &[("switch_id", &id), ("status", "committed"), ("version", VERSION)])).await?;
        running.switching.queue(
            SwitchResult {
                switch_id,
                outcome: SwitchOutcome::Switched,
                version: VERSION.to_string(),
                reason: None,
            },
            None,
        );
    }
    flush(running, link).await
}

pub(crate) async fn hello_refused(running: &Running, err: &ProtoError) -> Result<(), DaemonError> {
    let trial = running.switching.trial.lock().expect("switching mutex poisoned").take();
    let Some(switch_id) = trial else {
        return Ok(());
    };
    let ack = record(&running.config.state_dir, ACK);
    let reason = format!("{}: {}", err.code, err.message);
    blocking(move || write_values(&ack, &[("switch_id", &switch_id), ("status", "rejected"), ("reason", &reason)])).await
}

async fn flush(running: &Running, link: &Link) -> Result<(), DaemonError> {
    let queued = mem::take(&mut *running.switching.results.lock().expect("switching mutex poisoned"));
    let mut left = Vec::new();
    for item in queued {
        let sent = Msg::new("version", "result", &item.result).and_then(|msg| link.send(msg));
        match (sent, item.report) {
            (Ok(()), None) => {}
            (Ok(()), Some(path)) => {
                tracing::error!(
                    event = "switch.rolled_back",
                    instance = %running.config.instance,
                    client = %running.hello.client_name,
                    switch_id = %item.result.switch_id,
                    reason = item.result.reason.as_deref().expect("a launcher rollback carries its reason"),
                    restored_version = VERSION,
                );
                blocking(move || remove(&path)).await?;
            }
            (Err(err), report) => {
                unsent(running, "result", &item.result.switch_id, &err);
                left.push(Queued {
                    result: item.result,
                    report,
                });
            }
        }
    }
    running
        .switching
        .results
        .lock()
        .expect("switching mutex poisoned")
        .splice(0..0, left);
    Ok(())
}

fn unsent(running: &Running, t: &str, switch_id: &str, err: &ProtoError) {
    tracing::warn!(
        event = "switch.unsent",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        t,
        switch_id,
        code = %err.code,
        detail = %err.message,
    );
}

fn refuse(running: &Running, switch_id: &str, code: &str, message: String) -> ErrBody {
    tracing::warn!(
        event = "switch.refused",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        switch_id,
        code,
        detail = %message,
    );
    ErrBody::new(code, message)
}

pub(crate) async fn accept(running: Arc<Running>, body: Switch, link: Link) -> Outcome {
    let state_dir = running.config.state_dir.clone();
    if !running.config.supervised {
        return Err(refuse(
            &running,
            &body.switch_id,
            SWITCH_NOT_SUPERVISED,
            format!(
                "this daemon was not started by the launcher from {}; only a resident daemon (ail daemon install) switches versions",
                binary(&state_dir, "").display()
            ),
        ));
    }
    let ids = record(&state_dir, ROLLED_BACK_IDS);
    let rolled_back = blocking(move || rolled_back_ids(&ids))
        .await
        .map_err(|e| ErrBody::new(e.code(), e.message()))?;
    if rolled_back.contains(&body.switch_id) {
        return Err(refuse(
            &running,
            &body.switch_id,
            SWITCH_ALREADY_ROLLED_BACK,
            format!(
                "switch {} was rolled back on this client and is not tried again; start a new switch",
                body.switch_id
            ),
        ));
    }
    let busy = {
        let mut busy = running.switching.busy.lock().expect("switching mutex poisoned");
        match busy.as_ref() {
            Some(other) => Some(other.clone()),
            None => {
                *busy = Some(body.switch_id.clone());
                None
            }
        }
    };
    match busy {
        Some(other) => {
            running.switching.queue(
                SwitchResult {
                    switch_id: body.switch_id.clone(),
                    outcome: SwitchOutcome::RolledBack,
                    version: VERSION.to_string(),
                    reason: Some(format!("switch {other} is still in progress on this client")),
                },
                None,
            );
            let running = running.clone();
            tokio::spawn(async move { report(&running, &link).await });
        }
        None => {
            tokio::spawn(run(running.clone(), body, link));
        }
    }
    Msg::ok("version").map_err(|e| e.body())
}

async fn report(running: &Running, link: &Link) {
    if let Err(err) = flush(running, link).await {
        tracing::error!(
            event = "switch.report_failed",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            code = err.code(),
            detail = %err,
        );
    }
}

fn phase(running: &Running, link: &Link, switch_id: &str, phase: SwitchPhase) {
    let body = Phase {
        switch_id: switch_id.to_string(),
        phase,
        at: now_ms(),
    };
    if let Err(err) = Msg::new("version", "phase", &body).and_then(|msg| link.send(msg)) {
        unsent(running, "phase", switch_id, &err);
    }
}

async fn fail(running: &Running, link: &Link, switch_id: &str, staged: PathBuf, reason: String) {
    let reason = match blocking(move || remove(&staged)).await {
        Ok(()) => reason,
        Err(err) => format!("{reason}; then {err}"),
    };
    running.switching.queue(
        SwitchResult {
            switch_id: switch_id.to_string(),
            outcome: SwitchOutcome::RolledBack,
            version: VERSION.to_string(),
            reason: Some(reason),
        },
        None,
    );
    *running.switching.busy.lock().expect("switching mutex poisoned") = None;
    report(running, link).await;
}

async fn run(running: Arc<Running>, body: Switch, link: Link) {
    let state_dir = running.config.state_dir.clone();
    let staged = binary(&state_dir, ".staged");
    phase(&running, &link, &body.switch_id, SwitchPhase::Preflight);
    let checked = preflight(&running, &body, &staged).await;
    tracing::info!(
        event = "switch.received",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        switch_id = %body.switch_id,
        version = %body.version,
        sha256 = %body.sha256,
        sha256_ok = checked.sha256_ok,
        version_probe = %checked.probe,
        failure = checked.outcome.as_ref().err().map(String::as_str).unwrap_or_default(),
    );
    if let Err(reason) = checked.outcome {
        return fail(&running, &link, &body.switch_id, staged, reason).await;
    }
    phase(&running, &link, &body.switch_id, SwitchPhase::Draining);
    let drained = sessions::drain(&running, &link).await;
    let (terminated_jobs, jobs_failed) = match running.tools.jobs().interrupt().await {
        Ok(ids) => (ids, None),
        Err(err) => (Vec::new(), Some(format!("background jobs: {}: {}", err.code, err.message))),
    };
    let failed: Vec<String> = drained.failed.into_iter().chain(jobs_failed).collect();
    let failure = failed.join("; ");
    tracing::info!(
        event = "switch.draining",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        switch_id = %body.switch_id,
        phase = "draining",
        terminated_sessions = %json!(drained.closed),
        terminated_jobs = %json!(terminated_jobs),
        failure = %failure,
    );
    if !failed.is_empty() {
        return fail(&running, &link, &body.switch_id, staged, format!("draining failed: {failure}")).await;
    }
    let plan = record(&state_dir, PLAN);
    let timeout = HANDSHAKE_TIMEOUT_S.to_string();
    let values = [
        ("switch_id", body.switch_id.clone()),
        ("from_version", VERSION.to_string()),
        ("to_version", body.version.clone()),
        ("to_sha256", body.sha256.clone()),
        ("timeout_s", timeout),
    ];
    let written = blocking(move || {
        let values: Vec<(&str, &str)> = values.iter().map(|(key, value)| (*key, value.as_str())).collect();
        write_values(&plan, &values)
    })
    .await;
    if let Err(err) = written {
        return fail(&running, &link, &body.switch_id, staged, format!("the switch plan was not written: {err}")).await;
    }
    running.switching.exiting.store(true, Ordering::SeqCst);
    running.cancel.cancel();
}

async fn preflight(running: &Running, body: &Switch, staged: &Path) -> Checked {
    let refused = |sha256_ok: bool, probe: &str, reason: String| Checked {
        sha256_ok,
        probe: probe.to_string(),
        outcome: Err(reason),
    };
    let size = match download(running, &body.sha256, staged).await {
        Ok(size) => size,
        Err(reason) => return refused(false, NOT_RUN, reason),
    };
    let path = staged.to_path_buf();
    let digest = match blocking(move || sha256_file(&path)).await {
        Ok(digest) => digest,
        Err(err) => return refused(false, NOT_RUN, err.to_string()),
    };
    if digest != body.sha256 {
        return refused(
            false,
            NOT_RUN,
            format!(
                "SHA-256 mismatch: expected {}, the {size} bytes downloaded hash to {digest}",
                body.sha256
            ),
        );
    }
    let path = staged.to_path_buf();
    if let Err(err) = blocking(move || make_executable(&path)).await {
        return refused(true, NOT_RUN, err.to_string());
    }
    match probe(staged, &body.version).await {
        Ok(line) => Checked {
            sha256_ok: true,
            probe: line,
            outcome: Ok(()),
        },
        Err((line, reason)) => refused(true, &line, reason),
    }
}

async fn download(running: &Running, sha256: &str, staged: &Path) -> Result<u64, String> {
    let target = &running.target;
    let config = client_config(&target.identity).map_err(|e| format!("client TLS config: {e}"))?;
    let tcp = TcpStream::connect(&target.desk)
        .await
        .map_err(|e| format!("connect {}: {e}", target.desk))?;
    let tls = TlsConnector::from(config)
        .connect(server_name(), tcp)
        .await
        .map_err(|e| format!("TLS to {}: {e}", target.desk))?;
    let dir = staged.parent().expect("the staged binary lives in bin/");
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("create {}: {e}", dir.display()))?;
    let mut file = tokio::fs::File::create(staged)
        .await
        .map_err(|e| format!("create {}: {e}", staged.display()))?;
    let path = format!("/artifacts/{sha256}");
    let size = get_to(tls, AUTHORITY, &path, &mut file)
        .await
        .map_err(|e| format!("download {path} from {}: {e}", target.desk))?;
    file.sync_all()
        .await
        .map_err(|e| format!("write {}: {e}", staged.display()))?;
    Ok(size)
}

async fn probe(staged: &Path, version: &str) -> Result<String, (String, String)> {
    let mut command = Command::new(staged);
    command
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command.spawn().map_err(|e| {
        let line = format!("cannot run {} version: {e}", staged.display());
        (line.clone(), format!("`ail version` of the new build failed: {line}"))
    })?;
    let output = match tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output()).await {
        Err(_) => {
            return Err((
                format!("no answer within {PROBE_TIMEOUT:?}"),
                format!("`ail version` of the new build did not finish within {PROBE_TIMEOUT:?}"),
            ));
        }
        Ok(Err(e)) => {
            let line = format!("cannot wait for {} version: {e}", staged.display());
            return Err((line.clone(), format!("`ail version` of the new build failed: {line}")));
        }
        Ok(Ok(output)) => output,
    };
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err((
            format!("{}: {stderr}", output.status),
            format!("`ail version` of the new build exited with {}: {stderr}", output.status),
        ));
    }
    let mut words = stdout.split_whitespace();
    if words.next() != Some("ail") || words.next() != Some(version) {
        return Err((
            stdout.clone(),
            format!("`ail version` of the new build printed {stdout:?}, not version {version}"),
        ));
    }
    Ok(stdout)
}
