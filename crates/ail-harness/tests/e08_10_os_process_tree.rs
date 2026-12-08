#[cfg(windows)]
mod std_lock;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ail_harness::{OsProcessTree, ProcessTree, TreeCommand, TreeProcess};
use ail_testkit::{process_alive, script_fixture, temp_dir};

fn program(dir: &Path, name: &str, marker: &str) -> PathBuf {
    fs::create_dir_all(dir).expect("create the program directory");
    #[cfg(windows)]
    let (path, text) = (
        dir.join(format!("{name}.cmd")),
        format!("@echo {marker}\r\n"),
    );
    #[cfg(not(windows))]
    let (path, text) = (dir.join(name), format!("#!/bin/sh\necho {marker}\n"));
    fs::write(&path, text).expect("write the program");
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    }
    path
}

fn search(dirs: &[&Path]) -> BTreeMap<String, String> {
    let path = std::env::join_paths(dirs)
        .expect("join PATH")
        .into_string()
        .expect("PATH is UTF-8");
    BTreeMap::from([("PATH".to_string(), path)])
}

fn command(program: &str, cwd: &Path, env: &BTreeMap<String, String>) -> TreeCommand {
    TreeCommand {
        program: PathBuf::from(program),
        args: Vec::new(),
        cwd: cwd.to_path_buf(),
        env: env.clone(),
        env_remove: Vec::new(),
    }
}

async fn output(command: &TreeCommand) -> String {
    let TreeProcess {
        tree: _tree,
        child,
        stdin,
        mut stdout,
        mut stderr,
    } = OsProcessTree::new()
        .spawn(command)
        .unwrap_or_else(|e| panic!("spawn {command:?}: {e}"));
    drop(stdin);
    let text = tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text)?;
        stderr.read_to_string(&mut text)?;
        io::Result::Ok(text)
    })
    .await
    .expect("the reader does not panic")
    .expect("read the output");
    let status = child.wait().await.expect("wait for the program");
    assert!(status.success(), "{command:?}: {status}: {text}");
    text.trim().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_10_os_process_tree_finds_programs_by_session_path() {
    let scratch = temp_dir();
    let absolute = scratch.path().join("absolute");
    let cwd = scratch.path().join("cwd");
    program(&absolute, "tool", "absolute");
    program(&cwd.join("rel"), "tool", "nested");
    program(&cwd.join("bin"), "only", "relative path entry");
    let env = search(&[Path::new("bin"), &absolute]);

    let relative = Path::new("rel").join("tool");
    assert_eq!(
        output(&command(relative.to_str().unwrap(), &cwd, &env)).await,
        "nested"
    );
    assert_eq!(output(&command("only", &cwd, &env)).await, "relative path entry");
    assert_eq!(output(&command("tool", &cwd, &env)).await, "absolute");
    let named = absolute.join("tool");
    assert_eq!(
        output(&command(named.to_str().unwrap(), &cwd, &env)).await,
        "absolute"
    );
    let error = OsProcessTree::new()
        .spawn(&command("absent", &cwd, &env))
        .err()
        .expect("an absent program does not start");
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    assert!(error.to_string().contains("absent not found"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_10_os_process_tree_does_not_pass_removed_names() {
    const NAME: &str = "CARGO_PKG_NAME";
    let inherited = std::env::var(NAME).expect("cargo test sets CARGO_PKG_NAME");
    let scratch = temp_dir();
    let marker = if cfg!(windows) {
        format!("[%{NAME}%]")
    } else {
        format!("[${NAME}]")
    };
    let echo = program(scratch.path(), "echo-name", &marker);
    let mut run = command(echo.to_str().unwrap(), scratch.path(), &BTreeMap::new());
    assert_eq!(output(&run).await, format!("[{inherited}]"));
    run.env_remove = vec![NAME.to_string()];
    assert_eq!(output(&run).await, "[]");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn e08_10_os_process_tree_path_search_skips_files_this_user_cannot_execute() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = temp_dir();
    let blocked = program(&scratch.path().join("blocked"), "shadow", "blocked");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o611)).expect("chmod 611");
    program(&scratch.path().join("runnable"), "shadow", "runnable");
    let env = search(&[
        &scratch.path().join("blocked"),
        &scratch.path().join("runnable"),
    ]);
    assert_eq!(
        output(&command("shadow", scratch.path(), &env)).await,
        "runnable"
    );
    let only = search(&[&scratch.path().join("blocked")]);
    let error = OsProcessTree::new()
        .spawn(&command("shadow", scratch.path(), &only))
        .err()
        .expect("a program this user cannot execute does not start");
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
}

#[cfg(windows)]
#[test]
fn e08_10_os_process_tree_starts_while_a_std_start_is_held() {
    let scratch = temp_dir();
    let held = std_lock::HeldStdStart::hold(scratch.path());
    let fixture = script_fixture();
    let cwd = scratch.path().to_path_buf();
    let (done, finished) = std::sync::mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build a runtime");
        let mut run = command(fixture.to_str().unwrap(), &cwd, &BTreeMap::new());
        run.args = vec!["--stdout".to_string(), "started".to_string()];
        let text = runtime.block_on(output(&run));
        done.send(text).expect("the test waits for the answer");
    });
    let text = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the fixture did not end within 10s while a std start was held");
    let waited = started.elapsed();
    assert_eq!(text, "started");
    assert!(
        waited < Duration::from_secs(5),
        "the fixture took {waited:?} while a std start was held"
    );
    held.release();
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_10_os_process_tree_terminate_empties_the_tree() {
    let scratch = temp_dir();
    let mut run = command(
        script_fixture().to_str().unwrap(),
        scratch.path(),
        &BTreeMap::new(),
    );
    run.args = ["--spawn-grandchild", "--sleep-ms", "60000"]
        .map(String::from)
        .to_vec();
    let TreeProcess {
        tree,
        child,
        stdin,
        stdout,
        stderr: _stderr,
    } = OsProcessTree::new().spawn(&run).expect("spawn the fixture");
    drop(stdin);
    let line = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).map(|_| line)
    })
    .await
    .expect("the reader does not panic")
    .expect("read the grandchild line");
    let grandchild: u32 = line
        .trim()
        .strip_prefix("grandchild ")
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("the fixture printed {line:?}"));
    let pids = tree.pids().expect("list the tree");
    assert!(pids.contains(&child.pid()), "{pids:?}");
    assert!(pids.contains(&grandchild), "{pids:?}");
    tree.terminate().expect("terminate the tree");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !tree.pids().expect("list the tree").is_empty() {
        assert!(Instant::now() < deadline, "the tree is not empty after 5s");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    child.wait().await.expect("reap the child");
    assert!(!process_alive(grandchild), "grandchild {grandchild} survived");
}
