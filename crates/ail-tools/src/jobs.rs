mod ending;
mod report;
mod storage;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ail_harness::{OutputRead, ProcessTree, TreeCommand, TreeHandle, TreeProcess, output_channel};
use ail_proto::fam::tool::{Acquire, JobState as Status};
use ail_proto::{Link, Msg};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::ctx::ToolCtx;
use crate::output::{ToolError, ToolOutput};
use crate::resources::{self, Hit, ResourceMatcher};
use crate::workspace::{
    INVALID_ARGUMENT, Invalid, NOT_FOUND, TOOL_TIMEOUT, WAIT_LIMIT, invalid, parse, resolve,
    truncate,
};
use storage::{LogSlice, Store, now_ms};

pub const JOB_LOG_LIMIT: u64 = 64 * 1024 * 1024;
pub const JOB_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub const JOB_NOT_FOUND: &str = "JOB_NOT_FOUND";
const JOB_ERROR: &str = "JOB_ERROR";
const SHELL_NOT_AVAILABLE: &str = "SHELL_NOT_AVAILABLE";
const COMMAND_PREVIEW_BYTES: usize = 120;
const SWEEP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const TREE_POLL: Duration = Duration::from_millis(10);
const TREE_EMPTY_WAIT: Duration = Duration::from_secs(5);

pub struct JobHostConfig {
    pub dir: PathBuf,
    pub tree: Arc<dyn ProcessTree>,
    pub instance: String,
    pub log_limit: u64,
}

impl JobHostConfig {
    pub fn new(
        dir: PathBuf,
        tree: Arc<dyn ProcessTree>,
        instance: impl Into<String>,
    ) -> JobHostConfig {
        JobHostConfig {
            dir,
            tree,
            instance: instance.into(),
            log_limit: JOB_LOG_LIMIT,
        }
    }
}

#[derive(Clone)]
pub struct JobHost(Arc<Shared>);

type Retained = Arc<Mutex<Vec<Arc<dyn TreeHandle>>>>;

struct Shared {
    instance: String,
    tree: Arc<dyn ProcessTree>,
    log_limit: u64,
    registry: Mutex<Registry>,
    retained: Retained,
    reports: Arc<Reports>,
    link: watch::Sender<Option<Link>>,
}

struct Registry {
    store: Store,
    jobs: BTreeMap<String, Arc<Job>>,
    closing: bool,
}

struct Job {
    id: String,
    dir: PathBuf,
    instance: String,
    done: watch::Sender<bool>,
    known: watch::Sender<bool>,
    dequeued: CancellationToken,
    state: Mutex<Run>,
    reports: Arc<Reports>,
}

#[derive(Default)]
struct Reports {
    changed: Notify,
    reporter: Mutex<Option<CancellationToken>>,
}

struct Run {
    meta: Meta,
    len: u64,
    log: Option<File>,
    tree: Option<Arc<dyn TreeHandle>>,
    killing: bool,
    stopping: bool,
    unsaved: bool,
    error: Option<String>,
    watchers: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    session_id: String,
    command: String,
    cwd: PathBuf,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
    status: Status,
    exit_code: Option<i32>,
    cleanup: Option<String>,
    cursor: u64,
    output_dropped: bool,
    background: bool,
    desk_state: Option<Status>,
    desk_bytes: u64,
    log_removed: bool,
    slot: Option<Slot>,
    end_shown: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    key: String,
    capacity: u64,
    granted: bool,
}

impl Meta {
    fn desk_job(&self) -> bool {
        self.background || self.slot.is_some()
    }

    fn reported(&self, len: u64) -> bool {
        !self.desk_job()
            || (self.desk_state == Some(self.status)
                && (self.log_removed || self.desk_bytes >= len))
    }

    fn active(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Running)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    command: String,
    wait_s: Option<u64>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobArgs {
    id: Option<String>,
    wait_s: Option<u64>,
    #[serde(default)]
    kill: bool,
}

impl JobHost {
    pub fn open(config: JobHostConfig) -> Result<JobHost, ToolError> {
        let JobHostConfig {
            dir,
            tree,
            instance,
            log_limit,
        } = config;
        let reports = Arc::<Reports>::default();
        let opened = (|| -> Result<Registry> {
            let store = Store::open(&dir)?;
            let jobs = store.recover(now_ms()?, &instance, &reports)?;
            Ok(Registry {
                store,
                jobs,
                closing: false,
            })
        })();
        let registry = opened.map_err(|error| job_error(&error))?;
        let host = JobHost(Arc::new(Shared {
            instance,
            tree,
            log_limit,
            registry: Mutex::new(registry),
            retained: Retained::default(),
            reports,
            link: watch::Sender::new(None),
        }));
        host.sweep(now_ms().map_err(|error| job_error(&error))?)?;
        Ok(host)
    }

    pub fn start(&self, session_id: &str, command: &str, cwd: &Path) -> Result<String, ToolError> {
        self.launch(session_id, command, cwd, None)
            .map(|(id, _)| id)
            .map_err(|error| job_error(&error))
    }

