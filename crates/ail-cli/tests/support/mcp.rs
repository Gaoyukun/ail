use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use ail_desk::DeskHandle;
use ail_harness::OsProcessTree;
use ail_proto::{DialTarget, Dialer, Hello, Identity, Link, LinkConfig, cert_from_pem, connect, key_from_pem, offered_range};
use ail_tools::{JobHost, JobHostConfig, MachineDir, MachineSet, ToolCtx, ToolHost};
use serde_json::{Value, json};

use super::join_addr;

pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

pub struct Shim {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

impl Shim {
    pub fn start(endpoint: SocketAddr, token: &str) -> Shim {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ail"))
            .env("AIL_MCP_ENDPOINT", endpoint.to_string())
            .env("AIL_SESSION_AUTH", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn the ail MCP shim");
        let stdout = child.stdout.take().expect("piped stdout");
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        let stdin = child.stdin.take();
        let mut shim = Shim {
            child,
            stdin,
            lines,
            next_id: 0,
        };
        let init = shim.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
        assert_eq!(init["result"]["serverInfo"]["name"], "ail", "{init}");
        shim
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut line = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .expect("request JSON");
        line.push(b'\n');
        let stdin = self.stdin.as_mut().expect("the shim's stdin is open");
        stdin.write_all(&line).expect("write the shim's stdin");
        stdin.flush().expect("flush the shim's stdin");
        loop {
            let line = self
                .lines
                .recv_timeout(ANSWER_WAIT)
                .unwrap_or_else(|e| panic!("no answer to {method} #{id} within {ANSWER_WAIT:?}: {e}"));
            let answer: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
            if answer["id"] == json!(id) {
                return answer;
            }
        }
    }

    pub fn tools(&mut self) -> Vec<Value> {
        let answer = self.request("tools/list", json!({}));
        answer["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list answered {answer}"))
            .clone()
    }

    pub fn call(&mut self, tool: &str, args: Value) -> Value {
        let answer = self.request("tools/call", json!({"name": tool, "arguments": args}));
        answer
            .get("result")
            .unwrap_or_else(|| panic!("tools/call {tool} answered {answer}"))
            .clone()
    }

    pub fn alive(&mut self) -> bool {
        self.child.try_wait().expect("poll the shim").is_none()
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if self.child.try_wait().ok().flatten().is_none() {
            self.child.kill().ok();
        }
        self.child.wait().ok();
    }
}

pub fn text(result: &Value) -> &str {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text block in {result}"))
}

pub async fn link_as(desk: &DeskHandle, state_dir: &Path, client: &str, instance: &str) -> Link {
    link_with(desk, state_dir, client, instance, Vec::new()).await
}

pub async fn link_with(
    desk: &DeskHandle,
    state_dir: &Path,
    client: &str,
    instance: &str,
    capabilities: Vec<String>,
) -> Link {
    let hello = Hello {
        capabilities,
        ..hello(client)
    };
    link_hello(desk, state_dir, hello, instance).await
}

pub fn hello(client: &str) -> Hello {
    Hello {
        proto: offered_range(),
        binary: env!("CARGO_PKG_VERSION").to_string(),
        client_name: client.to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        capabilities: Vec::new(),
        harnesses: Vec::new(),
        switch_id: None,
        home: std::env::temp_dir().to_str().expect("a UTF-8 temp directory").to_string(),
    }
}

pub async fn link_hello(desk: &DeskHandle, state_dir: &Path, hello: Hello, instance: &str) -> Link {
    let identity_dir = state_dir.join("identity");
    let read = |name: &str| {
        fs::read_to_string(identity_dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
    };
    let identity = Identity {
        cert: cert_from_pem(&read("client.pem")).expect("client cert"),
        key: key_from_pem(&read("client.key")).expect("client key"),
        ca: cert_from_pem(&read("ca.pem")).expect("desk CA"),
    };
    let target = DialTarget {
        desk: join_addr(desk).to_string(),
        identity,
    };
    let transport = desk.mem_dialer().dial(&target).await.expect("dial the desk");
    let client = hello.client_name.clone();
    let (link, _welcome) = connect(transport, hello, LinkConfig::new(instance, client))
        .await
        .expect("link to the desk");
    link
}

pub fn tool_host(dir: &Path, instance: &str) -> Arc<ToolHost> {
    let jobs = JobHost::open(JobHostConfig::new(dir.join("jobs"), Arc::new(OsProcessTree::new()), instance))
        .unwrap_or_else(|e| panic!("open the job host in {}: {e}", dir.display()));
    Arc::new(ToolHost::new(jobs))
}

pub fn machine(name: &str, cwd: &Path) -> MachineDir {
    MachineDir {
        name: name.to_string(),
        cwd: cwd.to_str().expect("a UTF-8 directory").to_string(),
    }
}

pub fn tool_ctx(session_id: &str, home: MachineDir, others: Vec<MachineDir>, permissions: &[String]) -> ToolCtx {
    ToolCtx {
        session_id: session_id.to_string(),
        machine_set: MachineSet::new(home, others).expect("a machine set without repeated names"),
        permissions: permissions.iter().cloned().collect(),
    }
}

pub fn seed_session(desk_dir: &Path, id: &str, permissions: &[String], home: &MachineDir, others: &[MachineDir]) {
    let db = rusqlite::Connection::open(desk_dir.join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(10)).expect("busy_timeout");
    db.execute(
        "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, \
         status, schedulable, process_alive, created_at) \
         VALUES (?1, 'user', 'assistant', ?2, 'claude', ?3, ?4, 1, ?5, 'ready', 0, 1, 0)",
        rusqlite::params![
            id,
            json!(permissions).to_string(),
            home.name,
            json!(others).to_string(),
            home.cwd,
        ],
    )
    .expect("seed the session row");
}
