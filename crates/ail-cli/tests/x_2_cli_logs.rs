use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ail_cli::logging::{LOG_FILE_MAX_BYTES, LOG_FILES_KEPT, LogSink};
use ail_testkit::{
    ChildGuard, DEFAULT_DESK_TOML, free_loopback_port, http_get, temp_dir, write_desk_toml,
};
use serde_json::{Map, Value};
use tracing_subscriber::fmt::MakeWriter;

const PIPE_CHUNK: usize = 4096;

fn records(text: &str) -> Vec<Map<String, Value>> {
    text.lines()
        .map(|line| match serde_json::from_str(line) {
            Ok(Value::Object(record)) => record,
            other => panic!("log line is not a JSON object ({other:?}): {line}"),
        })
        .collect()
}

fn desk_run(data: &Path, instance: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ail"));
    command.args([
        "desk",
        "run",
        "--data-dir",
        data.to_str().expect("UTF-8 path"),
        "--instance",
        instance,
    ]);
    command
}

fn wait_for_ready(child: &mut ChildGuard, log: &Path) -> Vec<Map<String, Value>> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait() {
            panic!("ail desk run exited early with {status}");
        }
        if let Ok(text) = fs::read_to_string(log) {
            let lines = records(&text);
            if lines.iter().any(|record| record["event"] == "desk.ready") {
                return lines;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no desk.ready in {}",
            log.display()
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn x_2_desk_run_writes_json_lines_and_serves_health() {
    let root = temp_dir();
    let data = root.path().join("data");
    write_desk_toml(&data, DEFAULT_DESK_TOML);
    let instance = "dev-x2-cli-run";
    let mut child = ChildGuard::spawn(&mut desk_run(&data, instance));
    let lines = wait_for_ready(&mut child, &data.join("logs").join(LogSink::file_name(0)));

    for record in &lines {
        assert_eq!(record["instance"], instance, "{record:?}");
        assert!(
            record.contains_key("event") && record.contains_key("timestamp"),
            "{record:?}"
        );
    }
    let names: Vec<&str> = lines
        .iter()
        .filter_map(|record| record["event"].as_str())
        .collect();
    assert!(
        names.contains(&"store.db_opened"),
        "startup events before the log was attached are kept: {names:?}"
    );
    let ready = lines
        .iter()
        .find(|record| record["event"] == "desk.ready")
        .expect("ready");
    let planes: Value =
        serde_json::from_str(ready["planes"].as_str().expect("planes text")).expect("planes JSON");
    let control: SocketAddr = planes["control"][0]
        .as_str()
        .expect("control address")
        .parse()
        .expect("socket address");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let health = runtime.block_on(http_get(control, "/api/health"));
    assert_eq!(health.status, 200, "{}", health.body);
    assert_eq!(health.json()["instance"], instance);

    let stderr = child.stop();
    assert!(
        stderr.contains("desk.ready"),
        "stderr carries the ready line: {stderr}"
    );
}

#[test]
fn x_2_blocked_stderr_stalls_neither_desk_start_nor_health() {
    let root = temp_dir();
    let data = root.path().join("data");
    let control: SocketAddr = format!("127.0.0.1:{}", free_loopback_port())
        .parse()
        .expect("socket address");
    write_desk_toml(
        &data,
        &format!("[listen]\ncontrol = [\"{control}\"]\njoin = [\"127.0.0.1:0\"]\n"),
    );
    let instance = "dev-x2-cli-blocked-stderr";

    let (mut reader, writer) = io::pipe().expect("create a pipe");
    let stop_filling = Arc::new(AtomicBool::new(false));
    let chunks = Arc::new(AtomicUsize::new(0));
    let filler = {
        let mut writer = writer.try_clone().expect("clone the pipe writer");
        let stop_filling = stop_filling.clone();
        let chunks = chunks.clone();
        thread::spawn(move || {
            while !stop_filling.load(Ordering::SeqCst) {
                writer
                    .write_all(&[b'.'; PIPE_CHUNK])
                    .expect("fill the pipe");
                chunks.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut written = usize::MAX;
    loop {
        thread::sleep(Duration::from_millis(300));
        let now = chunks.load(Ordering::SeqCst);
        if now == written {
            break;
        }
        written = now;
        assert!(Instant::now() < deadline, "the pipe never filled up");
    }
    stop_filling.store(true, Ordering::SeqCst);
    reader
        .read_exact(&mut [0; PIPE_CHUNK])
        .expect("let the blocked filler finish its last chunk");
    filler.join().expect("pipe filler");

    let mut child =
        ChildGuard::spawn_with_stderr(&mut desk_run(&data, instance), Stdio::from(writer));
    let deadline = Instant::now() + Duration::from_secs(60);
    while TcpStream::connect(control).is_err() {
        if let Some(status) = child.try_wait() {
            panic!("ail desk run exited early with {status}");
        }
        assert!(
            Instant::now() < deadline,
            "the control plane did not come up while stderr was blocked"
        );
        thread::sleep(Duration::from_millis(100));
    }
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let health = runtime.block_on(http_get(control, "/api/health"));
    assert_eq!(health.status, 200, "{}", health.body);
    assert_eq!(health.json()["instance"], instance);
    let log = data.join("logs").join(LogSink::file_name(0));
    assert!(
        !fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("desk.ready"),
        "the log thread was still stuck on stderr while health answered"
    );

    let drain = thread::spawn(move || {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).expect("drain the pipe");
        String::from_utf8_lossy(&bytes).into_owned()
    });
    wait_for_ready(&mut child, &log);
    child.stop();
    let stderr = drain.join().expect("pipe drain");
    assert!(
        stderr.contains("desk.ready"),
        "the lines held back by the blocked stderr are written once it drains"
    );
}

#[test]
fn x_2_log_file_rotates_by_size_and_keeps_the_newest_files() {
    assert_eq!(LOG_FILE_MAX_BYTES, 64 * 1024 * 1024);
    assert_eq!(LOG_FILES_KEPT, 8);

    let root = temp_dir();
    let dir = root.path().join("logs");
    let sink = LogSink::start(100, 3).expect("start the log thread");
    let file = sink.file();
    let mut writer = file.make_writer();
    writer
        .write_all(b"{\"n\":00}\n")
        .expect("buffer before attach");
    sink.attach(&dir).expect("attach");
    for n in 1..=40 {
        writer
            .write_all(format!("{{\"n\":{n:02}}}\n").as_bytes())
            .expect("write line");
    }
    sink.flush().expect("every line is written");

    let mut kept = Vec::new();
    for index in (0..3).rev() {
        let path = dir.join(LogSink::file_name(index));
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            text.len() <= 100,
            "{} holds {} bytes",
            path.display(),
            text.len()
        );
        kept.extend(
            records(&text)
                .into_iter()
                .map(|record| record["n"].as_i64().expect("n")),
        );
    }
    assert!(
        !dir.join(LogSink::file_name(3)).exists(),
        "only three files are kept"
    );
    let newest = *kept.last().expect("lines kept");
    assert_eq!(newest, 40);
    let expected: Vec<i64> = (newest + 1 - kept.len() as i64..=newest).collect();
    assert_eq!(kept, expected, "kept lines are the newest ones, in order");
}