    pub async fn kill(&self, session_id: &str, job_id: &str) -> Result<(), ToolError> {
        let received = Instant::now();
        let killed = async {
            let job = self.find(job_id, session_id)?;
            self.stop_job(&job, received).await
        };
        killed.await.map_err(|error| job_error(&error))
    }

    pub async fn tail(
        &self,
        session_id: &str,
        job_id: &str,
        wait: Duration,
        max_bytes: usize,
    ) -> Result<String, ToolError> {
        let received = Instant::now();
        let shown = async {
            let job = self.find(job_id, session_id)?;
            job.wait_until(received + wait).await;
            job.result(max_bytes, self.position(&job))
        };
        shown.await.map_err(|error| job_error(&error))
    }

    pub fn list(&self, session_id: &str, max_bytes: usize) -> String {
        self.0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .list(session_id, max_bytes)
    }

    pub fn knows(&self, job_id: &str) -> bool {
        self.0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .jobs
            .contains_key(job_id)
    }

    pub fn attach(&self, link: Link) {
        let stop = CancellationToken::new();
        let previous = self
            .0
            .reports
            .reporter
            .lock()
            .expect("job reporter mutex poisoned")
            .replace(stop.clone());
        if let Some(previous) = previous {
            previous.cancel();
        }
        self.0.link.send_replace(Some(link.clone()));
        tokio::spawn(report::run(self.clone(), link, stop));
    }

    pub fn detach(&self) {
        self.0.link.send_replace(None);
        let reporter = self
            .0
            .reports
            .reporter
            .lock()
            .expect("job reporter mutex poisoned")
            .take();
        if let Some(stop) = reporter {
            stop.cancel();
        }
    }

    pub fn sweep(&self, now_ms: u64) -> Result<(), ToolError> {
        self.prune_trees().map_err(|error| job_error(&error))?;
        self.0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .clean(now_ms)
            .map_err(|error| job_error(&error))
    }

