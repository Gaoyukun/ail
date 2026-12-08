use std::collections::BTreeMap;
use std::io::{self, PipeReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ail_proto::fam::session::{ChatBlock, ChatBlockKind, StopReason};
use bytes::Bytes;
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Full};
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::adapter::{
    AdapterKind, CloseReport, ConfigKnob, ConfigOption, HarnessAdapter, HarnessDef,
    HarnessSession, OpenSessionRequest, SessionCapabilities, TurnEvents, TurnInput, TurnOutcome,
};
use crate::error::HarnessError;
use crate::os_process::output::{self, OutputRead, OutputStop};
use crate::process::{ProcessTree, TreeCommand, TreeHandle, TreeProcess};

pub const SCRIPT_ENGINE: &str = "script-engine";
pub const REPORT_FILE_ENV: &str = "AIL_REPORT_FILE";
pub const OUTPUT_TAIL_BYTES: usize = 2048;
const TREE_EMPTY_WAIT: Duration = Duration::from_secs(5);
const TREE_POLL: Duration = Duration::from_millis(20);
const OUTPUT_GRACE: Duration = Duration::from_secs(2);
const READ_CHUNK: usize = 8192;
const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScriptMode {
    ExitCode,
    ReportFile,
    Http,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptSpec {
    mode: ScriptMode,
    #[serde(default)]
    argv: Vec<String>,
    url: Option<String>,
    timeout_ms: u64,
    rollback_to: Option<String>,
}

pub struct ScriptEngine {
    spec: Arc<ScriptSpec>,
    tree: Arc<dyn ProcessTree>,
}

impl ScriptEngine {
    pub fn new(def: &HarnessDef, tree: Arc<dyn ProcessTree>) -> Result<ScriptEngine, HarnessError> {
        let boot = |reason: String| HarnessError::BootFailed { reason };
        if def.kind != AdapterKind::Script {
            return Err(boot(format!(
                "harness {} is not a script definition",
                def.name
            )));
        }
        let spec: ScriptSpec = serde_json::from_value(Value::Object(def.spec.clone()))
            .map_err(|e| boot(format!("harness {} has an invalid script spec: {e}", def.name)))?;
        let shape_ok = match spec.mode {
            ScriptMode::Http => spec.url.is_some() && spec.argv.is_empty(),
            ScriptMode::ExitCode | ScriptMode::ReportFile => {
                spec.url.is_none() && !spec.argv.is_empty()
            }
        };
        if !shape_ok || spec.timeout_ms == 0 {
            return Err(boot(format!(
                "harness {}: mode {:?} takes {} and a positive timeout_ms",
                def.name,
                spec.mode,
                if spec.mode == ScriptMode::Http {
                    "a url and no argv"
                } else {
                    "a non-empty argv and no url"
                }
            )));
        }
        Ok(ScriptEngine {
            spec: Arc::new(spec),
            tree,
        })
    }
}

impl HarnessAdapter for ScriptEngine {
    fn harness_id(&self) -> &str {
        SCRIPT_ENGINE
    }

    fn interactive(&self) -> bool {
        false
    }

    fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> BoxFuture<'_, Result<Box<dyn HarnessSession>, HarnessError>> {
        Box::pin(async move {
            if request.resume.is_some() {
                return Err(HarnessError::ResumeUnsupported);
            }
            if !request.cwd.is_dir() {
                return Err(HarnessError::BootFailed {
                    reason: format!(
                        "the working directory {} of session {} is not a directory",
                        request.cwd.display(),
                        request.session_id
                    ),
                });
            }
            let session: Box<dyn HarnessSession> = Box::new(ScriptSession {
                spec: self.spec.clone(),
                tree: self.tree.clone(),
                id: request.session_id,
                cwd: request.cwd,
                env: request.mcp.env,
                state: Mutex::new(SessionState::default()),
                turn: tokio::sync::Mutex::new(()),
            });
            Ok(session)
        })
    }
}

