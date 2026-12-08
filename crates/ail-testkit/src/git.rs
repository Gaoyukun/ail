use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ail_git::{
    CliGit, Committed, GIT_FAILED, GitCall, GitError, GitOps, GitOutput, GitRunner, Inspection, Landing, SystemGit,
    Worktree,
};

const IDENTITY: [&str; 8] = [
    "-c",
    "user.name=ail-test",
    "-c",
    "user.email=ail-test@example.invalid",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.autocrlf=false",
];

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(IDENTITY)
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap_or_else(|e| panic!("run git {args:?} in {}: {e}", dir.display()));
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git prints UTF-8").trim().to_string()
}

pub fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
    git(dir, &["init", "--quiet", "--initial-branch=main"]);
}

pub fn write_files(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| panic!("create {}: {e}", parent.display()));
        }
        fs::write(&path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }
}

pub fn commit_files(dir: &Path, files: &[(&str, &str)], message: &str) -> String {
    write_files(dir, files);
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "--quiet", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

pub fn commit_count(dir: &Path) -> u64 {
    git(dir, &["rev-list", "--count", "HEAD"])
        .parse()
        .expect("rev-list --count prints a number")
}

pub fn set_identity(dir: &Path) {
    git(dir, &["config", "user.name", "ail-test"]);
    git(dir, &["config", "user.email", "ail-test@example.invalid"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
}

enum Fault {
    Fail { command: Vec<String>, stderr: String },
    After { step: String, matches: fn(&[String]) -> bool },
}

struct FaultRunner {
    fault: Option<Fault>,
    armed: AtomicBool,
}

impl FaultRunner {
    fn fire(&self) -> bool {
        self.armed.swap(false, Ordering::SeqCst)
    }
}

impl GitRunner for FaultRunner {
    fn run(&self, call: &GitCall) -> Result<GitOutput, GitError> {
        match &self.fault {
            Some(Fault::Fail { command, stderr }) if call.args.starts_with(command) && self.fire() => Ok(GitOutput {
                code: Some(128),
                stdout: Vec::new(),
                stderr: stderr.as_bytes().to_vec(),
            }),
            Some(Fault::After { step, matches }) if matches(&call.args) => {
                let output = SystemGit.run(call)?;
                if output.code == Some(0) && self.fire() {
                    return Err(GitError::new(
                        GIT_FAILED,
                        format!("interrupted after {step}: {} finished", call.describe()),
                    ));
                }
                Ok(output)
            }
            _ => SystemGit.run(call),
        }
    }
}

fn squash_commit_written(args: &[String]) -> bool {
    args.first().map(String::as_str) == Some("commit-tree")
}

fn worktree_dir_removed(args: &[String]) -> bool {
    args.len() > 1 && args[0] == "worktree" && args[1] == "remove"
}

const HOLD_LIMIT: Duration = Duration::from_secs(60);

#[derive(PartialEq, Eq)]
enum HoldState {
    Armed,
    Holding,
    Released,
}

struct Hold {
    op: &'static str,
    dir: Option<String>,
    state: Mutex<HoldState>,
    changed: Condvar,
}

impl Hold {
    fn wait(&self) {
        let mut state = self.state.lock().expect("FaultGit hold mutex poisoned");
        if *state != HoldState::Armed {
            return;
        }
        *state = HoldState::Holding;
        let (_state, waited) = self
            .changed
            .wait_timeout_while(state, HOLD_LIMIT, |state| *state == HoldState::Holding)
            .expect("FaultGit hold mutex poisoned");
        assert!(!waited.timed_out(), "FaultGit held {} for {HOLD_LIMIT:?} without a release", self.op);
    }
}

pub struct FaultGit {
    runner: Arc<FaultRunner>,
    inner: CliGit,
    hold: Option<Hold>,
    steps: Mutex<Vec<String>>,
}

impl FaultGit {
    fn over(fault: Option<Fault>, hold: Option<Hold>) -> FaultGit {
        let runner = Arc::new(FaultRunner {
            fault,
            armed: AtomicBool::new(true),
        });
        FaultGit {
            inner: CliGit::with_runner(runner.clone()),
            runner,
            hold,
            steps: Mutex::new(Vec::new()),
        }
    }

    pub fn fail_command(command: &str, stderr: &str) -> FaultGit {
        let command: Vec<String> = command.split_whitespace().map(str::to_string).collect();
        assert!(!command.is_empty(), "FaultGit::fail_command needs at least one git word");
        FaultGit::over(
            Some(Fault::Fail {
                command,
                stderr: stderr.to_string(),
            }),
            None,
        )
    }

    pub fn hold(op: &str) -> FaultGit {
        FaultGit::held(op, None)
    }

    pub fn hold_in(op: &str, dir: &str) -> FaultGit {
        FaultGit::held(op, Some(dir.to_string()))
    }

    fn held(op: &str, dir: Option<String>) -> FaultGit {
        let op = match op {
            "land" => "land",
            "ensure_clone" => "ensure_clone",
            other => panic!("FaultGit can hold no operation {other:?}; known: land, ensure_clone"),
        };
        FaultGit::over(
            None,
            Some(Hold {
                op,
                dir,
                state: Mutex::new(HoldState::Armed),
                changed: Condvar::new(),
            }),
        )
    }

    pub fn release(&self) {
        let hold = self.hold.as_ref().expect("release needs a FaultGit::hold");
        *hold.state.lock().expect("FaultGit hold mutex poisoned") = HoldState::Released;
        hold.changed.notify_all();
    }

    pub fn steps(&self) -> Vec<String> {
        self.steps.lock().expect("FaultGit steps mutex poisoned").clone()
    }

    fn note(&self, step: String) {
        self.steps.lock().expect("FaultGit steps mutex poisoned").push(step);
    }

    fn step<T>(&self, op: &'static str, repo: &Path, name: &str, run: impl FnOnce(&CliGit) -> T) -> T {
        let dir = repo.file_name().unwrap_or(repo.as_os_str()).to_string_lossy();
        let held = self
            .hold
            .as_ref()
            .filter(|hold| hold.op == op && hold.dir.as_deref().is_none_or(|want| want == dir));
        let label = if name.is_empty() { dir.into_owned() } else { format!("{dir}/{name}") };
        self.note(format!("begin {op} {label}"));
        if let Some(hold) = held {
            hold.wait();
        }
        let out = run(&self.inner);
        self.note(format!("end {op} {label}"));
        out
    }

    pub fn fail_after(step: &str) -> FaultGit {
        let matches: fn(&[String]) -> bool = match step {
            "squash_commit_written" => squash_commit_written,
            "worktree_dir_removed" => worktree_dir_removed,
            other => panic!("FaultGit knows no step {other:?}; known: squash_commit_written, worktree_dir_removed"),
        };
        FaultGit::over(
            Some(Fault::After {
                step: step.to_string(),
                matches,
            }),
            None,
        )
    }

    pub fn fired(&self) -> bool {
        !self.runner.armed.load(Ordering::SeqCst)
    }
}

impl GitOps for FaultGit {
    fn ensure_clone(&self, dir: &Path, remote: Option<&str>, branch: Option<&str>) -> Result<String, GitError> {
        self.step("ensure_clone", dir, "", |git| git.ensure_clone(dir, remote, branch))
    }

    fn head(&self, dir: &Path) -> Result<String, GitError> {
        self.step("head", dir, "", |git| git.head(dir))
    }

    fn read_committed(&self, dir: &Path, pathspecs: &[&str]) -> Result<Committed, GitError> {
        self.step("read_committed", dir, "", |git| git.read_committed(dir, pathspecs))
    }

    fn worktree_add(&self, repo: &Path, name: &str, base: &str) -> Result<Worktree, GitError> {
        self.step("worktree_add", repo, name, |git| git.worktree_add(repo, name, base))
    }

    fn inspect(&self, repo: &Path, name: &str, base: &str) -> Result<Inspection, GitError> {
        self.step("inspect", repo, name, |git| git.inspect(repo, name, base))
    }

    fn land(&self, repo: &Path, name: &str, landing: &Landing) -> Result<String, GitError> {
        self.step("land", repo, name, |git| git.land(repo, name, landing))
    }

    fn discard(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        self.step("discard", repo, name, |git| git.discard(repo, name))
    }
}
