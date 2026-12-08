use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ail_cli::logging::LogSink;
use ail_daemon::{Resident, write_launcher};
use ail_desk::DeskHandle;
use ail_proto::post_json;
use ail_testkit::{FakeAil, Scratch, assert_event_contract, http_get, http_send, run_with_timeout, temp_dir};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;

use super::launcher::{Launcher, installed_binary, prepare};
use super::{WAIT, clients, control, issue_code, join, start_desk};

pub const CLIENT: &str = "c1";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SWITCH_WAIT: Duration = Duration::from_secs(180);
const TERMINAL: [&str; 3] = ["done", "failed", "rolled_back"];

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn file_sha256(path: &Path) -> String {
    sha256(&fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
}

pub fn bin_name(suffix: &str) -> String {
    format!("ail{}{suffix}", env::consts::EXE_SUFFIX)
}

pub fn bin_file(state_dir: &Path, suffix: &str) -> PathBuf {
    state_dir.join("bin").join(bin_name(suffix))
}

pub fn bin_listing(state_dir: &Path) -> Vec<(String, String)> {
    let dir = state_dir.join("bin");
    let mut listing: Vec<(String, String)> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("list {}: {e}", dir.display()))
        .map(|entry| {
            let entry = entry.unwrap_or_else(|e| panic!("read an entry of {}: {e}", dir.display()));
            (entry.file_name().to_string_lossy().into_owned(), file_sha256(&entry.path()))
        })
        .collect();
    listing.sort();
    listing
}

pub fn switch_records(state_dir: &Path) -> Vec<String> {
    let dir = state_dir.join("switch");
    match fs::read_dir(&dir) {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .map(|entry| {
                    let entry = entry.unwrap_or_else(|e| panic!("read an entry of {}: {e}", dir.display()));
                    entry.file_name().to_string_lossy().into_owned()
                })
                .collect();
            names.sort();
            names
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("list {}: {e}", dir.display()),
    }
}

pub fn fake_program(mode: FakeAil) -> PathBuf {
    let ail = PathBuf::from(env!("CARGO_BIN_EXE_ail"));
    let fake = ail.with_file_name(mode.program());
    assert!(
        fake.is_file(),
        "{} is not built: cargo test --workspace (or -p ail-testkit) builds ail-testkit's fake ail builds next to {}",
        fake.display(),
        ail.display()
    );
    fake
}

pub fn distinct_version() -> String {
    let last = if VERSION.ends_with('x') { 'y' } else { 'x' };
    format!("{}{last}", &VERSION[..VERSION.len() - 1])
}

#[cfg(unix)]
pub fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|e| panic!("make {} executable: {e}", path.display()));
}

#[cfg(not(unix))]
pub fn make_executable(_path: &Path) {}

pub fn patched_build(dir: &Path) -> (PathBuf, String) {
    let version = distinct_version();
    let (from, to) = (VERSION.as_bytes(), version.as_bytes());
    let mut bytes = fs::read(env!("CARGO_BIN_EXE_ail")).expect("read the ail build");
    let mut replaced = 0;
    let mut at = 0;
    while at + from.len() <= bytes.len() {
        if bytes[at] == from[0] && bytes[at..at + from.len()] == *from {
            bytes[at..at + from.len()].copy_from_slice(to);
            replaced += 1;
            at += from.len();
        } else {
            at += 1;
        }
    }
    assert!(replaced > 0, "the ail build does not carry its version {VERSION}");
    let path = dir.join(format!("ail-{version}{}", env::consts::EXE_SUFFIX));
    fs::write(&path, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    make_executable(&path);
    let probed = run_with_timeout(Command::new(&path).arg("version"), WAIT);
    assert!(
        probed.status.success() && probed.stdout.starts_with(&format!("ail {version} ")),
        "the patched build does not report {version}: {probed:?}"
    );
    (path, version)
}

pub fn daemon_events(state_dir: &Path, event: &str) -> Vec<Map<String, Value>> {
    let log = state_dir.join("logs").join(LogSink::file_name(0));
    let text = fs::read_to_string(&log).unwrap_or_else(|e| panic!("read {}: {e}", log.display()));
    let complete = match text.rfind('\n') {
        Some(end) => &text[..end],
        None => "",
    };
    complete
        .lines()
        .map(|line| match serde_json::from_str(line) {
            Ok(Value::Object(record)) => record,
            other => panic!("{} has a line that is not a JSON object ({other:?}): {line}", log.display()),
        })
        .filter(|record| record.get("event") == Some(&json!(event)))
        .map(|mut record| {
            let level = record["level"].as_str().expect("a level").to_ascii_lowercase();
            record.insert("level".to_string(), json!(level));
            assert_event_contract(&record, event);
            record
        })
        .collect()
}

pub async fn upload(control: SocketAddr, program: &Path, version: &str) -> String {
    let bytes = fs::read(program).unwrap_or_else(|e| panic!("read {}: {e}", program.display()));
    let sha = sha256(&bytes);
    let tcp = TcpStream::connect(control)
        .await
        .unwrap_or_else(|e| panic!("connect control {control}: {e}"));
    let path = format!(
        "/api/artifacts?version={version}&os={}&arch={}",
        env::consts::OS,
        env::consts::ARCH
    );
    let headers = [("Content-Type", "application/octet-stream")];
    let response = http_send(tcp, &control.to_string(), "POST", &path, &headers, &bytes).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["sha256"], json!(sha), "{}", response.body);
    sha
}