    pub async fn maintain(&self, cancel: CancellationToken) {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = sleep(SWEEP_EVERY) => {}
            }
            let host = self.clone();
            let swept = tokio::task::spawn_blocking(move || {
                now_ms()
                    .map_err(|error| job_error(&error))
                    .and_then(|now| host.sweep(now))
            })
            .await
            .expect("job sweep worker panicked");
            if let Err(error) = swept {
                tracing::error!(
                    event = "job.sweep_failed",
                    instance = %self.0.instance,
                    code = %error.code,
                    detail = %error.message,
                );
            }
        }
    }

    pub async fn shutdown(&self) -> Result<(), ToolError> {
        self.detach();
        let jobs: Vec<Arc<Job>> = {
            let mut registry = self.0.registry.lock().expect("job registry mutex poisoned");
            registry.closing = true;
            registry.jobs.values().cloned().collect()
        };
        let mut first_error = None;
        let mut stopping = Vec::new();
        for job in jobs {
            match job.stop() {
                Ok(true) => stopping.push(job),
                Ok(false) => {}
                Err(error) => {
                    job.log_failure("job.stop_failed", &error);
                    first_error.get_or_insert(error);
                }
            }
        }
        let deadline = Instant::now() + WAIT_LIMIT;
        for job in stopping {
            if timeout_at(deadline, job.wait()).await.is_err() {
                let error = anyhow::anyhow!("job {} did not stop during Daemon shutdown", job.id);
                job.log_failure("job.stop_failed", &error);
                first_error.get_or_insert(error);
                continue;
            }
            if let Some(error) = &job.state.lock().expect("job state mutex poisoned").error {
                first_error
                    .get_or_insert_with(|| anyhow::anyhow!("stopping job {}: {error}", job.id));
            }
        }
        self.0
            .retained
            .lock()
            .expect("retained trees mutex poisoned")
            .clear();
        first_error.map_or(Ok(()), |error| Err(job_error(&error)))
    }

    pub async fn interrupt(&self) -> Result<Vec<String>, ToolError> {
        let deadline = Instant::now() + WAIT_LIMIT;
        let interrupted = async {
            let jobs: Vec<Arc<Job>> = self
                .0
                .registry
                .lock()
                .expect("job registry mutex poisoned")
                .jobs
                .values()
                .cloned()
                .collect();
            let active: Vec<Arc<Job>> = jobs
                .into_iter()
                .filter(|job| job.state.lock().expect("job state mutex poisoned").meta.active())
                .collect();
            for job in &active {
                job.stop()?;
            }
            for job in &active {
                timeout_at(deadline, job.wait()).await.map_err(|_| {
                    anyhow::anyhow!("job {} did not stop within {} s", job.id, WAIT_LIMIT.as_secs())
                })?;
                let error = job.state.lock().expect("job state mutex poisoned").error.clone();
                if let Some(error) = error {
                    bail!("stopping job {}: {error}", job.id);
                }
            }
            for job in &active {
                while !job.at_desk() {
                    ensure!(
                        Instant::now() < deadline,
                        "the Desk did not get the end of job {} within {} s",
                        job.id,
                        WAIT_LIMIT.as_secs()
                    );
                    sleep(TREE_POLL).await;
                }
            }
            Ok(active.iter().map(|job| job.id.clone()).collect())
        };
        interrupted.await.map_err(|error: anyhow::Error| job_error(&error))
    }

    pub(crate) async fn run(
        &self,
        ctx: &ToolCtx,
        args: serde_json::Map<String, serde_json::Value>,
        resources: Arc<ResourceMatcher>,
        max_bytes: usize,
    ) -> Result<ToolOutput, ToolError> {
        let received = Instant::now();
        let args: RunArgs = parse(args).map_err(|error| job_error(&error))?;
        let deadline = received + wait(args.wait_s, 30).map_err(|error| job_error(&error))?;
        if args.command.is_empty() || args.command.contains('\0') {
            return Err(job_error(&invalid(
                "command must contain text without NUL characters",
            )));
        }
        let cwd = match &args.cwd {
            Some(path) => resolve(ctx.cwd(), path).map_err(|error| job_error(&error))?,
            None => ctx.cwd().to_path_buf(),
        };
        let slot = self.slot(&ctx.session_id, resources.hits(&args.command, &cwd)?)?;
        let answered = async {
            let queued = slot.is_some();
            let (_, job) = self.launch(&ctx.session_id, &args.command, &cwd, slot)?;
            if queued {
                tokio::spawn(acquire(self.clone(), job.clone()));
            }
            let _watching = Watching::new(job.clone());
            let waiting = Waiting(Some(job.clone()));
            job.wait_until(deadline).await;
            waiting.disarm();
            job.run_result(max_bytes, self.position(&job))
        };
        answered
            .await
            .map(ToolOutput::text)
            .map_err(|error| job_error(&error))
    }

    fn slot(&self, session_id: &str, hits: Vec<Hit>) -> Result<Option<Slot>, ToolError> {
        let mut sources: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for hit in &hits {
            sources.entry(&hit.source).or_default().push(&hit.key);
        }
        for (source, keys) in &sources {
            tracing::info!(
                event = "resource.hit",
                instance = %self.0.instance,
                session_id,
                keys = %serde_json::json!(keys),
                source,
            );
        }
        let keys = resources::keys(&hits);
        if keys.len() > 1 {
            tracing::warn!(
                event = "resource.multi_hit_rejected",
                instance = %self.0.instance,
                session_id,
                keys = %serde_json::json!(keys),
            );
            return Err(resources::multi_hit(&hits));
        }
        Ok(hits.into_iter().next().map(|hit| Slot {
            key: hit.key,
            capacity: hit.capacity,
            granted: false,
        }))
    }

    fn position(&self, job: &Job) -> Option<usize> {
        let key = {
            let state = job.state.lock().expect("job state mutex poisoned");
            if state.meta.status != Status::Queued {
                return None;
            }
            state.meta.slot.as_ref()?.key.clone()
        };
        let registry = self.0.registry.lock().expect("job registry mutex poisoned");
        let ahead = registry
            .jobs
            .range(..job.id.clone())
            .filter(|(_, other)| {
                let state = other.state.lock().expect("job state mutex poisoned");
                state.meta.status == Status::Queued
                    && state.meta.slot.as_ref().is_some_and(|slot| slot.key == key)
            })
            .count();
        Some(ahead + 1)
    }

    fn granted(&self, job: &Arc<Job>) {
        let spawned = (|| -> Result<()> {
            {
                let mut state = job.state.lock().expect("job state mutex poisoned");
                let queued = state.meta.status == Status::Queued;
                let slot = state.meta.slot.as_mut().context("a granted job holds a resource")?;
                slot.granted = true;
                storage::save_meta(&job.dir, &state.meta)?;
                if !queued {
                    return Ok(());
                }
            }
            let shell = default_shell()
                .ok_or_else(|| coded(SHELL_NOT_AVAILABLE, "the default shell was not found"))?;
            spawn(&self.0, job, &shell)
        })();
        if let Err(error) = spawned {
            job.log_failure("job.start_failed", &error);
            job.lose(&error);
        }
    }

    pub(crate) async fn job(
        &self,
        ctx: &ToolCtx,
        args: serde_json::Map<String, serde_json::Value>,
        max_bytes: usize,
    ) -> Result<ToolOutput, ToolError> {
        let received = Instant::now();
        let answered = async {
            let args: JobArgs = parse(args)?;
            let deadline = received + wait(args.wait_s, 0)?;
            let Some(id) = args.id else {
                if args.kill {
                    return Err(invalid("id is required when kill is true"));
                }
                return Ok(self.list(&ctx.session_id, max_bytes));
            };
            let job = self.find(&id, &ctx.session_id)?;
            let _watching = Watching::new(job.clone());
            if args.kill {
                self.stop_job(&job, received).await?;
            } else {
                job.wait_until(deadline).await;
            }
            job.result(max_bytes, self.position(&job))
        };
        answered
            .await
            .map(ToolOutput::text)
            .map_err(|error| job_error(&error))
    }

    fn launch(
        &self,
        session_id: &str,
        command: &str,
        cwd: &Path,
        slot: Option<Slot>,
    ) -> Result<(String, Arc<Job>)> {
        match fs::metadata(cwd) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(invalid(format!("cwd {} is not a directory", cwd.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(coded(NOT_FOUND, format!("cwd {}: {error}", cwd.display())));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("checking cwd {}", cwd.display()));
            }
        }
        let shell = default_shell()
            .ok_or_else(|| coded(SHELL_NOT_AVAILABLE, "the default shell was not found"))?;
        let meta = Meta {
            session_id: session_id.to_string(),
            command: command.to_string(),
            cwd: cwd.to_path_buf(),
            started_at_ms: now_ms()?,
            ended_at_ms: None,
            status: if slot.is_some() {
                Status::Queued
            } else {
                Status::Running
            },
            exit_code: None,
            cleanup: None,
            cursor: 0,
            output_dropped: false,
            background: false,
            desk_state: None,
            desk_bytes: 0,
            log_removed: false,
            slot,
            end_shown: false,
        };
        self.prune_trees()?;
        self.0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .start(&self.0, meta, &shell)
    }

    fn find(&self, id: &str, session_id: &str) -> Result<Arc<Job>> {
        self.0
            .registry
            .lock()
            .expect("job registry mutex poisoned")
            .jobs
            .get(id)
            .filter(|job| {
                job.state
                    .lock()
                    .expect("job state mutex poisoned")
                    .meta
                    .session_id
                    == session_id
            })
            .cloned()
            .ok_or_else(|| coded(JOB_NOT_FOUND, format!("no job {id:?} from this session")))
    }

    async fn stop_job(&self, job: &Job, received: Instant) -> Result<()> {
        job.kill()?;
        timeout_at(received + WAIT_LIMIT, job.wait())
            .await
            .map_err(|_| {
                coded(
                    TOOL_TIMEOUT,
                    format!("job {} did not stop within 45 seconds", job.id),
                )
            })
    }

    fn prune_trees(&self) -> Result<()> {
        let mut retained = self
            .0
            .retained
            .lock()
            .expect("retained trees mutex poisoned");
        let mut index = 0;
        while index < retained.len() {
            if retained[index]
                .pids()
                .context("checking retained process trees")?
                .is_empty()
            {
                retained.swap_remove(index);
            } else {
                index += 1;
            }
        }
        Ok(())
    }
}