#[derive(Default)]
struct SessionState {
    closed: bool,
    cancel: Option<Arc<Notify>>,
    live: Option<Arc<dyn TreeHandle>>,
}

struct ScriptSession {
    spec: Arc<ScriptSpec>,
    tree: Arc<dyn ProcessTree>,
    id: String,
    cwd: PathBuf,
    env: BTreeMap<String, String>,
    state: Mutex<SessionState>,
    turn: tokio::sync::Mutex<()>,
}

fn failed(
    reason: &str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    output_tail: impl Into<String>,
) -> HarnessError {
    HarnessError::TurnFailed {
        reason: reason.to_string(),
        exit_code,
        signal,
        output_tail: output_tail.into(),
    }
}

enum End {
    Exited(io::Result<ExitStatus>),
    Timeout,
    Cancelled,
}

#[derive(Default)]
struct Capture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    tail: Vec<u8>,
}

impl Capture {
    fn push(&mut self, stderr: bool, bytes: &[u8]) {
        if stderr {
            self.stderr.extend_from_slice(bytes);
        } else {
            self.stdout.extend_from_slice(bytes);
        }
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > 2 * OUTPUT_TAIL_BYTES {
            let cut = self.tail.len() - OUTPUT_TAIL_BYTES;
            self.tail.drain(..cut);
        }
    }

    fn tail(&self) -> String {
        tail_text(&self.tail)
    }

    fn raw(&self) -> String {
        let mut raw = String::from_utf8_lossy(&self.stdout).into_owned();
        if !self.stderr.is_empty() {
            if !raw.is_empty() && !raw.ends_with('\n') {
                raw.push('\n');
            }
            raw.push_str("[stderr]\n");
            raw.push_str(&String::from_utf8_lossy(&self.stderr));
        }
        raw
    }
}

fn tail_text(bytes: &[u8]) -> String {
    let mut start = bytes.len().saturating_sub(OUTPUT_TAIL_BYTES);
    while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start += 1;
    }
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

fn pump(
    mut pipe: PipeReader,
    mut read: OutputRead,
    capture: Arc<Mutex<Capture>>,
    stderr: bool,
) -> io::Result<()> {
    read.prepare(&pipe)?;
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let n = read.read(&mut pipe, &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        capture
            .lock()
            .expect("script capture mutex poisoned")
            .push(stderr, &buf[..n]);
    }
}

fn report_summary(report: &Value) -> String {
    match report.get("summary").and_then(Value::as_str) {
        Some(summary) => summary.to_string(),
        None => String::new(),
    }
}

fn turn_outcome(stop_reason: StopReason, raw: String, report: Option<Value>) -> TurnOutcome {
    let summary = match (&report, stop_reason) {
        (Some(report), _) => report_summary(report),
        (None, StopReason::Cancelled) => "cancelled".to_string(),
        (None, _) => String::new(),
    };
    TurnOutcome {
        stop_reason,
        blocks: vec![ChatBlock {
            kind: ChatBlockKind::AssistantMessage,
            summary,
            content: json!({ "text": raw }),
        }],
        raw,
        usage: None,
        context: None,
        tool_spans: Vec::new(),
        report,
        prompt_resumes: 0,
    }
}

async fn clear_tree(tree: &Arc<dyn TreeHandle>) -> Result<Vec<u32>, HarnessError> {
    let terminated = tree.terminate();
    let deadline = Instant::now() + TREE_EMPTY_WAIT;
    loop {
        let pids = tree.pids().map_err(|e| {
            failed(
                "tree_check_failed",
                None,
                None,
                format!("listing the script's process tree: {e}"),
            )
        })?;
        if pids.is_empty() {
            return Ok(pids);
        }
        if Instant::now() >= deadline {
            if let Err(e) = &terminated {
                tracing::error!(
                    event = "script.terminate_failed",
                    surviving_pids = ?pids,
                    error = %e,
                    "terminating the script's process tree failed"
                );
            }
            return Ok(pids);
        }
        tokio::time::sleep(TREE_POLL).await;
    }
}