pub async fn post_switch(control: SocketAddr, sha: &str) -> (u16, Value) {
    let tcp = TcpStream::connect(control)
        .await
        .unwrap_or_else(|e| panic!("connect control {control}: {e}"));
    let path = format!("/api/clients/{CLIENT}/switch-version");
    let response = post_json(tcp, &control.to_string(), &path, &json!({ "sha256": sha }))
        .await
        .unwrap_or_else(|e| panic!("POST {path}: {e}"));
    (response.status, response.body)
}

pub async fn rows(control: SocketAddr) -> Vec<Value> {
    let path = format!("/api/clients/{CLIENT}/switches");
    let response = http_get(control, &path).await;
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["items"].as_array().expect("items list").clone()
}

pub async fn wait_row(control: SocketAddr, id: i64, phase: &str, context: impl Fn() -> String) -> Value {
    let deadline = Instant::now() + SWITCH_WAIT;
    loop {
        let rows = rows(control).await;
        let row = rows
            .iter()
            .find(|row| row["id"] == json!(id))
            .unwrap_or_else(|| panic!("switch {id} is not listed: {rows:?}"))
            .clone();
        if row["phase"] == json!(phase) {
            return row;
        }
        let ended = TERMINAL.iter().any(|terminal| row["phase"] == json!(terminal));
        assert!(
            !ended && Instant::now() < deadline,
            "switch {id} did not reach {phase} within {SWITCH_WAIT:?}: {row}\n{}",
            context()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn wait_gone(path: &Path) {
    let deadline = Instant::now() + WAIT;
    while path.exists() {
        assert!(Instant::now() < deadline, "{} still exists after {WAIT:?}", path.display());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub struct Stage {
    _scratch: Scratch,
    pub root: PathBuf,
    pub instance: &'static str,
    pub desk: DeskHandle,
    pub state_dir: PathBuf,
}

impl Stage {
    pub async fn open(instance: &'static str) -> Stage {
        let scratch = temp_dir();
        let root = scratch.path().to_path_buf();
        let desk = start_desk(&root.join("desk"), instance).await;
        let code = issue_code(&desk).await;
        let state_dir = join(&desk, &code, CLIENT, &root, instance)
            .await
            .expect("join the desk");
        Stage {
            _scratch: scratch,
            root,
            instance,
            desk,
            state_dir,
        }
    }

    pub fn desk_dir(&self) -> PathBuf {
        self.root.join("desk")
    }

    pub fn installed(&self) -> PathBuf {
        installed_binary(&self.state_dir)
    }

    pub fn launch(&self) -> Launcher {
        self.launch_with(&[])
    }

    pub fn launch_with(&self, env: &[(&str, OsString)]) -> Launcher {
        let script = prepare(&self.state_dir);
        Launcher::start_with(&script, &self.state_dir, self.instance, &self.root.join("launcher.out"), env)
    }

    pub fn relaunch(&self) -> Launcher {
        let script = write_launcher(Resident::Daemon, &self.state_dir).expect("write the launcher");
        Launcher::start(&script, &self.state_dir, self.instance, &self.root.join("relaunched.out"))
    }

    pub async fn upload(&self, program: &Path, version: &str) -> String {
        upload(control(&self.desk), program, version).await
    }

    pub async fn post_switch(&self, sha: &str) -> (u16, Value) {
        post_switch(control(&self.desk), sha).await
    }

    pub async fn switch(&self, sha: &str) -> i64 {
        let (status, body) = self.post_switch(sha).await;
        assert_eq!(status, 200, "{body}");
        body["id"].as_i64().unwrap_or_else(|| panic!("no id in {body}"))
    }

    pub async fn rows(&self) -> Vec<Value> {
        rows(control(&self.desk)).await
    }

    pub async fn wait_row(&self, id: i64, phase: &str, launcher: &Launcher) -> Value {
        wait_row(control(&self.desk), id, phase, || format!("launcher.log: {:#?}", launcher.lines())).await
    }

    pub async fn client(&self) -> Value {
        clients(&self.desk)
            .await
            .into_iter()
            .find(|item| item["name"] == json!(CLIENT))
            .expect("the client is listed")
    }

    pub async fn wait_online(&self, version: &str) -> Value {
        let deadline = Instant::now() + SWITCH_WAIT;
        loop {
            let client = self.client().await;
            if client["online"] == json!(true) && client["version"] == json!(version) {
                return client;
            }
            assert!(
                Instant::now() < deadline,
                "{CLIENT} not online with {version} within {SWITCH_WAIT:?}: {client}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}
