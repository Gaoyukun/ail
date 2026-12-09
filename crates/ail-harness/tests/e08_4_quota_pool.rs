use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ail_harness::{
    AcpAdapter, AdapterKind, HarnessAdapter, HarnessDef, McpLaunch, OpenSessionRequest,
    ProcessTree, SessionConfig, TreeChild, TreeCommand, TreeHandle, TreeProcess,
};
use ail_testkit::temp_dir;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

const INSTANCE: &str = "dev-e08-4-quota-pool";

struct CaptureEnvAgent {
    spawned_envs: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
}

struct Alive(Arc<AtomicBool>);
struct Exited(oneshot::Receiver<()>);

impl TreeHandle for Alive {
    fn pids(&self) -> io::Result<Vec<u32>> {
        Ok(if self.0.load(Ordering::SeqCst) {
            vec![std::process::id()]
        } else {
            Vec::new()
        })
    }

    fn terminate(&self) -> io::Result<()> {
        Ok(())
    }
}

impl TreeChild for Exited {
    fn pid(&self) -> u32 {
        std::process::id()
    }

    fn wait(self: Box<Self>) -> BoxFuture<'static, io::Result<ExitStatus>> {
        let Exited(exited) = *self;
        Box::pin(async move {
            let _ = exited.await;
            Ok(ExitStatus::default())
        })
    }
}

impl ProcessTree for CaptureEnvAgent {
    fn spawn(&self, command: &TreeCommand) -> io::Result<TreeProcess> {
        let captured = command.env.clone();
        self.spawned_envs.lock().expect("env mutex").push(captured);

        let (agent_in, stdin) = io::pipe()?;
        let (stdout, agent_out) = io::pipe()?;
        let (stderr, agent_err) = io::pipe()?;
        let alive = Arc::new(AtomicBool::new(true));
        let running = Arc::clone(&alive);
        let (done, exited) = oneshot::channel();
        thread::spawn(move || {
            serve(agent_in, agent_out);
            drop(agent_err);
            let _ = done.send(());
            running.store(false, Ordering::SeqCst);
        });
        Ok(TreeProcess {
            tree: Arc::new(Alive(alive)),
            child: Box::new(Exited(exited)),
            stdin,
            stdout,
            stderr,
        })
    }
}

fn serve(input: PipeReader, mut output: PipeWriter) {
    let mut send = |frame: Value| {
        let _ = writeln!(output, "{frame}").and_then(|()| output.flush());
    };
    for line in BufReader::new(input).lines() {
        let Ok(line) = line else { break };
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            break;
        };
        let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str()) else {
            continue;
        };
        let result = match method {
            "initialize" => json!({
                "protocolVersion": 1,
                "agentInfo": {"name": "quota-pool-scripted", "version": "1.0.0"},
                "agentCapabilities": {},
            }),
            "session/new" => json!({"sessionId": "ext-quota-pool"}),
            other => panic!("unexpected method {other}: {line}"),
        };
        send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
}