impl ScriptSession {
    fn set_live(&self, live: Option<Arc<dyn TreeHandle>>) {
        self.state.lock().expect("script session mutex poisoned").live = live;
    }

    fn listed(&self, live: &Arc<dyn TreeHandle>) -> Vec<u32> {
        match live.pids() {
            Ok(pids) => pids,
            Err(e) => {
                tracing::error!(
                    event = "script.tree_check_failed",
                    session_id = %self.id,
                    error = %e,
                    "listing the script's process tree failed"
                );
                Vec::new()
            }
        }
    }

    async fn run_command(&self, input: &Value, cancel: &Notify) -> Result<TurnOutcome, HarnessError> {
        let spec = &self.spec;
        let report_dir = match spec.mode {
            ScriptMode::ReportFile => Some(
                tempfile::Builder::new()
                    .prefix("ail-report-")
                    .tempdir()
                    .map_err(|e| {
                        failed(
                            "spawn_failed",
                            None,
                            None,
                            format!("creating the report directory: {e}"),
                        )
                    })?,
            ),
            ScriptMode::ExitCode | ScriptMode::Http => None,
        };
        let report_file = report_dir.as_ref().map(|dir| dir.path().join("report.json"));
        let mut env = self.env.clone();
        if let Some(path) = &report_file {
            let path = path.to_str().ok_or_else(|| {
                failed(
                    "spawn_failed",
                    None,
                    None,
                    format!("the report path {} is not UTF-8", path.display()),
                )
            })?;
            env.insert(REPORT_FILE_ENV.to_string(), path.to_string());
        }
        let command = TreeCommand {
            program: PathBuf::from(&spec.argv[0]),
            args: spec.argv[1..].to_vec(),
            cwd: self.cwd.clone(),
            env,
            env_remove: Vec::new(),
        };
        let channel_failed = |e: io::Error| {
            failed(
                "spawn_failed",
                None,
                None,
                format!("creating an output channel: {e}"),
            )
        };
        let (stop_out, read_out) = output::channel().map_err(channel_failed)?;
        let (stop_err, read_err) = output::channel().map_err(channel_failed)?;
        let TreeProcess {
            tree,
            child,
            stdin,
            stdout,
            stderr,
        } = self
            .tree
            .spawn(&command)
            .map_err(|e| failed("spawn_failed", None, None, e.to_string()))?;
        self.set_live(Some(tree.clone()));
        let capture = Arc::new(Mutex::new(Capture::default()));
        let line = format!("{input}\n");
        let writer = tokio::task::spawn_blocking(move || {
            let mut stdin = stdin;
            stdin.write_all(line.as_bytes())
        });
        let out_capture = capture.clone();
        let out_task =
            tokio::task::spawn_blocking(move || pump(stdout, read_out, out_capture, false));
        let err_capture = capture.clone();
        let err_task =
            tokio::task::spawn_blocking(move || pump(stderr, read_err, err_capture, true));
        let mut wait = child.wait();
        let end = tokio::select! {
            status = &mut wait => End::Exited(status),
            () = tokio::time::sleep(Duration::from_millis(spec.timeout_ms)) => End::Timeout,
            () = cancel.notified() => End::Cancelled,
        };
        drop(wait);
        let survivors = clear_tree(&tree).await;
        let survivors = match survivors {
            Ok(survivors) => survivors,
            Err(e) => {
                stop_reads(stop_out, stop_err).await;
                return Err(e);
            }
        };
        if !survivors.is_empty() {
            stop_reads(stop_out, stop_err).await;
            tracing::error!(
                event = "script.tree_survived",
                session_id = %self.id,
                surviving_pids = ?survivors,
                "the script's process tree is not empty after termination"
            );
            return Err(HarnessError::CloseFailed {
                surviving_pids: survivors,
            });
        }
        self.set_live(None);
        let readers = async { (out_task.await, err_task.await) };
        tokio::pin!(readers);
        let (out_read, err_read) =
            match tokio::time::timeout(OUTPUT_GRACE, &mut readers).await {
                Ok(read) => read,
                Err(_) => {
                    tracing::warn!(
                        event = "script.output_held_open",
                        session_id = %self.id,
                        grace_ms = OUTPUT_GRACE.as_millis() as u64,
                        "a process outside the script's tree still holds its output; reading stopped"
                    );
                    stop_reads(stop_out, stop_err).await;
                    readers.await
                }
            };
        for read in [out_read, err_read] {
            match read {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return Err(failed(
                        "output_read_failed",
                        None,
                        None,
                        format!("reading the script's output: {e}"),
                    ));
                }
                Err(e) => {
                    return Err(failed(
                        "output_read_failed",
                        None,
                        None,
                        format!("the output reader stopped: {e}"),
                    ));
                }
            }
        }
        match writer.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) if e.kind() == io::ErrorKind::BrokenPipe => {}
            Ok(Err(e)) => tracing::warn!(
                event = "script.stdin_failed",
                session_id = %self.id,
                error = %e,
                "writing the turn input to the script's stdin failed"
            ),
            Err(e) => tracing::warn!(
                event = "script.stdin_failed",
                session_id = %self.id,
                error = %e,
                "the stdin writer stopped"
            ),
        }
        let capture = std::mem::take(&mut *capture.lock().expect("script capture mutex poisoned"));
        let tail = capture.tail();
        match end {
            End::Timeout => Err(failed("timeout", None, None, tail)),
            End::Cancelled => Ok(turn_outcome(StopReason::Cancelled, capture.raw(), None)),
            End::Exited(Err(e)) => Err(failed(
                "wait_failed",
                None,
                None,
                format!("waiting for the script: {e}"),
            )),
            End::Exited(Ok(status)) => {
                let written = match report_file.clone() {
                    Some(path) => Some(
                        tokio::task::spawn_blocking(move || std::fs::read(path))
                            .await
                            .map_err(|e| failed("wait_failed", None, None, format!("the report file reader stopped: {e}")))?,
                    ),
                    None => None,
                };
                let report = self.settle(status, report_file.as_deref().zip(written), &tail)?;
                Ok(turn_outcome(StopReason::EndTurn, capture.raw(), Some(report)))
            }
        }
    }

    fn settle(
        &self,
        status: ExitStatus,
        report_file: Option<(&Path, std::io::Result<Vec<u8>>)>,
        tail: &str,
    ) -> Result<Value, HarnessError> {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(signal) = status.signal() {
                return Err(failed("killed_by_signal", None, Some(signal), tail));
            }
        }
        let code = status.code().ok_or_else(|| {
            failed(
                "wait_failed",
                None,
                None,
                format!("the script ended without an exit code: {status}"),
            )
        })?;
        #[cfg(windows)]
        if (code as u32) & 0xF000_0000 == 0xC000_0000 {
            return Err(failed("killed_by_signal", Some(code), None, tail));
        }
        match (self.spec.mode, report_file) {
            (ScriptMode::ReportFile, Some((path, written))) => {
                let bytes = written.map_err(|e| {
                    failed(
                        "missing_report_file",
                        Some(code),
                        None,
                        format!("{tail}\n[{REPORT_FILE_ENV} {}: {e}]", path.display()),
                    )
                })?;
                match serde_json::from_slice::<Value>(&bytes) {
                    Ok(report @ Value::Object(_)) => Ok(report),
                    Ok(_) => Err(failed(
                        "corrupted_report_file",
                        Some(code),
                        None,
                        format!("{tail}\n[{REPORT_FILE_ENV} does not hold a JSON object]"),
                    )),
                    Err(e) => Err(failed(
                        "corrupted_report_file",
                        Some(code),
                        None,
                        format!("{tail}\n[{REPORT_FILE_ENV} is not JSON: {e}]"),
                    )),
                }
            }
            _ => {
                let summary = format!("exit_code={code}");
                match (code, self.spec.rollback_to.is_some()) {
                    (0, false) => Ok(json!({ "state": "done", "summary": summary })),
                    (0, true) => Ok(json!({ "state": "done", "summary": summary, "verdict": "pass" })),
                    (_, true) => Ok(json!({
                        "state": "done",
                        "summary": summary,
                        "verdict": "revise",
                        "reason": tail,
                    })),
                    (_, false) => Err(failed("non_zero_exit", Some(code), None, tail)),
                }
            }
        }
    }

    async fn run_http(&self, input: &Value, cancel: &Notify) -> Result<TurnOutcome, HarnessError> {
        let url = self
            .spec
            .url
            .as_deref()
            .expect("an http script spec has a url");
        let target = HttpTarget::parse(url)
            .map_err(|reason| failed("http_transport_error", None, None, reason))?;
        let body = serde_json::to_vec(input).map_err(|e| {
            failed(
                "http_transport_error",
                None,
                None,
                format!("encoding the turn input: {e}"),
            )
        })?;
        let exchanged = tokio::select! {
            exchanged = target.post(body) => exchanged,
            () = tokio::time::sleep(Duration::from_millis(self.spec.timeout_ms)) => {
                return Err(failed("timeout", None, None, format!("POST {url} did not answer in time")));
            }
            () = cancel.notified() => {
                return Ok(turn_outcome(StopReason::Cancelled, String::new(), None));
            }
        };
        let (status, bytes) =
            exchanged.map_err(|reason| failed("http_transport_error", None, None, reason))?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let tail = tail_text(&bytes);
        if !(200..300).contains(&status) {
            return Err(failed("http_non_2xx", Some(i32::from(status)), None, tail));
        }
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(report @ Value::Object(_)) => {
                Ok(turn_outcome(StopReason::EndTurn, text, Some(report)))
            }
            _ => Err(failed(
                "corrupted_report_file",
                Some(i32::from(status)),
                None,
                tail,
            )),
        }
    }
}