impl Registry {
    fn start(&mut self, shared: &Shared, meta: Meta, shell: &Path) -> Result<(String, Arc<Job>)> {
        ensure!(!self.closing, "Daemon is shutting down");
        let queued = meta.status == Status::Queued;
        let (id, dir, log) = self.store.create(&meta)?;
        let job = Arc::new(Job::new(
            id.clone(),
            dir,
            shared.instance.clone(),
            meta,
            0,
            Some(log),
            None,
            shared.reports.clone(),
        ));
        if !queued && let Err(error) = spawn(shared, &job, shell) {
            job.state.lock().expect("job state mutex poisoned").log = None;
            storage::remove(&job.dir).with_context(|| format!("starting job {id}: {error:#}"))?;
            return Err(error);
        }
        self.jobs.insert(id.clone(), job.clone());
        Ok((id, job))
    }

    fn list(&self, session_id: &str, budget: usize) -> String {
        let mut text = String::new();
        for (id, job) in self.jobs.iter().rev() {
            let state = job.state.lock().expect("job state mutex poisoned");
            let meta = &state.meta;
            if meta.session_id != session_id {
                continue;
            }
            let code = meta
                .exit_code
                .map_or("-".to_owned(), |code| code.to_string());
            let row = format!(
                "{id} | {} | {code} | {} | {}\n",
                status_name(meta.status),
                meta.started_at_ms,
                preview(&meta.command)
            );
            if text.len() + row.len() > budget.saturating_sub(100) {
                text.push_str("(More jobs omitted.)\n");
                break;
            }
            text.push_str(&row);
        }
        if text.is_empty() {
            return "(No jobs from this session.)".to_string();
        }
        format!("job_id | status | exit_code | started_at_ms | command\n{text}")
    }

    fn clean(&mut self, now: u64) -> Result<()> {
        let mut expired = Vec::new();
        for (id, job) in &self.jobs {
            let mut state = job.state.lock().expect("job state mutex poisoned");
            if state.meta.active()
                || state
                    .meta
                    .ended_at_ms
                    .is_none_or(|end| now.saturating_sub(end) < JOB_RETENTION_MS)
            {
                continue;
            }
            if state.meta.reported(state.len) {
                storage::remove(&job.dir)?;
                expired.push(id.clone());
            } else if !state.meta.log_removed {
                let (cursor, len) = (state.meta.cursor, state.len);
                state.meta.log_removed = true;
                state.meta.cursor = 0;
                state.len = 0;
                if let Err(error) = storage::save_meta(&job.dir, &state.meta) {
                    state.meta.log_removed = false;
                    state.meta.cursor = cursor;
                    state.len = len;
                    return Err(error);
                }
                storage::remove_log(&job.dir)?;
            }
        }
        for id in expired {
            self.jobs.remove(&id);
        }
        Ok(())
    }
}