async fn open_and_capture_env(
    root: &Path,
    kind: &str,
    env_dir: &str,
    candidates: Vec<&str>,
    extra_env: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let draft = root.join("draft");
    std::fs::create_dir_all(&draft).expect("draft dir");
    let mut adapter_env = BTreeMap::from([
        ("HOME".to_string(), json!(root.display().to_string())),
        ("USERPROFILE".to_string(), json!(root.display().to_string())),
    ]);
    for (k, v) in extra_env {
        adapter_env.insert(k, json!(v));
    }
    let def = HarnessDef {
        kind: AdapterKind::Acp,
        name: kind.to_string(),
        spec: Map::from_iter([
            ("program".to_string(), json!("quota-pool-agent")),
            ("env".to_string(), Value::Object(Map::from_iter(adapter_env))),
            (
                "prep".to_string(),
                json!([{
                    "step": "select_quota_home",
                    "note": "test select_quota_home",
                    "params": {
                        "kind": kind,
                        "env_dir": env_dir,
                        "candidates": candidates,
                    },
                }]),
            ),
        ]),
    };
    let spawned_envs = Arc::new(Mutex::new(Vec::new()));
    let adapter = AcpAdapter::new(
        &def,
        Arc::new(CaptureEnvAgent {
            spawned_envs: Arc::clone(&spawned_envs),
        }),
        INSTANCE,
    )
    .expect("valid AcpAdapter");
    let session = adapter
        .open_session(OpenSessionRequest {
            session_id: "s-quota".to_string(),
            cwd: draft.clone(),
            draft_dir: draft,
            config: SessionConfig::default(),
            resume: None,
            mcp: McpLaunch {
                program: root.join("bin").join("ail"),
                env: BTreeMap::new(),
            },
        })
        .await
        .expect("open session");
    session.close().await.expect("close session");
    let captured = spawned_envs.lock().expect("env mutex").pop().expect("spawned");
    captured
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_wildcard_quota_pool_discovers_authenticated_profiles_and_picks_lowest_active_window() {
    let dir = temp_dir();
    let root = dir.path();
    let primary = root.join(".claude");
    let secondary = root.join(".claude-secondary");
    let unauthed = root.join(".claude-router-cache");
    for d in [&primary, &secondary, &unauthed] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(primary.join(".credentials.json"), "{}").unwrap();
    std::fs::write(secondary.join("credentials.json"), "{}").unwrap();

    // Primary has an active 96.5% 7-day window (tested with compact +0800 offset);
    // Secondary has an expired 99% 5-hour window and an active 31% 7-day window (+00:00 offset).
    std::fs::write(
        primary.join(".claude.json"),
        r#"{"cachedUsageUtilization":{"utilization":{"seven_day":{"utilization_precise":96.5,"resets_at":"2099-01-01T08:00:00+0800"}}}}"#,
    )
    .unwrap();
    std::fs::write(
        secondary.join(".claude.json"),
        r#"{"cachedUsageUtilization":{"utilization":{"five_hour":{"utilization_precise":99.0,"resets_at":"2020-01-01T00:00:00Z"},"seven_day":{"utilization_precise":31.0,"resets_at":"2099-01-01T00:00:00+00:00"}}}}"#,
    )
    .unwrap();

    let env = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(
        env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(secondary.to_str().unwrap()),
        "secondary account wins while primary 7d window is at 96.5%"
    );

    // Removing secondary's auth credentials prevents wildcard discovery from selecting it
    std::fs::remove_file(secondary.join("credentials.json")).unwrap();
    let env_after = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(
        env_after.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        None,
        "when only 1 authenticated account remains, no override env var is needed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_quota_pool_ignores_null_premium_frames_and_picks_lower_active_window() {
    let dir = temp_dir();
    let root = dir.path();
    let a = root.join(".codex");
    let b = root.join(".codex-secondary");
    std::fs::create_dir_all(a.join("sessions/2026/12/08")).unwrap();
    std::fs::create_dir_all(b.join("sessions/2026/12/08")).unwrap();
    std::fs::write(a.join("auth.json"), "{}").unwrap();
    std::fs::write(b.join("auth.json"), "{}").unwrap();
    std::fs::write(
        a.join("sessions/2026/12/08/rollout-1.jsonl"),
        concat!(
            r#"{"payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":100.0,"resets_at":4102444800},"secondary":null}}}"#,
            "\n",
            r#"{"payload":{"rate_limits":{"limit_id":"premium","primary":null,"secondary":null}}}"#,
            "\n"
        ),
    )
    .unwrap();
    std::fs::write(
        b.join("sessions/2026/12/08/rollout-1.jsonl"),
        r#"{"payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":24.5,"resets_at":4102444800},"secondary":null}}}"#,
    )
    .unwrap();

    let env = open_and_capture_env(
        root,
        "codex",
        "CODEX_HOME",
        vec!["~/.codex", "~/.codex-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(
        env.get("CODEX_HOME").map(String::as_str),
        Some(b.to_str().unwrap())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_pool_tie_breaker_rotates_in_memory_without_writing_files_to_user_dirs() {
    let dir = temp_dir();
    let root = dir.path();
    let a = root.join(".claude");
    let b = root.join(".claude-secondary");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join(".credentials.json"), "{}").unwrap();
    std::fs::write(b.join(".credentials.json"), "{}").unwrap();

    let first = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(first.get("CLAUDE_CONFIG_DIR").map(String::as_str), Some(a.to_str().unwrap()));

    let second = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(
        second.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(b.to_str().unwrap()),
        "tie-breaker rotates away from most recently selected account"
    );
    assert_eq!(
        std::fs::read_dir(&a).unwrap().count(),
        1,
        "strictly read-only: zero marker files written into ~/.claude"
    );
    assert_eq!(
        std::fs::read_dir(&b).unwrap().count(),
        1,
        "strictly read-only: zero marker files written into ~/.claude-secondary"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_quota_pool_ignores_stale_non_exhausted_tui_cache_so_accounts_balance() {
    let dir = temp_dir();
    let root = dir.path();
    let a = root.join(".claude");
    let b = root.join(".claude-account-b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join(".credentials.json"), "{}").unwrap();
    std::fs::write(b.join(".credentials.json"), "{}").unwrap();

    // Account A has an expired ancient cache (0%); Account B has a 2-day-old stale TUI cache
    // (`fetchedAtMs: 1_700_000_000_000`) with a non-exhausted 52.4% 7-day window.
    // Because headless ACP never refreshes `.claude.json`, stale (<99%) TUI percentages must not
    // permanently starve Account B; tie-breaker rotation must alternate A -> B.
    std::fs::write(
        a.join(".claude.json"),
        r#"{"cachedUsageUtilization":{"fetchedAtMs":1600000000000,"utilization":{"five_hour":{"utilization":0,"resets_at":"2020-01-01T00:00:00Z"}}}}"#,
    )
    .unwrap();
    std::fs::write(
        b.join(".claude.json"),
        r#"{"cachedUsageUtilization":{"fetchedAtMs":1700000000000,"utilization":{"seven_day":{"utilization_precise":52.4,"resets_at":"2099-01-01T00:00:00Z"}}}}"#,
    )
    .unwrap();

    let first = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    let second = open_and_capture_env(
        root,
        "claude",
        "CLAUDE_CONFIG_DIR",
        vec!["~/.claude", "~/.claude-*"],
        BTreeMap::new(),
    )
    .await;
    assert_eq!(first.get("CLAUDE_CONFIG_DIR").map(String::as_str), Some(a.to_str().unwrap()));
    assert_eq!(
        second.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(b.to_str().unwrap()),
        "stale non-exhausted TUI cache on Account B must not starve 1:1 round-robin balancing"
    );
}