async fn stop_reads(out: OutputStop, err: OutputStop) {
    for stop in [out, err] {
        if let Err(e) = stop.cancel().await {
            tracing::error!(
                event = "script.output_stop_failed",
                error = %e,
                "stopping a script output reader failed"
            );
        }
    }
}

struct HttpTarget {
    authority: String,
    address: String,
    path: String,
}

impl HttpTarget {
    fn parse(url: &str) -> Result<HttpTarget, String> {
        let Some(rest) = url.strip_prefix("http://") else {
            return Err(format!(
                "{url}: the script engine posts over plain http:// only"
            ));
        };
        let (authority, path) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(format!("{url} has no host"));
        }
        let address = if authority.rsplit_once(':').is_some_and(|(_, port)| {
            !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
        }) {
            authority.to_string()
        } else {
            format!("{authority}:80")
        };
        Ok(HttpTarget {
            authority: authority.to_string(),
            address,
            path: path.to_string(),
        })
    }

    async fn post(&self, body: Vec<u8>) -> Result<(u16, Bytes), String> {
        let stream = tokio::net::TcpStream::connect(&self.address)
            .await
            .map_err(|e| format!("connect {}: {e}", self.address))?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| format!("HTTP handshake with {}: {e}", self.authority))?;
        let request = hyper::Request::post(self.path.as_str())
            .header(HOST, self.authority.as_str())
            .header(CONTENT_TYPE, "application/json")
            .header(CONNECTION, "close")
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| format!("build POST {}: {e}", self.path))?;
        let path = self.path.clone();
        let exchange = async move {
            let response = sender
                .send_request(request)
                .await
                .map_err(|e| format!("POST {path}: {e}"))?;
            drop(sender);
            let status = response.status().as_u16();
            let bytes = response
                .into_body()
                .collect()
                .await
                .map_err(|e| format!("read the response of POST {path}: {e}"))?
                .to_bytes();
            Ok::<_, String>((status, bytes))
        };
        let (exchanged, connection) = tokio::join!(exchange, conn);
        let exchanged = exchanged?;
        connection.map_err(|e| format!("HTTP connection to {}: {e}", self.authority))?;
        Ok(exchanged)
    }
}