impl Job {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: String,
        dir: PathBuf,
        instance: String,
        meta: Meta,
        len: u64,
        log: Option<File>,
        tree: Option<Arc<dyn TreeHandle>>,
        reports: Arc<Reports>,
    ) -> Self {
        let (done, _) = watch::channel(!meta.active());
        let (known, _) = watch::channel(meta.desk_state.is_some());
        Self {
            id,
            dir,
            instance,
            done,
            known,
            dequeued: CancellationToken::new(),
            state: Mutex::new(Run {
                meta,
                len,
                log,
                tree,
                killing: false,
                stopping: false,
                unsaved: false,
                error: None,
                watchers: 0,
            }),
            reports,
        }
    }

    fn log_failure(&self, event: &'static str, error: &anyhow::Error) {
        tracing::error!(
            event,
            instance = %self.instance,
            job_id = %self.id,
            detail = %format!("{error:#}"),
        );
    }

    fn run_result(&self, text_limit: usize, position: Option<usize>) -> Result<String> {
        let mut state = self.state.lock().expect("job state mutex poisoned");
        if state.meta.active() && !state.meta.background {
            state.meta.background = true;
            if let Err(error) = storage::save_meta(&self.dir, &state.meta) {
                state.meta.background = false;
                return Err(error)
                    .with_context(|| format!("marking job {} as a background job", self.id));
            }
            self.reports.changed.notify_one();
        }
        self.render(&mut state, text_limit, position)
    }

    fn abandon(&self) {
        let queued = {
            let state = self.state.lock().expect("job state mutex poisoned");
            state.meta.status == Status::Queued && !state.meta.background
        };
        if queued && let Err(error) = self.kill() {
            self.log_failure("job.stop_failed", &error);
        }
    }

    fn lose(&self, error: &anyhow::Error) {
        let mut state = self.state.lock().expect("job state mutex poisoned");
        if !state.meta.active() {
            return;
        }
        state.meta.status = Status::Lost;
        state.meta.ended_at_ms = Some(now_ms().expect("the system clock is after 1970"));
        state.log = None;
        state.error = Some(format!("{error:#}"));
        if let Err(saved) = storage::save_meta(&self.dir, &state.meta) {
            self.log_failure("job.finish_failed", &saved);
        }
        drop(state);
        self.ended();
    }

    fn ended(&self) {
        self.dequeued.cancel();
        self.reports.changed.notify_one();
        self.done.send_replace(true);
    }

    async fn wait(&self) {
        self.done
            .subscribe()
            .wait_for(|done| *done)
            .await
            .expect("the job owns its done sender");
    }

    async fn wait_until(&self, deadline: Instant) {
        if deadline > Instant::now() {
            let _ = timeout_at(deadline, self.wait()).await;
        }
    }

    fn kill(&self) -> Result<bool> {
        self.terminate(false)
    }

    fn at_desk(&self) -> bool {
        let state = self.state.lock().expect("job state mutex poisoned");
        !state.unsaved && state.meta.reported(state.len)
    }

    fn stop(&self) -> Result<bool> {
        self.terminate(true)
    }

    fn terminate(&self, stopping: bool) -> Result<bool> {
        let mut state = self.state.lock().expect("job state mutex poisoned");
        if state.meta.status == Status::Queued {
            let ended_at = now_ms()?;
            state.meta.status = if stopping {
                Status::Lost
            } else {
                Status::Killed
            };
            state.meta.ended_at_ms = Some(ended_at);
            if let Err(error) = storage::save_meta(&self.dir, &state.meta) {
                state.meta.status = Status::Queued;
                state.meta.ended_at_ms = None;
                return Err(error).with_context(|| format!("taking job {} off its queue", self.id));
            }
            state.log = None;
            drop(state);
            self.ended();
            return Ok(false);
        }
        if state.meta.status != Status::Running {
            return Ok(false);
        }
        if !state.killing {
            state
                .tree
                .as_ref()
                .expect("a running job owns its tree")
                .terminate()
                .with_context(|| format!("terminating job {}", self.id))?;
            state.killing = true;
            state.stopping = stopping;
        }
        Ok(true)
    }

    fn pump(&self, mut reader: OutputRead, mut pipe: io::PipeReader, limit: u64) -> Result<()> {
        reader
            .prepare(&pipe)
            .context("preparing job output reader")?;
        let mut buf = [0; 16 * 1024];
        let log_path = self.dir.join("output.log");
        loop {
            let count = reader
                .read(&mut pipe, &mut buf)
                .context("reading job output pipe")?;
            if count == 0 {
                return Ok(());
            }
            let mut state = self.state.lock().expect("job state mutex poisoned");
            if state.meta.output_dropped {
                continue;
            }
            let keep = count.min((limit - state.len) as usize);
            let cursor = state.meta.cursor;
            let log = state.log.as_mut().expect("a running job holds its log");
            log.write_all(&buf[..keep])
                .with_context(|| format!("writing {}", log_path.display()))?;
            state.len += keep as u64;
            let written = state.len;
            if keep > 0 && written == limit {
                let end = storage::complete_utf8_end(&mut File::open(&log_path)?, cursor, written)
                    .with_context(|| {
                        format!("checking UTF-8 at the limit of {}", log_path.display())
                    })?;
                if end != written {
                    state
                        .log
                        .as_mut()
                        .expect("a running job holds its log")
                        .set_len(end)
                        .with_context(|| format!("trimming {}", log_path.display()))?;
                    state.len = end;
                }
            }
            if keep < count || state.len < written {
                state.meta.output_dropped = true;
                storage::save_meta(&self.dir, &state.meta)?;
            }
            if keep > 0 && state.meta.background {
                self.reports.changed.notify_one();
            }
        }
    }

    async fn finish(
        &self,
        result: Result<ExitStatus>,
        cleanup: Option<ending::Cleanup>,
        retained: &Retained,
    ) {
        let mut checked_tree = false;
        let mut result = result;
        let mut cleanup = cleanup;
        loop {
            let killed_tree = {
                let mut state = self.state.lock().expect("job state mutex poisoned");
                if state.killing && !checked_tree {
                    state.tree.clone()
                } else {
                    if let Err(error) = state.finish(self, result, cleanup.take(), retained) {
                        self.log_failure("job.finish_failed", &error);
                        state.error = Some(format!("{error:#}"));
                    }
                    break;
                }
            };
            let tree = killed_tree.expect("a killed job still owns its tree");
            let empty = wait_empty_until(&tree, Instant::now() + TREE_EMPTY_WAIT).await;
            result = empty.and(result);
            checked_tree = true;
        }
        self.reports.changed.notify_one();
        self.done.send_replace(true);
    }

    fn result(&self, text_limit: usize, position: Option<usize>) -> Result<String> {
        self.render(
            &mut self.state.lock().expect("job state mutex poisoned"),
            text_limit,
            position,
        )
    }

    fn render(&self, state: &mut Run, text_limit: usize, position: Option<usize>) -> Result<String> {
        let id = &self.id;
        if let Some(error) = &state.error {
            bail!("job {id}: {error}");
        }
        if !state.meta.active() && !state.meta.end_shown {
            state.meta.end_shown = true;
            if let Err(error) = storage::save_meta(&self.dir, &state.meta) {
                state.meta.end_shown = false;
                return Err(error).with_context(|| format!("recording that job {id} showed its end"));
            }
        }
        let mut text = format!("job_id: {id}\nstatus: {}\n", status_name(state.meta.status));
        if let Some(slot) = &state.meta.slot {
            writeln!(text, "resource: {}", slot.key)?;
            match position {
                Some(position) => writeln!(text, "queue_position: {position}")?,
                None if slot.granted => writeln!(text, "resource_slot: granted")?,
                None => {}
            }
            if slot.capacity == 1 {
                writeln!(
                    text,
                    "note: {} is exclusive on this machine (capacity 1). A later, separate tool call is not \
                     guaranteed to hold it right after this one; to use it for several steps in a row, put them \
                     in one multi-line run command or in a script.",
                    slot.key
                )?;
            }
        }
        if let Some(code) = state.meta.exit_code {
            writeln!(text, "exit_code: {code}")?;
        }
        if let Some(cleanup) = &state.meta.cleanup {
            writeln!(text, "cleanup: {cleanup}")?;
        }
        let time = state.meta.ended_at_ms.map_or_else(now_ms, Ok)?;
        writeln!(
            text,
            "duration_ms: {}",
            time.saturating_sub(state.meta.started_at_ms)
        )?;
        if state.meta.log_removed {
            text.push_str("Output log removed 7 days after the job ended.\n");
            return Ok(text);
        }
        let path = self.dir.join("output.log");
        writeln!(
            text,
            "log_path: {}",
            path.to_string_lossy().replace('\\', "/")
        )?;
        if state.meta.output_dropped {
            writeln!(
                text,
                "Output dropped after the job log reached its size limit."
            )?;
        }
        let budget = text_limit
            .checked_sub(text.len() + 1)
            .context("job log path exceeds output limit")?;
        let start = state.meta.cursor;
        ensure!(
            start <= state.len,
            "job {id} output offset {start} exceeds log length {}",
            state.len
        );
        let output = LogSlice::read(
            &path,
            start,
            state.len,
            state.meta.active(),
            budget,
        )?;
        text.push('\n');
        text.push_str(&output.text);
        if output.end != start {
            state.advance_cursor(&self.dir, output.end)?;
        }
        Ok(text)
    }
}

