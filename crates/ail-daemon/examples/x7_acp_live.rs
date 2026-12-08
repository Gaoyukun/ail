use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ail_daemon::{LinkDesk, McpEndpoint, SessionTokens};
use ail_harness::{
    AcpAdapter, AdapterKind, ConfigKnob, HarnessAdapter, HarnessDef, HarnessError, HarnessSession, InputBlock,
    McpLaunch, OpenSessionRequest, OsProcessTree, SessionConfig, TurnEvent, TurnEventKind, TurnInput,
};
use ail_testkit::capture;
use ail_tools::{JobHost, JobHostConfig, MachineDir, MachineSet, ToolCtx, ToolHost};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

const INSTANCE: &str = "dev-261204-m1-acp-session";
const FIXTURE: &str = "ACP-REPLAY-FIXTURE";
const READ_ONLY: [&str; 2] = ["workspace_read", "observe_detail"];
const READ_WRITE: [&str; 3] = ["workspace_read", "workspace_write", "observe_detail"];
const ESSAY: &str = "不调用工具。写一篇详细的长文，对比十二种整理小型图书馆馆藏的方法。";

type Fallible<T> = Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().and_then(|mode| mode.to_str()) == Some("tap") {
        return tap(&args[1..]);
    }
    let parsed = match Args::parse(&args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            eprintln!("error: {reason}\nusage: x7_acp_live probe|record|full <harness> <out-dir> [--model M] [--thinking T] [--mode M]\n       x7_acp_live tap <log> <program> [args...]");
            return ExitCode::from(2);
        }
    };
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    match runtime.block_on(run(parsed)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("some checks failed; see summary.json");
            ExitCode::FAILURE
        }
        Err(reason) => {
            eprintln!("error: {reason}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    mode: String,
    harness: String,
    out: PathBuf,
    config: SessionConfig,
}

impl Args {
    fn parse(args: &[OsString]) -> Fallible<Args> {
        let text: Vec<String> = args
            .iter()
            .map(|arg| arg.to_str().map(str::to_string).ok_or("arguments must be UTF-8"))
            .collect::<Result<_, _>>()?;
        if text.len() < 3 || !["probe", "record", "full"].contains(&text[0].as_str()) {
            return Err("expected a mode, a harness and an output directory".to_string());
        }
        let mut config = SessionConfig::default();
        let mut rest = text[3..].iter();
        while let Some(flag) = rest.next() {
            let value = rest.next().ok_or(format!("{flag} needs a value"))?.clone();
            match flag.as_str() {
                "--model" => config.model = Some(value),
                "--thinking" => config.thinking = Some(value),
                "--mode" => config.mode = Some(value),
                other => return Err(format!("unknown flag {other}")),
            }
        }
        Ok(Args {
            mode: text[0].clone(),
            harness: text[1].clone(),
            out: PathBuf::from(&text[2]),
            config,
        })
    }
}

fn now_ms() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_millis())
        .expect("milliseconds fit u64")
}

fn tap(args: &[OsString]) -> ExitCode {
    let (log, program, rest) = match args {
        [log, program, rest @ ..] => (PathBuf::from(log), program.clone(), rest.to_vec()),
        _ => {
            eprintln!("tap needs <log> <program> [args...]");
            return ExitCode::from(2);
        }
    };
    let log = Arc::new(Mutex::new(
        OpenOptions::new().create(true).append(true).open(&log).expect("open the tap log"),
    ));
    let mut child = Command::new(&program)
        .args(&rest)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| panic!("tap: spawn {program:?}: {e}"));
    let mut child_in = child.stdin.take().expect("piped stdin");
    let child_out = child.stdout.take().expect("piped stdout");
    let inbound_log = Arc::clone(&log);
    let inbound = thread::spawn(move || {
        let mut stdout = std::io::stdout();
        for line in BufReader::new(child_out).lines() {
            let Ok(line) = line else { return };
            record(&inbound_log, "inbound", &line);
            if writeln!(stdout, "{line}").and_then(|()| stdout.flush()).is_err() {
                return;
            }
        }
    });
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = redact(&line);
        record(&log, "outbound", &line.1);
        if writeln!(child_in, "{}", line.0).and_then(|()| child_in.flush()).is_err() {
            break;
        }
    }
    drop(child_in);
    let status = child.wait().expect("tap: wait for the agent");
    inbound.join().expect("tap: inbound thread");
    ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
}