impl HarnessSession for ScriptSession {
    fn external_session_id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> SessionCapabilities {
        SessionCapabilities::default()
    }

    fn boot_duration_ms(&self) -> u64 {
        0
    }

    fn process_alive(&self) -> bool {
        self.state
            .lock()
            .expect("script session mutex poisoned")
            .live
            .is_some()
    }

    fn process_tree_pids(&self) -> Vec<u32> {
        let live = self
            .state
            .lock()
            .expect("script session mutex poisoned")
            .live
            .clone();
        match live {
            Some(live) => self.listed(&live),
            None => Vec::new(),
        }
    }

    fn current_config(&self) -> Vec<ConfigOption> {
        Vec::new()
    }

    fn set_config(
        &self,
        knob: ConfigKnob,
        _value: String,
    ) -> BoxFuture<'_, Result<Vec<ConfigOption>, HarnessError>> {
        Box::pin(async move {
            Err(HarnessError::ConfigKnobUnavailable { knob })
        })
    }

    fn run_turn(
        &self,
        input: TurnInput,
        _events: TurnEvents,
    ) -> BoxFuture<'_, Result<TurnOutcome, HarnessError>> {
        Box::pin(async move {
            if input.human {
                return Err(HarnessError::NonInteractiveSession);
            }
            let Ok(_turn) = self.turn.try_lock() else {
                return Err(HarnessError::TurnAlreadyActive);
            };
            let cancel = {
                let mut state = self.state.lock().expect("script session mutex poisoned");
                if state.closed {
                    return Err(HarnessError::SessionClosed);
                }
                match state.live.clone() {
                    Some(live) => Err(live),
                    None => {
                        let cancel = Arc::new(Notify::new());
                        state.cancel = Some(cancel.clone());
                        Ok(cancel)
                    }
                }
            };
            let cancel = match cancel {
                Ok(cancel) => cancel,
                Err(live) => {
                    return Err(HarnessError::CloseFailed {
                        surviving_pids: self.listed(&live),
                    });
                }
            };
            let Some(script_input) = input.script_input else {
                self.state.lock().expect("script session mutex poisoned").cancel = None;
                return Err(HarnessError::ProtocolError {
                    code: INVALID_PARAMS,
                    message: format!(
                        "turn {} of script session {} has no script input",
                        input.turn_id, self.id
                    ),
                });
            };
            let result = match self.spec.mode {
                ScriptMode::Http => self.run_http(&script_input, &cancel).await,
                ScriptMode::ExitCode | ScriptMode::ReportFile => {
                    self.run_command(&script_input, &cancel).await
                }
            };
            self.state.lock().expect("script session mutex poisoned").cancel = None;
            result
        })
    }

    fn cancel_turn(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move {
            let state = self.state.lock().expect("script session mutex poisoned");
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            if let Some(cancel) = &state.cancel {
                cancel.notify_one();
            }
            Ok(())
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<CloseReport, HarnessError>> {
        Box::pin(async move {
            let cancel = {
                let mut state = self.state.lock().expect("script session mutex poisoned");
                if state.closed {
                    return Err(HarnessError::SessionClosed);
                }
                state.closed = true;
                state.cancel.clone()
            };
            if let Some(cancel) = cancel {
                cancel.notify_one();
            }
            let _turn = self.turn.lock().await;
            let live = self
                .state
                .lock()
                .expect("script session mutex poisoned")
                .live
                .clone();
            let Some(live) = live else {
                return Ok(CloseReport::default());
            };
            let before = self.listed(&live);
            let survivors = clear_tree(&live).await?;
            if !survivors.is_empty() {
                return Err(HarnessError::CloseFailed {
                    surviving_pids: survivors,
                });
            }
            self.set_live(None);
            Ok(CloseReport {
                killed_pids: before,
            })
        })
    }
}