impl Run {
    fn advance_cursor(&mut self, dir: &Path, end: u64) -> Result<()> {
        ensure!(
            end <= self.len,
            "output cursor {end} exceeds log length {}",
            self.len
        );
        if end > self.meta.cursor {
            let previous = self.meta.cursor;
            self.meta.cursor = end;
            if let Err(error) = storage::save_meta(dir, &self.meta) {
                self.meta.cursor = previous;
                return Err(error);
            }
        }
        Ok(())
    }

    fn finish(
        &mut self,
        job: &Job,
        result: Result<ExitStatus>,
        cleanup: Option<ending::Cleanup>,
        retained: &Retained,
    ) -> Result<()> {
        let ended = now_ms()?;
        self.unsaved = true;
        self.log = None;
        self.meta.ended_at_ms = Some(ended);
        self.meta.status = match (&result, self.killing) {
            (Err(_), _) => Status::Lost,
            (Ok(_), true) if self.stopping => Status::Lost,
            (Ok(_), true) => Status::Killed,
            (Ok(_), false) => Status::Exited,
        };
        let cleanup = cleanup.filter(|_| self.meta.status == Status::Exited);
        let tree_empty = cleanup.as_ref().map(ending::Cleanup::tree_empty);
        if self.meta.status == Status::Exited {
            self.meta.exit_code = result.as_ref().ok().map(exit_code);
            self.meta.cleanup = cleanup.map(|cleanup| cleanup.describe(job));
        }
        if let Some(tree) = self.tree.take() {
            let empty = match tree_empty {
                Some(empty) => Ok(empty),
                None => tree
                    .pids()
                    .map(|pids| pids.is_empty())
                    .context("checking processes after shell exit"),
            };
            if !matches!(empty, Ok(true)) {
                retained
                    .lock()
                    .expect("retained trees mutex poisoned")
                    .push(tree);
            }
            empty?;
        }
        storage::save_meta(&job.dir, &self.meta)?;
        self.unsaved = false;
        result.map(drop)
    }
}