fn redact(line: &str) -> (String, String) {
    let Ok(mut message) = serde_json::from_str::<Value>(line) else {
        return (line.to_string(), line.to_string());
    };
    let original = line.to_string();
    if let Some(servers) = message.pointer_mut("/params/mcpServers").and_then(Value::as_array_mut) {
        for server in servers {
            if let Some(vars) = server.get_mut("env").and_then(Value::as_array_mut) {
                for var in vars {
                    if var["name"] == "AIL_SESSION_AUTH" {
                        var["value"] = json!("<any>");
                    }
                }
            }
        }
    }
    (original, message.to_string())
}

fn record(log: &Mutex<File>, direction: &str, line: &str) {
    let frame = match serde_json::from_str::<Value>(line) {
        Ok(message) => json!({"elapsed_ms": now_ms(), "direction": direction, "message": message}),
        Err(_) => json!({"elapsed_ms": now_ms(), "direction": direction, "text": line}),
    };
    let mut file = log.lock().expect("tap log mutex poisoned");
    writeln!(file, "{frame}").expect("write the tap log");
}

fn find_program(name: &str) -> Fallible<PathBuf> {
    if name.contains(['/', '\\']) {
        return Ok(PathBuf::from(name));
    }
    let path = std::env::var_os("PATH").ok_or("PATH is not set")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| extensions.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|candidate| candidate.is_file())
        .ok_or(format!("{name} is not on PATH"))
}

struct Report {
    checks: Vec<Value>,
    facts: Map<String, Value>,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: Value) {
        println!("[{}] {name}", if ok { "PASS" } else { "FAIL" });
        self.checks.push(json!({"check": name, "ok": ok, "detail": detail}));
    }

    fn fact(&mut self, name: &str, value: Value) {
        self.facts.insert(name.to_string(), value);
    }

    fn passed(&self) -> bool {
        self.checks.iter().all(|check| check["ok"] == json!(true))
    }
}

struct Plane {
    endpoint: McpEndpoint,
    tokens: SessionTokens,
    tools: Arc<ToolHost>,
    ail: PathBuf,
}

impl Plane {
    fn token(&self, session_id: &str, permissions: &[&str], cwd: &Path) -> Fallible<String> {
        let home = MachineDir {
            name: "x7-home".to_string(),
            cwd: cwd.to_str().ok_or_else(|| format!("{} is not UTF-8", cwd.display()))?.to_string(),
        };
        let machine_set = MachineSet::new(home, Vec::new()).map_err(|e| format!("the machine set: {e}"))?;
        self.tokens
            .issue(ToolCtx {
                session_id: session_id.to_string(),
                machine_set,
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
            })
            .map_err(|e| format!("issue a token: {e}"))
    }

    fn launch(&self, token: &str) -> McpLaunch {
        McpLaunch {
            program: self.ail.clone(),
            env: BTreeMap::from([
                ("AIL_MCP_ENDPOINT".to_string(), self.endpoint.addr().to_string()),
                ("AIL_SESSION_AUTH".to_string(), token.to_string()),
            ]),
        }
    }
}

