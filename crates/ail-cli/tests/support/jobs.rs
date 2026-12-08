
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::WAIT;
use super::world::{World, result_text, script_plugin};

pub const RUST_TEST: &str = "plugin:tools:rust-test";
pub const GPU: &str = "plugin:tools:gpu";
pub const PERMISSIONS: &[&str] = &["workspace_read", "workspace_write"];

pub fn resource_plugin() -> String {
    format!(
        "{}resources:\n  - {{name: rust-test, match: ['cargo\\s+test'], capacity: 1}}\n  - {{name: gpu, match: ['\\bnvidia-smi\\b'], capacity: 1}}\n",
        script_plugin("resources", 0)
    )
}

pub fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_else(|| panic!("missing {key:?} in {text}"))
}

pub fn has_field(text: &str, key: &str) -> bool {
    text.lines().any(|line| line.starts_with(key))
}

pub fn script<'a>(bash: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

pub fn gated(uses: &str, name: &str, code: i32) -> String {
    if cfg!(windows) {
        format!(
            "$null = '{uses}'; [IO.File]::WriteAllText((Join-Path $PWD 'started-{name}'), ''); \
             while (!(Test-Path go-{name})) {{ Start-Sleep -Milliseconds 10 }}; [Console]::Write('done {name}'); exit {code}"
        )
    } else {
        format!("true {uses}; touch started-{name}; while [ ! -f go-{name} ]; do sleep .01; done; printf 'done {name}'; exit {code}")
    }
}

pub fn go(cwd: &Path, name: &str) {
    let path = cwd.join(format!("go-{name}"));
    fs::write(&path, "").unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

pub fn started(cwd: &Path, name: &str) -> bool {
    cwd.join(format!("started-{name}")).exists()
}

pub async fn wait_started(cwd: &Path, name: &str) {
    let deadline = Instant::now() + WAIT;
    while !started(cwd, name) {
        assert!(Instant::now() < deadline, "{name} did not start in {}", cwd.display());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub async fn session_cwd(world: &World, session: &str) -> PathBuf {
    let (status, detail) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{detail}");
    PathBuf::from(detail["cwd"].as_str().unwrap_or_else(|| panic!("session {session} has no cwd: {detail}")))
}

pub async fn tool(world: &World, session: &str, name: &str, args: Value) -> String {
    let result = world.call(session, name, args.clone()).await;
    assert_eq!(result["isError"], json!(false), "{name} {args}: {result}");
    result_text(&result).to_string()
}

pub async fn run(world: &World, session: &str, command: &str, wait_s: u64) -> String {
    tool(world, session, "run", json!({ "command": command, "wait_s": wait_s })).await
}

pub async fn running(world: &World, session: &str, command: &str) -> String {
    let started = run(world, session, command, 0).await;
    let id = field(&started, "job_id: ").to_string();
    wait_job(world, &id, "the job holds its slot and runs", |row| row.state == "running").await;
    id
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub session_id: Option<String>,
    pub resource: Option<String>,
    pub state: String,
    pub exit_code: Option<i64>,
    pub log_path: String,
    pub log_bytes: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

pub fn job_row(world: &World, id: &str) -> Option<JobRow> {
    world
        .desk_db()
        .query_row(
            "SELECT session_id, resource, state, exit_code, log_path, log_bytes, created_at, started_at, ended_at \
             FROM background_jobs WHERE id = ?1",
            [id],
            |row| {
                Ok(JobRow {
                    session_id: row.get(0)?,
                    resource: row.get(1)?,
                    state: row.get(2)?,
                    exit_code: row.get(3)?,
                    log_path: row.get(4)?,
                    log_bytes: row.get(5)?,
                    created_at: row.get(6)?,
                    started_at: row.get(7)?,
                    ended_at: row.get(8)?,
                })
            },
        )
        .optional()
        .expect("read background_jobs")
}

pub async fn wait_job(world: &World, id: &str, what: &str, done: impl Fn(&JobRow) -> bool) -> JobRow {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = job_row(world, id);
        if let Some(row) = &found
            && done(row)
        {
            return row.clone();
        }
        assert!(Instant::now() < deadline, "job {id}: {what}: {found:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub async fn wakes(world: &World, session: &str, count: usize) -> Vec<Value> {
    let detail = world
        .wait_get(&format!("/api/sessions/{session}"), &format!("{count} wake turn(s) end"), |status, body| {
            let woken = body["turns"]
                .as_array()
                .map(|turns| turns.iter().filter(|turn| turn["trigger"] == json!("wake")).collect::<Vec<_>>())
                .unwrap_or_default();
            status == 200
                && body["status"] == json!("ready")
                && woken.len() >= count
                && woken.iter().all(|turn| !turn["outcome"].is_null())
        })
        .await;
    detail["turns"]
        .as_array()
        .expect("turns")
        .iter()
        .filter(|turn| turn["trigger"] == json!("wake"))
        .cloned()
        .collect()
}

pub async fn wake_input(world: &World, session: &str, turn: &Value) -> Value {
    let turn = turn["id"].as_str().expect("turn id");
    let blocks = world.turn_blocks(session, turn).await;
    let inputs: Vec<&Value> = blocks
        .iter()
        .filter(|block| block["kind"] == json!("system_info") && block["origin_kind"] == json!("engine"))
        .collect();
    let [input] = inputs.as_slice() else {
        panic!("wake turn {turn} starts from one engine system_info block: {blocks:?}");
    };
    (*input).clone()
}

pub fn inbox(world: &World, session: &str) -> Vec<(String, String)> {
    let db = world.desk_db();
    let mut rows = db
        .prepare("SELECT kind, origin_kind FROM session_inbox WHERE session_id = ?1 ORDER BY id")
        .expect("prepare the inbox read");
    rows.query_map([session], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("read session_inbox")
        .collect::<Result<_, _>>()
        .expect("inbox rows")
}

pub async fn agent_said(world: &World, client: &str, marker: &str) {
    let log = world.root.join(format!("agents-{client}")).join("mock-agent.wire.jsonl");
    let deadline = Instant::now() + WAIT;
    loop {
        let wire = fs::read_to_string(&log).unwrap_or_else(|e| panic!("read {}: {e}", log.display()));
        if wire.lines().any(|line| line.contains("agent_message_chunk") && line.contains(marker)) {
            return;
        }
        assert!(Instant::now() < deadline, "the agent on {client} did not say {marker} within {WAIT:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