struct Watching(Arc<Job>);

impl Watching {
    fn new(job: Arc<Job>) -> Self {
        job.state.lock().expect("job state mutex poisoned").watchers += 1;
        Self(job)
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.0.state.lock().expect("job state mutex poisoned").watchers -= 1;
        self.0.reports.changed.notify_one();
    }
}

struct Waiting(Option<Arc<Job>>);

impl Waiting {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.abandon();
        }
    }
}

fn spawn(shared: &Shared, job: &Arc<Job>, shell: &Path) -> Result<()> {
    let (stop_out, read_out) = output_channel().context("creating job output stop signal")?;
    let (stop_err, read_err) = output_channel().context("creating job output stop signal")?;
    let TreeProcess {
        tree: _,
        child,
        stdin,
        stdout,
        stderr,
    } = {
        let mut state = job.state.lock().expect("job state mutex poisoned");
        if !state.meta.active() || state.tree.is_some() {
            return Ok(());
        }
        let command = shell_command(shell, &state.meta.cwd, &state.meta.command);
        let process = shared
            .tree
            .spawn(&command)
            .with_context(|| format!("starting job {}", job.id))?;
        state.tree = Some(process.tree.clone());
        if state.meta.status == Status::Queued {
            state.meta.status = Status::Running;
            if state.meta.desk_state == Some(Status::Queued) {
                state.meta.desk_state = Some(Status::Running);
            }
            if let Err(error) = storage::save_meta(&job.dir, &state.meta) {
                job.log_failure("job.start_failed", &error);
            }
        }
        process
    };
    drop(stdin);
    let log_limit = shared.log_limit;
    let retained = shared.retained.clone();
    let job = job.clone();
    tokio::spawn(async move {
        let pump = |pipe: io::PipeReader, reader: OutputRead| {
            let job = job.clone();
            tokio::task::spawn_blocking(move || {
                let pumped = job.pump(reader, pipe, log_limit);
                if let Err(error) = &pumped {
                    job.kill().with_context(|| format!("{error:#}"))?;
                }
                pumped
            })
        };
        let out = pump(stdout, read_out);
        let err = pump(stderr, read_err);
        let pumps = tokio::spawn(async move {
            let (out, err) = tokio::join!(out, err);
            let out = out
                .context("joining the stdout reader")
                .and_then(|read| read);
            let err = err
                .context("joining the stderr reader")
                .and_then(|read| read);
            out.and(err)
        });
        let status = child.wait().await.context("waiting for the shell to exit");
        let (drained, cleanup) = job.drain(pumps, [stop_out, stop_err]).await;
        job.finish(drained.and(status), cleanup, &retained).await;
    });
    Ok(())
}