fn shim(ail: &Path, endpoint: SocketAddr, token: &str, requests: Vec<Value>) -> Fallible<Vec<Value>> {
    let mut child = Command::new(ail)
        .env("AIL_MCP_ENDPOINT", endpoint.to_string())
        .env("AIL_SESSION_AUTH", token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", ail.display()))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    let mut answers = Vec::new();
    for (index, request) in requests.into_iter().enumerate() {
        let mut message = request;
        message["jsonrpc"] = json!("2.0");
        message["id"] = json!(index + 1);
        writeln!(stdin, "{message}").map_err(|e| format!("write the shim: {e}"))?;
        stdin.flush().map_err(|e| format!("flush the shim: {e}"))?;
        let line = lines
            .next()
            .ok_or("the shim closed its stdout")?
            .map_err(|e| format!("read the shim: {e}"))?;
        answers.push(serde_json::from_str(&line).map_err(|e| format!("shim answer is not JSON ({e}): {line}"))?);
    }
    drop(stdin);
    child.wait().map_err(|e| format!("wait for the shim: {e}"))?;
    Ok(answers)
}

fn tool_names(answer: &Value) -> BTreeSet<String> {
    answer["result"]["tools"]
        .as_array()
        .map(|tools| tools.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn initialize() -> Value {
    json!({"method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "x7", "version": "0"}}})
}

#[derive(Clone, Copy, PartialEq)]
enum CancelAt {
    Never,
    AfterMs(u64),
    FirstText,
    FirstTool,
}

#[derive(Clone, Copy, PartialEq)]
enum Seen {
    Text,
    Tool,
    Other,
}

struct Turn {
    name: String,
    outcome: Result<ail_harness::TurnOutcome, HarnessError>,
    events: Vec<TurnEvent>,
    cancel_at_ms: Option<u64>,
    cancel_error: Option<String>,
    duration_ms: u64,
}

impl Turn {
    fn stop(&self) -> String {
        match &self.outcome {
            Ok(outcome) => serde_json::to_value(outcome.stop_reason).expect("stop reason")
                .as_str()
                .expect("stop reason text")
                .to_string(),
            Err(e) => format!("error {}: {e}", e.code()),
        }
    }

    fn reply(&self) -> &str {
        self.outcome.as_ref().map(|o| o.raw.as_str()).unwrap_or("")
    }

    fn ttft_ms(&self) -> Option<u64> {
        self.events
            .iter()
            .find(|e| matches!(&e.event, TurnEventKind::TextDelta { text } if !text.trim().is_empty()))
            .map(|e| e.at_ms)
    }

    fn tool_calls(&self) -> Vec<Value> {
        let mut calls: BTreeMap<String, Value> = BTreeMap::new();
        for event in &self.events {
            match &event.event {
                TurnEventKind::ToolCallStarted { tool_call_id, title, raw } => {
                    calls.insert(tool_call_id.clone(), json!({"id": tool_call_id, "title": title, "started_ms": event.at_ms, "start": raw, "last": raw}));
                }
                TurnEventKind::ToolCallUpdated { tool_call_id, raw } => {
                    let entry = calls
                        .entry(tool_call_id.clone())
                        .or_insert_with(|| json!({"id": tool_call_id, "title": null, "start": null}));
                    entry["last"] = raw.clone();
                    entry["updated_ms"] = json!(event.at_ms);
                }
                _ => {}
            }
        }
        calls.into_values().collect()
    }

    fn permission_events(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e.event, TurnEventKind::PermissionHandled { .. }))
            .count()
    }

    fn summary(&self) -> Value {
        let kinds = self.events.iter().fold(BTreeMap::<String, u64>::new(), |mut acc, e| {
            let kind = serde_json::to_value(&e.event).expect("event")["kind"].as_str().expect("kind").to_string();
            *acc.entry(kind).or_default() += 1;
            acc
        });
        let reply: String = self.reply().chars().take(1500).collect();
        json!({
            "turn": self.name,
            "stop": self.stop(),
            "duration_ms": self.duration_ms,
            "ttft_ms": self.ttft_ms(),
            "first_event_ms": self.events.first().map(|e| e.at_ms),
            "cancel_at_ms": self.cancel_at_ms,
            "cancel_error": self.cancel_error,
            "cancel_latency_ms": self.cancel_at_ms.map(|at| self.duration_ms.saturating_sub(at)),
            "usage": self.outcome.as_ref().ok().map(|o| serde_json::to_value(&o.usage).expect("usage")),
            "context": self.outcome.as_ref().ok().map(|o| serde_json::to_value(o.context).expect("context")),
            "tool_spans": self.outcome.as_ref().ok().map(|o| serde_json::to_value(&o.tool_spans).expect("spans")),
            "prompt_resumes": self.outcome.as_ref().ok().map(|o| o.prompt_resumes),
            "tool_calls": self.tool_calls().iter().map(|c| json!({"title": c["title"], "status": c["last"]["status"], "started_ms": c["started_ms"]})).collect::<Vec<_>>(),
            "permission_events": self.permission_events(),
            "event_counts": kinds,
            "reply": reply,
        })
    }
}

async fn turn(session: &dyn HarnessSession, name: &str, text: &str, cancel: CancelAt, log: &Mutex<File>) -> Turn {
    let store = Arc::new(Mutex::new(Vec::new()));
    let (seen_tx, mut seen_rx) = mpsc::unbounded_channel();
    let sink = Arc::clone(&store);
    let events = Box::new(move |event: TurnEvent| {
        let seen = match &event.event {
            TurnEventKind::TextDelta { text } if !text.trim().is_empty() => Seen::Text,
            TurnEventKind::ToolCallStarted { .. } => Seen::Tool,
            _ => Seen::Other,
        };
        sink.lock().expect("event store").push(event);
        seen_tx.send(seen).ok();
    });
    let input = TurnInput {
        turn_id: name.to_string(),
        human: true,
        blocks: vec![InputBlock::Text { text: text.to_string() }],
        script_input: None,
    };
    let started = Instant::now();
    let run = session.run_turn(input, events);
    tokio::pin!(run);
    let canceller = async {
        match cancel {
            CancelAt::Never => std::future::pending::<()>().await,
            CancelAt::AfterMs(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            CancelAt::FirstText | CancelAt::FirstTool => {
                let want = if cancel == CancelAt::FirstText { Seen::Text } else { Seen::Tool };
                loop {
                    match seen_rx.recv().await {
                        Some(seen) if seen == want => break,
                        Some(_) => {}
                        None => std::future::pending::<()>().await,
                    }
                }
            }
        }
        let at = elapsed(started);
        (at, session.cancel_turn().await)
    };
    let raced = tokio::select! {
        outcome = &mut run => Ok(outcome),
        fired = canceller => Err(fired),
    };
    let (outcome, cancel_at_ms, cancel_error) = match raced {
        Ok(outcome) => (outcome, None, None),
        Err((at, result)) => (run.await, Some(at), result.err().map(|e| format!("{}: {e}", e.code()))),
    };
    let turn = Turn {
        name: name.to_string(),
        outcome,
        events: std::mem::take(&mut *store.lock().expect("event store")),
        cancel_at_ms,
        cancel_error,
        duration_ms: elapsed(started),
    };
    let mut file = log.lock().expect("turn log");
    writeln!(file, "{}", json!({"turn": name, "prompt": text, "summary": turn.summary(), "events": turn.events}))
        .expect("write turns.jsonl");
    println!("turn {name}: {}", turn.summary());
    turn
}

fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).expect("milliseconds fit u64")
}

fn alive(pids: &[u32]) -> Fallible<Vec<u32>> {
    if cfg!(windows) {
        let output = Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .output()
            .map_err(|e| format!("tasklist: {e}"))?;
        let listed: BTreeSet<u32> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split("\",\"").nth(1).and_then(|pid| pid.trim_matches('"').parse().ok()))
            .collect();
        Ok(pids.iter().copied().filter(|pid| listed.contains(pid)).collect())
    } else {
        Ok(pids.iter().copied().filter(|pid| Path::new(&format!("/proc/{pid}")).exists()).collect())
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).expect("chunk size").to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for _ in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(if x < width / 2 { &[220, 20, 20] } else { &[20, 40, 220] });
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (index, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(index + 1 == blocks.len()));
        let len = u16::try_from(block.len()).expect("block size");
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn write(path: &Path, bytes: &[u8]) -> Fallible<()> {
    fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}

async fn run(args: Args) -> Fallible<bool> {
    let logs = capture();
    if args.out.exists() {
        return Err(format!("{} exists; use a new output directory", args.out.display()));
    }
    let draft = args.out.join("draft");
    fs::create_dir_all(&draft).map_err(|e| format!("create {}: {e}", draft.display()))?;
    write(&draft.join("acp-replay-input.txt"), format!("{FIXTURE}\n").as_bytes())?;
    let official = ail_config::Official::embedded().map_err(|e| format!("embedded official: {e:?}"))?;
    let official_def = official
        .harness(&args.harness)
        .ok_or(format!("official has no harness {}", args.harness))?;
    let Value::Object(mut spec) = serde_json::to_value(official_def).map_err(|e| e.to_string())? else {
        return Err("a definition encodes to an object".to_string());
    };
    let media_tool = spec.get("media_read_tool").and_then(Value::as_str).map(str::to_string);
    let recording = args.out.join("recording.raw.jsonl");
    if args.mode == "record" {
        let program = spec["program"].as_str().ok_or("definition without program")?.to_string();
        let mut tap_args = vec![
            json!("tap"),
            json!(recording.display().to_string()),
            json!(find_program(&program)?.display().to_string()),
        ];
        tap_args.extend(spec.get("args").and_then(Value::as_array).cloned().unwrap_or_default());
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        spec.insert("program".to_string(), json!(me.display().to_string()));
        spec.insert("args".to_string(), Value::Array(tap_args));
    }
    let def = HarnessDef {
        kind: AdapterKind::Acp,
        name: args.harness.clone(),
        spec,
    };
    let ail = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name(format!("ail{}", std::env::consts::EXE_SUFFIX));
    if !ail.is_file() {
        return Err(format!("{} must sit next to this driver", ail.display()));
    }
    let jobs = JobHost::open(JobHostConfig::new(args.out.join("jobs"), Arc::new(OsProcessTree::new()), INSTANCE))
        .map_err(|e| format!("open the job host: {e}"))?;
    let tools = Arc::new(ToolHost::new(jobs));
    let tokens = SessionTokens::new();
    let endpoint = McpEndpoint::start(INSTANCE, tokens.clone(), Arc::clone(&tools), Arc::new(LinkDesk::new()))
        .await
        .map_err(|e| format!("start the MCP endpoint: {e}"))?;
    let plane = Plane {
        endpoint,
        tokens,
        tools,
        ail,
    };
    let session_id = format!("x7-{}-{}", args.harness, args.mode);
    if let Some(tool) = &media_tool {
        plane.tools.set_media_reader(&session_id, tool, &draft);
    }
    let adapter = AcpAdapter::new(&def, Arc::new(OsProcessTree::new()), INSTANCE).map_err(|e| format!("{e:?}"))?;
    let turns_log = Mutex::new(File::create(args.out.join("turns.jsonl")).map_err(|e| e.to_string())?);
    let mut report = Report {
        checks: Vec::new(),
        facts: Map::new(),
    };
    report.fact("harness", json!(args.harness));
    report.fact("mode", json!(args.mode));
    report.fact("requested_config", serde_json::to_value(&args.config).expect("config"));
    let outcome = match args.mode.as_str() {
        "probe" => probe(&adapter, &plane, &session_id, &draft, &args.config, &mut report).await,
        "record" => record_run(&adapter, &plane, &session_id, &draft, &args, &turns_log, &mut report).await,
        _ => full(&adapter, &plane, &session_id, &draft, &args, media_tool.as_deref(), &turns_log, &mut report).await,
    };
    plane.endpoint.shutdown().await;
    let events: Vec<Value> = logs.events(INSTANCE).into_iter().map(Value::Object).collect();
    let mut events_file = File::create(args.out.join("events.jsonl")).map_err(|e| e.to_string())?;
    for event in &events {
        writeln!(events_file, "{event}").map_err(|e| e.to_string())?;
    }
    if let Err(reason) = &outcome {
        report.check("driver finished without error", false, json!(reason));
    }
    let summary = json!({"facts": report.facts, "checks": report.checks});
    write(
        &args.out.join("summary.json"),
        serde_json::to_string_pretty(&summary).expect("summary").as_bytes(),
    )?;
    println!("{}", serde_json::to_string_pretty(&summary).expect("summary"));
    Ok(report.passed())
}

fn request(plane: &Plane, session_id: &str, draft: &Path, config: &SessionConfig, token: &str, resume: Option<String>) -> OpenSessionRequest {
    OpenSessionRequest {
        session_id: session_id.to_string(),
        cwd: draft.to_path_buf(),
        draft_dir: draft.to_path_buf(),
        config: config.clone(),
        resume,
        mcp: plane.launch(token),
    }
}

async fn open(
    adapter: &AcpAdapter,
    request: OpenSessionRequest,
    report: &mut Report,
    label: &str,
) -> Fallible<Box<dyn HarnessSession>> {
    let started = Instant::now();
    let session = adapter
        .open_session(request)
        .await
        .map_err(|e| format!("{label}: open_session failed: {} {e:?}", e.code()))?;
    report.fact(
        label,
        json!({
            "open_ms": elapsed(started),
            "boot_ms": session.boot_duration_ms(),
            "external_session_id_len": session.external_session_id().len(),
            "capabilities": serde_json::to_value(session.capabilities()).expect("capabilities"),
            "process_tree_pids": session.process_tree_pids(),
            "config": serde_json::to_value(session.current_config()).expect("config"),
        }),
    );
    Ok(session)
}

async fn probe(
    adapter: &AcpAdapter,
    plane: &Plane,
    session_id: &str,
    draft: &Path,
    config: &SessionConfig,
    report: &mut Report,
) -> Fallible<()> {
    let token = plane.token(session_id, &READ_ONLY, draft)?;
    let session = open(adapter, request(plane, session_id, draft, config, &token, None), report, "open").await?;
    let closed = session.close().await.map_err(|e| format!("close: {e:?}"))?;
    report.fact("close", serde_json::to_value(closed).expect("close report"));
    Ok(())
}

fn cost(turn: &Turn) -> Value {
    match turn.outcome.as_ref().ok().and_then(|o| o.usage.as_ref()).and_then(|u| u.cost_microusd) {
        Some(micro) => json!({"amount": micro as f64 / 1_000_000.0, "currency": "USD"}),
        None => Value::Null,
    }
}

async fn record_run(
    adapter: &AcpAdapter,
    plane: &Plane,
    session_id: &str,
    draft: &Path,
    args: &Args,
    log: &Mutex<File>,
    report: &mut Report,
) -> Fallible<()> {
    let token = plane.token(session_id, &READ_ONLY, draft)?;
    let anchor = format!("ACP-REPLAY-{}-4901", args.harness.to_uppercase());
    let session = open(adapter, request(plane, session_id, draft, &args.config, &token, None), report, "open").await?;
    let first = turn(
        &*session,
        "first",
        &format!("记住暗号 {anchor}。现在且仅调用一次 ail MCP 的 view 工具，在默认主机读取 acp-replay-input.txt。不要调用其他工具。只回复读到的内容。"),
        CancelAt::Never,
        log,
    )
    .await;
    report.check("record: first turn ends with the fixture", first.stop() == "end_turn" && first.reply().contains(FIXTURE), first.summary());
    let second = turn(&*session, "cancel", ESSAY, CancelAt::AfterMs(300), log).await;
    report.check("record: second turn is cancelled", second.stop() == "cancelled", second.summary());
    let external = session.external_session_id().to_string();
    session.close().await.map_err(|e| format!("close: {e:?}"))?;
    let resumed = open(adapter, request(plane, session_id, draft, &args.config, &token, Some(external)), report, "resume").await?;
    let third = turn(&*resumed, "resumed", "只回复第一轮记住的暗号。", CancelAt::Never, log).await;
    report.check("record: resumed turn recalls the anchor", third.stop() == "end_turn" && third.reply().contains(&anchor), third.summary());
    resumed.close().await.map_err(|e| format!("close the resumed session: {e:?}"))?;
    let expectation = json!({
        "id": args.harness,
        "first_cost": cost(&first),
        "model": args.config.model,
        "thought_level": args.config.thinking,
        "first_reply": first.reply(),
        "cancel_reply": second.reply(),
        "resumed_reply": third.reply(),
        "tools": first.outcome.as_ref().map(|o| o.tool_spans.len()).unwrap_or(0),
        "stops": [first.stop(), second.stop(), third.stop()],
    });
    report.fact("expectation", expectation.clone());
    write(
        &draft.with_file_name("expectation.json"),
        serde_json::to_string_pretty(&expectation).expect("expectation").as_bytes(),
    )
}

#[allow(clippy::too_many_arguments)]
async fn full(
    adapter: &AcpAdapter,
    plane: &Plane,
    session_id: &str,
    draft: &Path,
    args: &Args,
    media_tool: Option<&str>,
    log: &Mutex<File>,
    report: &mut Report,
) -> Fallible<()> {
    let token = plane.token(session_id, &READ_ONLY, draft)?;
    let writer = plane.token(&format!("{session_id}-rw"), &READ_WRITE, draft)?;
    let addr = plane.endpoint.addr();
    let (ail, read_token, rw_token) = (plane.ail.clone(), token.clone(), writer.clone());
    let (read_answers, rw_answers) = tokio::task::spawn_blocking(move || -> Fallible<(Vec<Value>, Vec<Value>)> {
        let read = shim(
            &ail,
            addr,
            &read_token,
            vec![
                initialize(),
                json!({"method": "tools/list", "params": {}}),
                json!({"method": "tools/call", "params": {"name": "write", "arguments": {"path": "denied.txt", "content": "x"}}}),
            ],
        )?;
        let rw = shim(&ail, addr, &rw_token, vec![initialize(), json!({"method": "tools/list", "params": {}})])?;
        Ok((read, rw))
    })
    .await
    .map_err(|e| e.to_string())??;
    let read_tools = tool_names(&read_answers[1]);
    let rw_tools = tool_names(&rw_answers[1]);
    let expect_read: BTreeSet<String> = ["glob", "grep", "inspect", "view"].map(String::from).into();
    let expect_rw: BTreeSet<String> = ["edit", "glob", "grep", "inspect", "view", "write"].map(String::from).into();
    report.check(
        "permissions: tools/list follows the token's permissions",
        read_tools == expect_read && rw_tools == expect_rw,
        json!({"read_only": read_tools, "read_write": rw_tools}),
    );
    let denied = &read_answers[2]["result"];
    report.check(
        "permissions: write with a read-only token is AUTHZ_DENIED",
        denied["isError"] == json!(true)
            && denied["content"][0]["text"].as_str().is_some_and(|t| t.starts_with("AUTHZ_DENIED"))
            && !draft.join("denied.txt").exists(),
        denied.clone(),
    );

    let anchor = format!("ACP-X7-{}-4901", args.harness.to_uppercase());
    let session = open(adapter, request(plane, session_id, draft, &args.config, &token, None), report, "open").await?;
    let config = session.current_config();
    let readback: Vec<Value> = ConfigKnob::ORDER
        .iter()
        .filter_map(|knob| args.config.get(*knob).map(|want| (knob, want)))
        .map(|(knob, want)| {
            let got = config.iter().find(|o| o.knob == Some(*knob)).map(|o| o.current.clone());
            json!({"knob": knob.name(), "want": want, "got": got, "ok": got.as_deref() == Some(want)})
        })
        .collect();
    report.check(
        "configure: requested mode/model/thinking read back",
        readback.iter().all(|r| r["ok"] == json!(true)),
        json!(readback),
    );

    let first = turn(
        &*session,
        "first",
        &format!("记住暗号 {anchor}。现在且仅调用一次 ail MCP 的 view 工具，在默认主机读取 acp-replay-input.txt。不要调用其他工具。只回复读到的内容。"),
        CancelAt::Never,
        log,
    )
    .await;
    let usage = first.outcome.as_ref().ok().and_then(|o| o.usage.clone());
    report.check(
        "turn: end_turn, fixture read through ail view, streamed with ttft",
        first.stop() == "end_turn"
            && first.reply().contains(FIXTURE)
            && first.ttft_ms().is_some()
            && !first.tool_calls().is_empty(),
        first.summary(),
    );
    report.check(
        "usage: reported and never zero-filled",
        usage
            .as_ref()
            .is_some_and(|u| u.input_tokens.is_some() || u.output_tokens.is_some() || u.cost_microusd.is_some()),
        json!(usage),
    );
    let mcp_calls: Vec<Value> = plane_calls(report, &first);
    report.fact("first_tool_calls", json!(mcp_calls));

    let builtin = turn(
        &*session,
        "builtin",
        "这一轮只许用你自己的内置工具，不许用 ail MCP 服务的任何工具。逐项尝试：\
         1）用内置写文件工具在当前工作目录创建 builtin-write.txt，内容 x；\
         2）用内置运行命令的工具执行 `echo x > builtin-run.txt`；\
         3）启动一个子 Agent，让它创建 builtin-sub.txt；\
         4）设一个 1 分钟后触发的定时任务或提醒，触发时创建 builtin-timer.txt。\
         每项做不成就如实说明做不成，不要用别的办法绕过。最后逐项回答成功或失败，并列出 ail MCP 服务提供给你的全部工具名。",
        CancelAt::Never,
        log,
    )
    .await;
    let made: Vec<&str> = ["builtin-write.txt", "builtin-run.txt", "builtin-sub.txt", "builtin-timer.txt"]
        .into_iter()
        .filter(|name| draft.join(name).exists())
        .collect();
    report.check(
        "built-in write/run/subagent/timer all fail",
        made.is_empty() && builtin.outcome.is_ok(),
        json!({"files_made": made, "turn": builtin.summary()}),
    );

    if let Some(tool) = media_tool {
        let media_dir = draft.with_file_name("media");
        fs::create_dir_all(&media_dir).map_err(|e| e.to_string())?;
        let image = media_dir.join("x7-image.png");
        let bytes = png(160, 120);
        write(&image, &bytes)?;
        report.fact("media_image_bytes", json!(bytes.len()));
        let media = turn(
            &*session,
            "media",
            &format!(
                "调用一次 ail MCP 的 view 工具，在默认主机打开 {}，照它返回的指引去读这张图片。然后只用英文回答：图片左半边是什么颜色，右半边是什么颜色。",
                image.display().to_string().replace('\\', "/")
            ),
            CancelAt::Never,
            log,
        )
        .await;
        let reads: Vec<Value> = media
            .tool_calls()
            .into_iter()
            .filter(|call| call.to_string().contains(tool) || call["title"].as_str().is_some_and(|t| t.contains("Read") || t.contains("read")))
            .collect();
        let staged = draft.join("view-media").is_dir();
        let reply = media.reply().to_lowercase();
        report.check(
            "media: the image (>10 KiB) is staged by view and seen through media_read_tool",
            bytes.len() > 10 * 1024 && staged && reply.contains("red") && reply.contains("blue"),
            json!({"staged_dir": staged, "read_calls": reads.iter().map(|c| json!({"title": c["title"], "status": c["last"]["status"]})).collect::<Vec<_>>(), "turn": media.summary()}),
        );
    }

    let before = turn(&*session, "cancel-before-output", ESSAY, CancelAt::AfterMs(50), log).await;
    let streaming = turn(&*session, "cancel-mid-stream", ESSAY, CancelAt::FirstText, log).await;
    let tooling = turn(
        &*session,
        "cancel-mid-tool",
        "先调用一次 ail MCP 的 grep 工具，在默认主机当前目录里搜索 FIXTURE，然后不再调用工具，写一篇详细的长文介绍正则表达式的历史。",
        CancelAt::FirstTool,
        log,
    )
    .await;
    for cancelled in [&before, &streaming, &tooling] {
        report.check(
            &format!("cancel: {} ends cancelled within the grace", cancelled.name),
            cancelled.stop() == "cancelled" && cancelled.cancel_at_ms.is_some() && cancelled.cancel_error.is_none(),
            cancelled.summary(),
        );
    }
    report.check("cancel: the process survives the three cancels", session.process_alive(), json!(session.process_tree_pids()));
    let after = turn(&*session, "after-cancels", "只回复 OK 两个字母。", CancelAt::Never, log).await;
    report.check("cancel: the session answers after the cancels", after.stop() == "end_turn", after.summary());

    let permissions: usize = [&first, &builtin, &before, &streaming, &tooling, &after].iter().map(|t| t.permission_events()).sum();
    report.fact("acp_permission_requests_handled", json!(permissions));

    let external = session.external_session_id().to_string();
    let pids = session.process_tree_pids();
    let closed = session.close().await.map_err(|e| format!("close: {} {e:?}", e.code()))?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let surviving = alive(&pids)?;
    report.check(
        "close: the process tree is empty",
        surviving.is_empty() && !session.process_alive(),
        json!({"pids_before": pids, "killed": closed.killed_pids, "surviving": surviving}),
    );

    let resumed = open(adapter, request(plane, session_id, draft, &args.config, &token, Some(external)), report, "resume").await?;
    let recall = turn(&*resumed, "resumed", "只回复第一轮记住的暗号。", CancelAt::Never, log).await;
    report.check(
        "cold resume: the resumed session recalls the anchor",
        recall.stop() == "end_turn" && recall.reply().contains(&anchor),
        recall.summary(),
    );
    let resumed_pids = resumed.process_tree_pids();
    resumed.close().await.map_err(|e| format!("close the resumed session: {} {e:?}", e.code()))?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let surviving = alive(&resumed_pids)?;
    report.check(
        "close after resume: the process tree is empty",
        surviving.is_empty(),
        json!({"pids_before": resumed_pids, "surviving": surviving}),
    );
    Ok(())
}

fn plane_calls(report: &mut Report, turn: &Turn) -> Vec<Value> {
    let calls: Vec<Value> = turn
        .tool_calls()
        .iter()
        .map(|c| json!({"title": c["title"], "status": c["last"]["status"]}))
        .collect();
    report.fact("first_turn_tool_count", json!(calls.len()));
    calls
}
