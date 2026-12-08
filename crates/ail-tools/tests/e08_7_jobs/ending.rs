use std::fmt::Write as _;
use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::mpsc as sync_mpsc;
use std::time::Duration;

use ail_testkit::process_alive;
use ail_tools::JOB_LOG_LIMIT;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use tokio::time::{Instant, sleep, sleep_until};

#[cfg(windows)]
use super::start_child;
use super::{Desk, FaultTree, Fixture, Report, field, gone, kill_pid, meta, pid};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    input: Input,
    expect: Expected,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    left: Vec<Left>,
    says: Option<String>,
    exit: i32,
    wait_s: u64,
    kill_at_s: Option<u64>,
    shutdown_at_s: Option<u64>,
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    fail_end: bool,
    #[serde(default)]
    fail_list: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Left {
    holds: Holds,
    lives_s: u64,
    writes: Option<Write>,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Holds {
    Inherited,
    InheritedHandle,
    Outside,
    Redirected,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    at_s: u64,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    background: Option<bool>,
    status: String,
    #[serde(default, deserialize_with = "present")]
    exit_code: Option<Option<i32>>,
    after_s: Option<u64>,
    within_s: Option<u64>,
    cleanup: Option<Vec<CleanupPart>>,
    late_write_fails: Option<bool>,
    alive: Option<Vec<bool>>,
    output: Option<String>,
    reports: Option<usize>,
    meta_cleanup: Option<bool>,
    reader_released: Option<bool>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy, PartialEq, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CleanupPart {
    Ended,
    EndedUnlisted,
    Failed,
    Stopped,
}

#[derive(Default)]
struct Children {
    shell: Option<u32>,
    left: Vec<(usize, u32)>,
}

impl Children {
    fn running(&self, index: usize) -> Result<bool> {
        let (_, pid) = self
            .left
            .iter()
            .find(|entry| entry.0 == index)
            .with_context(|| format!("leftover process {index} was not registered"))?;
        Ok(process_alive(*pid))
    }
}

impl Drop for Children {
    fn drop(&mut self) {
        for pid in self
            .shell
            .iter()
            .chain(self.left.iter().map(|(_, pid)| pid))
        {
            kill_pid(*pid);
        }
    }
}

#[test]
fn e08_7_jobs_ending_contract() -> Result<()> {
    let contract: Contract = serde_yaml::from_str(include_str!("../data/jobs_ending.yaml"))?;
    ensure!(
        !contract.cases.is_empty(),
        "the job ending contract is empty"
    );
    for case in &contract.cases {
        println!("{}", case.name);
        run_case(case).with_context(|| case.name.clone())?;
    }
    Ok(())
}

fn run_case(case: &Case) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let tree = Arc::new(FaultTree::failing(
        u32::from(case.input.fail_list),
        if case.input.fail_end { u32::MAX } else { 0 },
    ));
    #[cfg(windows)]
    let writer = case
        .input
        .left
        .iter()
        .any(|left| left.holds == Holds::Outside)
        .then(|| tree.hand_out_output());
    #[cfg(not(windows))]
    let writer: Option<sync_mpsc::Receiver<io::PipeWriter>> = None;
    let mut f = Fixture::with(tree, JOB_LOG_LIMIT)?;
    let mut children = Children::default();
    let mut outside = None;

    let result = runtime.block_on(check_case(
        case,
        &mut f,
        &mut children,
        &mut outside,
        writer,
    ));
    if result.is_ok() && case.expect.reader_released == Some(true) {
        let (done, finished) = sync_mpsc::channel();
        std::thread::spawn(move || {
            drop(runtime);
            let _ = done.send(());
        });
        finished
            .recv_timeout(Duration::from_secs(5))
            .context("dropping the job runtime with a writer still open")?;
    } else {
        drop(outside.take());
        drop(children);
        drop(runtime);
    }
    result
}

async fn check_case(
    case: &Case,
    f: &mut Fixture,
    children: &mut Children,
    outside: &mut Option<io::PipeWriter>,
    writer: Option<sync_mpsc::Receiver<io::PipeWriter>>,
) -> Result<()> {
    let Case { input, expect, .. } = case;
    let mut desk = Desk::attach(f.jobs()).await?;
    let command = command(input)?;
    let (id, started, returned_at) = {
        let run = f.run(&command, input.wait_s);
        let shell = async {
            if let Some(writer) = writer {
                let until = Instant::now() + Duration::from_secs(5);
                loop {
                    match writer.try_recv() {
                        Ok(handed) => {
                            *outside = Some(handed);
                            break;
                        }
                        Err(sync_mpsc::TryRecvError::Empty) if Instant::now() < until => {
                            sleep(Duration::from_millis(10)).await;
                        }
                        Err(error) => bail!("the outside writer was not handed out: {error}"),
                    }
                }
            }
            children.shell = Some(pid(&f.work(), "shell").await?);
            for (index, left) in input.left.iter().enumerate() {
                if cfg!(windows) && left.holds == Holds::Outside {
                    continue;
                }
                children
                    .left
                    .push((index, pid(&f.work(), &format!("left{index}")).await?));
            }
            fs::write(f.work().join("go"), "")?;
            let shell = children.shell.expect("registered shell");
            ensure!(
                gone(shell, Duration::from_secs(10)).await,
                "the shell did not exit"
            );
            Ok(Instant::now())
        };
        let (started, shell_exited) = tokio::join!(
            async {
                let text = run.await;
                (text, Instant::now())
            },
            shell
        );
        let shell_exited = shell_exited?;
        let (text, returned_at) = started;
        (
            field(&text, "job_id: ").to_string(),
            (text, shell_exited),
            returned_at,
        )
    };
    let (started, shell_exited) = started;
    let background = field(&started, "status: ") == "running";

    let outside_task = async {
        let Some((index, left)) = input
            .left
            .iter()
            .enumerate()
            .find(|(_, left)| left.holds == Holds::Outside)
        else {
            return Ok::<_, anyhow::Error>(None);
        };
        if cfg!(windows) {
            if let Some(write) = &left.writes {
                sleep_until(shell_exited + Duration::from_secs(write.at_s)).await;
                let result = io::Write::write_all(
                    outside.as_mut().context("outside write end")?,
                    write.text.as_bytes(),
                );
                return match result {
                    Ok(()) => Ok(Some(false)),
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(Some(true)),
                    Err(error) => Err(error).context("writing through the outside pipe"),
                };
            }
            if left.lives_s <= 30 {
                sleep_until(shell_exited + Duration::from_secs(left.lives_s)).await;
                outside.take();
            }
            return Ok(None);
        }
        let Some(write) = &left.writes else {
            return Ok(None);
        };
        sleep_until(shell_exited + Duration::from_secs(write.at_s + 1)).await;
        Ok(Some(!children.running(index)?))
    };
    let result_task = async {
        let (ended, ended_at) = if background {
            if let Some(at_s) = input.kill_at_s {
                sleep_until(shell_exited + Duration::from_secs(at_s)).await;
                (f.job(&id, 0, true).await, Instant::now())
            } else {
                if let Some(at_s) = input.shutdown_at_s {
                    sleep_until(shell_exited + Duration::from_secs(at_s)).await;
                    f.jobs()
                        .shutdown()
                        .await
                        .map_err(|error| anyhow!("{error}"))?;
                }
                (f.job(&id, 15, false).await, Instant::now())
            }
        } else {
            (started.clone(), returned_at)
        };
        Ok::<_, anyhow::Error>((ended, ended_at.saturating_duration_since(shell_exited)))
    };
    let ((ended, duration), late_write) = tokio::try_join!(result_task, outside_task)?;

    sleep(Duration::from_secs(3)).await;
    let mut reports = 0;
    while let Some(report) = desk.next(Duration::from_millis(100)).await? {
        if matches!(&report, Report::Ended(ended) if ended.job_id == id) {
            reports += 1;
        }
    }

    let dir = f.job_dir(&id);
    let saved = meta(&dir)?;
    let ended = if input.restart {
        f.jobs()
            .shutdown()
            .await
            .map_err(|error| anyhow!("{error}"))?;
        f.reopen()?;
        f.job(&id, 0, false).await
    } else {
        ended
    };
    let status = field(&ended, "status: ");
    let cleanup = ended
        .lines()
        .find_map(|line| line.strip_prefix("cleanup: "));
    println!(
        "  {status} after {:.2}s, reports={reports}, cleanup={cleanup:?}",
        duration.as_secs_f64()
    );
    ensure!(status == expect.status, "{ended}");
    let code = ended
        .lines()
        .find_map(|line| line.strip_prefix("exit_code: "))
        .map(str::parse::<i32>)
        .transpose()?;
    if let Some(expected) = expect.exit_code {
        ensure!(
            code == expected,
            "exit code {code:?}, expected {expected:?}: {ended}"
        );
    }
    if let Some(expected) = expect.background {
        ensure!(
            background == expected,
            "background={background}, expected {expected}"
        );
    }
    if let Some(min) = expect.after_s {
        ensure!(
            duration >= Duration::from_secs(min),
            "ended too early: {duration:?}"
        );
    }
    if let Some(max) = expect.within_s {
        ensure!(
            duration <= Duration::from_secs(max),
            "ended too late: {duration:?}"
        );
    }
    assert_cleanup(cleanup, expect, input, children)?;
    ensure!(
        saved["cleanup"].as_str() == cleanup,
        "meta.json cleanup {} differs from the result",
        saved["cleanup"]
    );
    if let Some(expected) = expect.meta_cleanup {
        ensure!(
            saved["cleanup"].is_string() == expected,
            "unexpected meta.json cleanup"
        );
    }
    if let Some(expected) = expect.reports {
        ensure!(
            reports == expected,
            "{reports} job ends reported, expected {expected}"
        );
    }
    if let Some(expected) = &expect.output {
        let log = fs::read_to_string(dir.join("output.log"))?;
        ensure!(&log == expected, "log {log:?}, expected {expected:?}");
    }
    if let Some(expected) = expect.late_write_fails {
        ensure!(
            late_write == Some(expected),
            "late write failure = {late_write:?}, expected {expected}"
        );
    }
    if let Some(expected) = &expect.alive {
        let mut states = Vec::new();
        for (index, left) in input.left.iter().enumerate() {
            if cfg!(windows) && left.holds == Holds::Outside {
                states.push(outside.is_some());
                continue;
            }
            states.push(children.running(index)?);
        }
        ensure!(
            &states == expected,
            "live processes: {states:?}, expected {expected:?}"
        );
    }
    if expect.reader_released == Some(true) {
        tokio::time::timeout(Duration::from_secs(5), f.jobs().shutdown())
            .await?
            .map_err(|error| anyhow!("{error}"))?;
        if cfg!(windows) {
            for (_, pid) in &children.left {
                ensure!(
                    gone(*pid, Duration::from_secs(5)).await,
                    "retained process {pid} did not exit during shutdown"
                );
            }
        }
    }
    Ok(())
}

fn assert_cleanup(
    cleanup: Option<&str>,
    expect: &Expected,
    input: &Input,
    children: &Children,
) -> Result<()> {
    let Some(expected) = &expect.cleanup else {
        ensure!(cleanup.is_none(), "unexpected cleanup: {cleanup:?}");
        return Ok(());
    };
    let text = cleanup.context("expected cleanup line")?;
    let mut listed = Vec::new();
    let parts: Vec<_> = text
        .split("; ")
        .map(|part| {
            if part.starts_with("ended ") && part.contains(" process(es) left in the job") {
                if let Some((_, pids)) = part.split_once(": pid ") {
                    for pid in pids.split(", ") {
                        listed.push(
                            pid.parse::<u32>()
                                .with_context(|| format!("pid in {part}"))?,
                        );
                    }
                }
                Ok(CleanupPart::Ended)
            } else if part
                .strip_prefix("ended the processes left in the job, could not list them: ")
                .is_some_and(|reason| !reason.is_empty())
            {
                Ok(CleanupPart::EndedUnlisted)
            } else if part
                .strip_prefix("failed to end the processes left in the job: ")
                .is_some_and(|reason| !reason.is_empty())
            {
                Ok(CleanupPart::Failed)
            } else if part == "stopped reading output still open" {
                Ok(CleanupPart::Stopped)
            } else {
                bail!("unknown cleanup part: {part}")
            }
        })
        .collect::<Result<_>>()?;
    ensure!(
        &parts == expected,
        "cleanup {parts:?}, expected {expected:?}"
    );
    if parts.contains(&CleanupPart::EndedUnlisted) {
        ensure!(!text.contains(": pid "), "unexpected process list: {text}");
    }
    if parts.contains(&CleanupPart::Ended) {
        for &(index, pid) in &children.left {
            let left = &input.left[index];
            if left.holds != Holds::Outside && left.lives_s > 5 {
                ensure!(listed.contains(&pid), "missing process {pid}: {text}");
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn command(input: &Input) -> Result<String> {
    let mut script = String::from("printf '%s' \"$$\" > shell.pid\n");
    for (i, left) in input.left.iter().enumerate() {
        let mut child = String::from("while kill -0 \"$1\" 2>/dev/null; do sleep .01; done; ");
        let mut delay = left.lives_s;
        if let Some(write) = &left.writes {
            write!(
                child,
                "sleep {}; printf '%s' '{}' || exit 92; ",
                write.at_s,
                write.text.replace('\'', "'\\''")
            )?;
            delay -= write.at_s;
        }
        write!(child, "exec sleep {delay}")?;
        let child = child.replace('\'', "'\\''");
        let prefix = if left.holds == Holds::Outside {
            "setsid "
        } else {
            ""
        };
        let redirect = if left.holds == Holds::Redirected {
            " > detached.stdout 2>&1"
        } else {
            ""
        };
        writeln!(
            script,
            "{prefix}bash -c '{child}' bash \"$$\"{redirect} & printf '%s' \"$!\" > left{i}.pid"
        )?;
    }
    if let Some(says) = &input.says {
        writeln!(script, "printf '%s' '{}'", says.replace('\'', "'\\''"))?;
    }
    writeln!(
        script,
        "for ((i=0; i<2000; i++)); do if [ -f go ]; then exit {}; fi; sleep .01; done; exit 91",
        input.exit
    )?;
    Ok(script)
}

#[cfg(windows)]
fn command(input: &Input) -> Result<String> {
    let mut script =
        String::from("[IO.File]::WriteAllText((Join-Path $PWD 'shell.pid'), [string]$PID)\n");
    for (index, left) in input.left.iter().enumerate() {
        let name = format!("left{index}");
        match left.holds {
            Holds::Outside => {}
            Holds::InheritedHandle => {
                let exe = std::env::current_exe()?;
                writeln!(
                    script,
                    "$env:{INHERIT_PID} = '{name}.pid'; $env:{INHERIT_LIVES} = '{}'",
                    left.lives_s
                )?;
                writeln!(
                    script,
                    "$launcher = Start-Process -FilePath '{}' -ArgumentList '--exact {INHERIT_TEST}' -NoNewWindow -PassThru; $launcher.WaitForExit(); if ($launcher.ExitCode -ne 0) {{ exit 91 }}",
                    exe.display()
                )?;
            }
            Holds::Inherited | Holds::Redirected => {
                let mut child = format!(
                    "$shell = [int][IO.File]::ReadAllText((Join-Path $PWD 'shell.pid')); [IO.File]::WriteAllText((Join-Path $PWD '{name}.ready'), ''); while (Get-Process -Id $shell -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 10 }}; "
                );
                let mut delay = left.lives_s;
                if let Some(write) = &left.writes {
                    write!(
                        child,
                        "Start-Sleep -Seconds {}; [Console]::Write('{}'); ",
                        write.at_s,
                        write.text.replace('\'', "''")
                    )?;
                    delay -= write.at_s;
                }
                write!(child, "Start-Sleep -Seconds {delay}")?;
                script.push_str(&start_child(&child, &name, left.holds == Holds::Redirected));
                writeln!(
                    script,
                    "for ($i=0; $i -lt 500 -and !(Test-Path '{name}.ready'); $i++) {{ Start-Sleep -Milliseconds 10 }}; if (!(Test-Path '{name}.ready')) {{ exit 91 }}"
                )?;
            }
        }
    }
    if let Some(says) = &input.says {
        writeln!(script, "[Console]::Write('{}')", says.replace('\'', "''"))?;
    }
    writeln!(
        script,
        "for ($i=0; $i -lt 2000; $i++) {{ if (Test-Path go) {{ exit {} }}; Start-Sleep -Milliseconds 10 }}; exit 91",
        input.exit
    )?;
    Ok(script)
}

#[cfg(windows)]
const INHERIT_TEST: &str = "ending::e08_7_jobs_ending_inherited_handle_launcher";
#[cfg(windows)]
const INHERIT_PID: &str = "AIL_E08_7_INHERIT_PID";
#[cfg(windows)]
const INHERIT_LIVES: &str = "AIL_E08_7_INHERIT_LIVES";

#[cfg(windows)]
#[test]
fn e08_7_jobs_ending_inherited_handle_launcher() -> Result<()> {
    use std::process::{Command, Stdio};

    let Some(path) = std::env::var_os(INHERIT_PID) else {
        return Ok(());
    };
    let lives: u64 = std::env::var(INHERIT_LIVES)?.parse()?;
    if path == "sleep" {
        std::thread::sleep(Duration::from_secs(lives));
    } else {
        #[allow(
            clippy::zombie_processes,
            reason = "the fixture must exit leaving its child alive"
        )]
        let child = Command::new(std::env::current_exe()?)
            .args(["--exact", INHERIT_TEST])
            .env(INHERIT_PID, "sleep")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        fs::write(path, child.id().to_string())?;
    }
    Ok(())
}