async fn acquire(host: JobHost, job: Arc<Job>) {
    let (session_id, resource) = {
        let state = job.state.lock().expect("job state mutex poisoned");
        let slot = state.meta.slot.as_ref().expect("a queued job holds a slot");
        (state.meta.session_id.clone(), slot.key.clone())
    };
    let mut links = host.0.link.subscribe();
    let mut known = job.known.subscribe();
    job.reports.changed.notify_one();
    loop {
        let link = tokio::select! {
            _ = job.dequeued.cancelled() => return,
            link = desk_link(&mut known, &mut links) => link,
        };
        let request = Msg::new(
            "tool",
            "acquire",
            Acquire {
                session_id: session_id.clone(),
                resource: resource.clone(),
                request_id: job.id.clone(),
            },
        );
        let reply = match request {
            Ok(request) => tokio::select! {
                _ = job.dequeued.cancelled() => return,
                reply = link.request(request) => reply,
            },
            Err(error) => Err(error),
        };
        match reply {
            Ok(_) => {
                host.granted(&job);
                return;
            }
            Err(error) if error.remote => {
                tracing::warn!(
                    event = "job.acquire_refused",
                    instance = %host.0.instance,
                    job_id = %job.id,
                    resource = %resource,
                    code = %error.code,
                    detail = %error.message,
                );
                if let Err(error) = job.kill() {
                    job.log_failure("job.stop_failed", &error);
                }
                return;
            }
            Err(_) => {
                links.borrow_and_update();
                tokio::select! {
                    _ = job.dequeued.cancelled() => return,
                    changed = links.changed() => if changed.is_err() { return },
                }
            }
        }
    }
}

async fn desk_link(
    known: &mut watch::Receiver<bool>,
    links: &mut watch::Receiver<Option<Link>>,
) -> Link {
    known
        .wait_for(|known| *known)
        .await
        .expect("the job owns its known sender");
    links
        .wait_for(Option::is_some)
        .await
        .expect("the job host owns its link sender")
        .clone()
        .expect("waited for a link")
}

async fn wait_empty_until(tree: &Arc<dyn TreeHandle>, deadline: Instant) -> Result<()> {
    timeout_at(deadline, async {
        while !tree.pids()?.is_empty() {
            sleep(TREE_POLL).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .context("the process tree is still alive after termination")?
    .context("listing the job process tree")
}

fn exit_code(status: &ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .expect("an exit status has a code or a signal")
    }
    #[cfg(windows)]
    {
        status.code().expect("a Windows exit status has a code")
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Queued => "queued",
        Status::Running => "running",
        Status::Exited => "exited",
        Status::Killed => "killed",
        Status::Lost => "lost",
    }
}

fn preview(command: &str) -> String {
    truncate(command, COMMAND_PREVIEW_BYTES).replace(['\r', '\n'], " ")
}

fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn wait(seconds: Option<u64>, default: u64) -> Result<Duration> {
    let duration = Duration::from_secs(seconds.unwrap_or(default));
    if duration > WAIT_LIMIT {
        return Err(invalid("wait_s must be between 0 and 45"));
    }
    Ok(duration)
}

fn shell_command(shell: &Path, cwd: &Path, script: &str) -> TreeCommand {
    let args = if cfg!(windows) {
        let script = format!(
            "$OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
             [Console]::OutputEncoding = $OutputEncoding\n\
             [Console]::InputEncoding = $OutputEncoding\n{script}"
        );
        let encoded = STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
        ]
        .into_iter()
        .map(str::to_string)
        .chain([encoded])
        .collect()
    } else {
        vec!["-c".to_string(), script.to_string()]
    };
    TreeCommand {
        program: shell.to_path_buf(),
        args,
        cwd: cwd.to_path_buf(),
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

fn default_shell() -> Option<PathBuf> {
    if cfg!(windows) {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .filter(|path| path.is_absolute())
            .collect();
        dirs.iter()
            .map(|dir| dir.join("pwsh.exe"))
            .find(|path| path.is_file())
            .or_else(|| {
                ["ProgramFiles", "ProgramFiles(x86)"]
                    .into_iter()
                    .filter_map(std::env::var_os)
                    .map(|root| PathBuf::from(root).join("PowerShell/7/pwsh.exe"))
                    .find(|path| path.is_file())
            })
            .or_else(|| {
                let root = PathBuf::from(std::env::var_os("SystemRoot")?);
                let path = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
                path.is_file().then_some(path)
            })
    } else {
        let path = Path::new("/bin/bash");
        path.is_file().then(|| path.to_owned())
    }
}

fn job_error(error: &anyhow::Error) -> ToolError {
    let code = if error.is::<Invalid>() {
        INVALID_ARGUMENT
    } else if let Some(coded) = error.downcast_ref::<Coded>() {
        coded.code
    } else {
        JOB_ERROR
    };
    ToolError::new(code, format!("{error:#}"))
}

#[derive(Debug)]
struct Coded {
    code: &'static str,
    message: String,
}

fn coded(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    Coded {
        code,
        message: message.into(),
    }
    .into()
}

impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Coded {}
