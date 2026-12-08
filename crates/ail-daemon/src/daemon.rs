use std::collections::{BTreeMap, HashMap};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use ail_harness::OsProcessTree;
use ail_proto::{
    CLIENT_UNKNOWN, ClientConfig, ConfigPush, DialTarget, EffectLedger, ErrBody, HarnessInfo,
    Hello, Identity, Inbound, Link, LinkConfig, Msg, NOT_IMPLEMENTED, PROTO_DECODE_ERROR,
    ProtoError, Request, Welcome, connect, offered_range,
};
use ail_tools::{JobHost, JobHostConfig, ToolHost};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::config::{self, DaemonConfig, DaemonToml, IDENTITY_DIR};
use crate::dir::{self, DirLock};
use crate::error::{DaemonError, INVALID_ARGUMENT};
use crate::mcp::{LinkDesk, McpEndpoint};
use crate::probe::{self, NODE};
use crate::project_git::ProjectGit;
use crate::projects::{self, CONFIG_MAX_BYTES};
use crate::switch::{self, Switching};
use crate::terminal::Terminals;
use crate::tokens::SessionTokens;
use crate::ui_build::{self, BuildError, NODE_RANGE, UI_NODE_NOT_FOUND};
use crate::ui_upload::{self, Bundle, Found, Source};
use crate::zones::sessions::SessionHost;
use crate::zones::{self, Receive};

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const EFFECTS_KEPT: usize = 256;
const JOBS_DIR: &str = "jobs";

pub struct Daemon;

fn claim_joined(
    state_dir: &Path,
    instance: &str,
) -> Result<(DirLock, DaemonToml, Identity), DaemonError> {
    let lock = dir::claim(state_dir, instance)?;
    let toml = config::read_toml(state_dir)?;
    let identity = config::read_identity(state_dir)?;
    Ok((lock, toml, identity))
}

pub(crate) fn home_text(home: Option<&Path>) -> Result<String, DaemonError> {
    let home = home.ok_or_else(|| {
        DaemonError::new(
            INVALID_ARGUMENT,
            "the operating system reports no home directory for the user running the daemon",
        )
    })?;
    if !home.is_absolute() {
        return Err(DaemonError::new(
            INVALID_ARGUMENT,
            format!("the daemon's home directory {} is not an absolute path", home.display()),
        ));
    }
    home.to_str().map(str::to_string).ok_or_else(|| {
        DaemonError::new(
            INVALID_ARGUMENT,
            format!("the daemon's home directory {} is not UTF-8", home.display()),
        )
    })
}

pub(crate) fn hello(
    client_name: String,
    capabilities: Vec<String>,
    harnesses: Vec<HarnessInfo>,
    home: String,
) -> Hello {
    Hello {
        proto: offered_range(),
        binary: VERSION.to_string(),
        client_name,
        os: env::consts::OS.to_string(),
        arch: env::consts::ARCH.to_string(),
        capabilities,
        harnesses,
        switch_id: None,
        home,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonExit {
    Stopped,
    Switching,
}

pub struct DaemonHandle {
    client_name: String,
    cancel: CancellationToken,
    task: Option<JoinHandle<Result<DaemonExit, DaemonError>>>,
    result: Option<Result<DaemonExit, DaemonError>>,
}

#[derive(Default)]
struct Pusher {
    main: Option<String>,
    seen: Option<BTreeMap<String, String>>,
    uploaded: BTreeMap<String, String>,
    retries: BTreeMap<String, Retry>,
}

struct Retry {
    bundle: Bundle,
    delay: Duration,
    at: Instant,
}

pub(crate) struct Running {
    pub(crate) config: DaemonConfig,
    pub(crate) target: DialTarget,
    pub(crate) hello: Hello,
    pub(crate) switching: Switching,
    pub(crate) projects_dir: PathBuf,
    pub(crate) cancel: CancellationToken,
    pub(crate) ledger: EffectLedger,
    pub(crate) project_git: ProjectGit,
    pusher: StdMutex<Pusher>,
    wake: Notify,
    messages: HashMap<(&'static str, &'static str), Receive>,
    pub(crate) tokens: SessionTokens,
    pub(crate) sessions: SessionHost,
    pub(crate) terminals: Arc<Terminals>,
    pub(crate) tools: Arc<ToolHost>,
    desk: Arc<LinkDesk>,
    pub(crate) mcp: McpEndpoint,
}

impl Daemon {
    pub fn received_messages() -> Vec<(&'static str, &'static str)> {
        let mut keys: Vec<_> = zones::messages().into_keys().collect();
        keys.sort_unstable();
        keys
    }

    pub fn preflight(state_dir: &Path, instance: &str) -> Result<(), DaemonError> {
        claim_joined(state_dir, instance).map(drop)
    }

    pub async fn start(config: DaemonConfig) -> Result<DaemonHandle, DaemonError> {
        let home = home_text(config.home.as_deref())?;
        let state_dir = config.state_dir.clone();
        let instance = config.instance.clone();
        let harness_programs = config.harness_programs.clone();
        let supervised = config.supervised;
        let (lock, toml, identity, probed, switching) = tokio::task::spawn_blocking(move || {
            let (lock, toml, identity) = claim_joined(&state_dir, &instance)?;
            let switching = Switching::load(&state_dir, supervised)?;
            let probed = probe::probe(&instance, &harness_programs);
            Ok::<_, DaemonError>((lock, toml, identity, probed, switching))
        })
        .await
        .map_err(|e| DaemonError::io("start the daemon", e))??;
        let hello = hello(toml.client_name.clone(), probed.capabilities, probed.harnesses, home);
        tracing::info!(
            event = "daemon.started",
            instance = %config.instance,
            client = %hello.client_name,
            desk = %toml.desk,
            state_dir = %config.state_dir.display(),
            capabilities = %hello.capabilities.join(","),
            supervised = config.supervised,
            switch_trial = switching.trial().unwrap_or_default(),
        );
        let tokens = SessionTokens::new();
        let jobs_config = JobHostConfig::new(
            config.state_dir.join(JOBS_DIR),
            Arc::new(OsProcessTree::new()),
            config.instance.clone(),
        );
        let jobs = tokio::task::spawn_blocking(move || JobHost::open(jobs_config))
            .await
            .map_err(|e| DaemonError::io("open the job host", e))?
            .map_err(|e| DaemonError::io("open the job host", e))?;
        let tools = Arc::new(ToolHost::new(jobs));
        let desk = Arc::new(LinkDesk::new());
        let mcp = McpEndpoint::start(
            config.instance.clone(),
            tokens.clone(),
            tools.clone(),
            desk.clone(),
        )
        .await?;
        let cancel = CancellationToken::new();
        let running = Arc::new(Running {
            target: DialTarget {
                desk: toml.desk,
                identity,
            },
            hello,
            switching,
            projects_dir: toml.projects_dir,
            cancel: cancel.clone(),
            ledger: EffectLedger::new(EFFECTS_KEPT),
            project_git: ProjectGit::new(config.instance.clone(), toml.client_name.clone()),
            pusher: StdMutex::new(Pusher::default()),
            wake: Notify::new(),
            messages: zones::messages(),
            tokens,
            sessions: SessionHost::default(),
            terminals: Arc::new(Terminals::new(
                config.instance.clone(),
                toml.client_name.clone(),
                config.pty_gate.clone(),
            )),
            tools,
            desk,
            mcp,
            config,
        });
        let task = tokio::spawn(async move {
            let sweeping = running.cancel.child_token();
            let maintenance = tokio::spawn({
                let jobs = running.tools.jobs().clone();
                let sweeping = sweeping.clone();
                async move { jobs.maintain(sweeping).await }
            });
            let outcome = running.clone().run().await;
            running.terminals.stop_all(true).await;
            sweeping.cancel();
            zones::sessions::shutdown(&running).await;
            if let Err(err) = running.tools.jobs().shutdown().await {
                tracing::error!(
                    event = "job.shutdown_failed",
                    instance = %running.config.instance,
                    code = %err.code,
                    detail = %err.message,
                );
            }
            if let Err(err) = maintenance.await {
                tracing::error!(
                    event = "job.shutdown_failed",
                    instance = %running.config.instance,
                    code = "IO",
                    detail = %err,
                );
            }
            running.mcp.shutdown().await;
            drop(lock);
            outcome.map(|()| match running.switching.exiting() {
                true => DaemonExit::Switching,
                false => DaemonExit::Stopped,
            })
        });
        Ok(DaemonHandle {
            client_name: toml.client_name,
            cancel,
            task: Some(task),
            result: None,
        })
    }
}

impl DaemonHandle {
    pub fn client_name(&self) -> &str {
        &self.client_name
    }

    pub async fn wait(&mut self) -> Result<DaemonExit, DaemonError> {
        if let Some(task) = self.task.as_mut() {
            let outcome = match task.await {
                Ok(outcome) => outcome,
                Err(e) => Err(DaemonError::io("the daemon task", e)),
            };
            self.task = None;
            self.result = Some(outcome);
        }
        self.result
            .clone()
            .expect("a finished daemon task records its result")
    }

    pub async fn shutdown(mut self) -> Result<DaemonExit, DaemonError> {
        self.cancel.cancel();
        self.wait().await
    }
}

impl Running {
    fn link_config(&self) -> LinkConfig {
        let mut config =
            LinkConfig::new(self.config.instance.clone(), self.hello.client_name.clone());
        config.heartbeat = self.config.heartbeat;
        config.request_timeout = self.config.request_timeout;
        config
    }

    fn left(&self, reason: &str, detail: &str) {
        tracing::info!(
            event = "daemon.left",
            instance = %self.config.instance,
            client = %self.hello.client_name,
            reason,
            detail,
        );
    }

    async fn run(self: Arc<Self>) -> Result<(), DaemonError> {
        let mut backoff = self.config.reconnect_min;
        let identity = self.config.state_dir.join(IDENTITY_DIR);
        loop {
            let probe = identity.clone();
            let present = tokio::task::spawn_blocking(move || probe.try_exists())
                .await
                .map_err(|e| DaemonError::io(format!("check {}", identity.display()), e))?
                .map_err(|e| DaemonError::io(format!("check {}", identity.display()), e))?;
            if !present {
                self.left(
                    "identity_removed",
                    &format!("{} no longer exists", identity.display()),
                );
                return Ok(());
            }
            let linked = tokio::select! {
                _ = self.cancel.cancelled() => return Ok(()),
                linked = self.link() => linked,
            };
            let delay = match linked {
                Ok(link) => {
                    switch::welcomed(&self, &link).await?;
                    if !self.serve(link).await {
                        return Ok(());
                    }
                    backoff = self.config.reconnect_min;
                    backoff
                }
                Err(err) if err.remote && err.code == CLIENT_UNKNOWN => {
                    switch::hello_refused(&self, &err).await?;
                    self.left("revoked", &err.message);
                    return Ok(());
                }
                Err(err) if err.remote => {
                    switch::hello_refused(&self, &err).await?;
                    tracing::warn!(
                        event = "link.rejected",
                        instance = %self.config.instance,
                        client = %self.hello.client_name,
                        side = "daemon",
                        code = %err.code,
                        detail = %err.message,
                    );
                    return Err(err.into());
                }
                Err(err) => {
                    tracing::warn!(
                        event = "link.dial_failed",
                        instance = %self.config.instance,
                        client = %self.hello.client_name,
                        desk = %self.target.desk,
                        code = %err.code,
                        detail = %err.message,
                        retry_ms = u64::try_from(backoff.as_millis()).expect("backoff fits in u64"),
                    );
                    let delay = backoff;
                    backoff = (backoff * 2).min(self.config.reconnect_max);
                    delay
                }
            };
            tokio::select! {
                _ = self.cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }

    async fn link(&self) -> Result<Link, ProtoError> {
        let transport = self.config.dialer.dial(&self.target).await?;
        let mut hello = self.hello.clone();
        hello.switch_id = self.switching.trial();
        let (link, welcome) = connect(transport, hello, self.link_config()).await?;
        if let Err(err) = self.take_welcome(&welcome) {
            link.close(&err.message).await;
            return Err(err);
        }
        Ok(link)
    }

    fn take_welcome(&self, welcome: &Welcome) -> Result<(), ProtoError> {
        let config: ClientConfig = serde_json::from_value(Value::Object(welcome.config.clone()))
            .map_err(|e| {
                ProtoError::new(PROTO_DECODE_ERROR, format!("the welcome carries no readable client config: {e}"))
                    .at("link", "welcome")
            })?;
        let main = config
            .projects
            .into_iter()
            .find(|project| projects::is_main(&project.kind))
            .map(|project| project.name);
        *self.pusher.lock().expect("pusher mutex poisoned") = Pusher { main, ..Pusher::default() };
        Ok(())
    }

    async fn serve(self: &Arc<Self>, link: Link) -> bool {
        let mut incoming = link.incoming();
        self.desk.attach(Some(link.clone()));
        self.tools.jobs().attach(link.clone());
        let stop = self.cancel.child_token();
        let pusher = tokio::spawn(self.clone().push_loop(link.clone(), stop.clone()));
        let keep_running = loop {
            let next = tokio::select! {
                _ = self.cancel.cancelled() => {
                    link.close("the daemon is shutting down").await;
                    break false;
                }
                next = incoming.next() => next,
            };
            match next {
                None => break true,
                Some(inbound) => self.receive(inbound),
            }

        };
        let tools = self.tools.clone();
        let discarded = tokio::task::spawn_blocking(move || tools.copies().discard_all())
            .await
            .expect("copy discard worker panicked");
        if discarded > 0 {
            tracing::info!(
                event = "tool.copy_discarded",
                instance = %self.config.instance,
                client = %self.hello.client_name,
                transfers = discarded,
                reason = "the link to the Desk dropped",
            );
        }
        self.desk.attach(None);
        self.terminals.stop_all(false).await;
        self.tools.jobs().detach();
        stop.cancel();
        if let Err(err) = pusher.await {
            tracing::error!(
                event = "config.pusher_failed",
                instance = %self.config.instance,
                client = %self.hello.client_name,
                detail = %err,
            );
        }
        keep_running
    }

    fn receive(self: &Arc<Self>, inbound: Inbound) {
        let key = match &inbound {
            Inbound::Request(request) => (request.msg.fam(), request.msg.t()),
            Inbound::Oneway(msg) => (msg.fam(), msg.t()),
        };
        match (self.messages.get(&key), inbound) {
            (Some(Receive::Request(handle)), Inbound::Request(request)) => handle(self, request),
            (Some(Receive::Oneway(handle)), Inbound::Oneway(msg)) => handle(self, msg),
            (_, Inbound::Request(request)) => self.unhandled(request),
            (_, Inbound::Oneway(msg)) => {
                tracing::warn!(
                    event = "link.unhandled",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    fam = msg.fam(),
                    t = msg.t(),
                );
            }
        }
    }

    pub(crate) fn follow_main(&self, main: String) {
        *self.pusher.lock().expect("pusher mutex poisoned") = Pusher {
            main: Some(main),
            ..Pusher::default()
        };
        self.wake.notify_one();
    }

    pub(crate) fn answer(&self, request: Request, outcome: Result<Msg, ErrBody>) {
        let sent = match outcome {
            Ok(msg) => request.reply(msg),
            Err(body) => request.fail(body),
        };
        if let Err(err) = sent {
            tracing::warn!(
                event = "link.reply_failed",
                instance = %self.config.instance,
                client = %self.hello.client_name,
                code = %err.code,
                detail = %err,
            );
        }
    }

    fn unhandled(&self, request: Request) {
        let body = ErrBody::new(
            NOT_IMPLEMENTED,
            format!(
                "the daemon has no handler for {}.{}",
                request.msg.fam(),
                request.msg.t()
            ),
        );
        self.answer(request, Err(body));
    }

    async fn push_loop(self: Arc<Self>, link: Link, stop: CancellationToken) {
        let mut tick = tokio::time::interval(self.config.config_poll);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let retry = self.next_retry();
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tick.tick() => {}
                _ = self.wake.notified() => {}
                _ = until(retry) => {}
            }
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = self.push_and_retry(&link) => {}
            }
        }
    }

    async fn push_and_retry(&self, link: &Link) {
        self.push_if_changed(link).await;
        self.retry_uploads().await;
    }

    fn next_retry(&self) -> Option<Instant> {
        let pusher = self.pusher.lock().expect("pusher mutex poisoned");
        pusher.retries.values().map(|retry| retry.at).min()
    }

    async fn push_if_changed(&self, link: &Link) {
        let (main, seen) = {
            let pusher = self.pusher.lock().expect("pusher mutex poisoned");
            (pusher.main.clone(), pusher.seen.clone())
        };
        let Some(main) = main else {
            return;
        };
        let git = self.config.git.clone();
        let dir = self.projects_dir.clone();
        let scan_main = main.clone();
        let scanned = tokio::task::spawn_blocking(move || {
            if let Some(seen) = &seen {
                let names: Vec<String> = seen.keys().cloned().collect();
                if &projects::fingerprint(&*git, &dir, &names) == seen {
                    return None;
                }
            }
            Some(projects::collect(&*git, &dir, &scan_main))
        })
        .await;
        let collected = match scanned {
            Ok(Some(collected)) => collected,
            Ok(None) => return,
            Err(err) => {
                tracing::error!(
                    event = "config.collect_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %main,
                    detail = %err,
                );
                return;
            }
        };
        self.pusher.lock().expect("pusher mutex poisoned").seen = Some(collected.heads.clone());
        for problem in &collected.problems {
            tracing::warn!(
                event = "config.collect_problem",
                instance = %self.config.instance,
                client = %self.hello.client_name,
                project = %main,
                detail = %problem,
            );
        }
        let bytes = collected.bytes();
        if bytes > CONFIG_MAX_BYTES {
            tracing::error!(
                event = "config.too_large",
                instance = %self.config.instance,
                client = %self.hello.client_name,
                project = %main,
                bytes,
                limit = CONFIG_MAX_BYTES,
            );
            return;
        }
        let files = collected.files.len();
        let msg = match Msg::new("project", "config_push", ConfigPush::new(collected.commits, &collected.files)) {
            Ok(msg) => msg,
            Err(err) => {
                tracing::error!(
                    event = "config.push_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    code = %err.code,
                    detail = %err,
                );
                return;
            }
        };
        match link.request(msg).await {
            Ok(_) => {
                tracing::info!(
                    event = "config.pushed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %main,
                    files,
                    bytes,
                );
                self.upload_ui(collected.files).await;
            }
            Err(err) => {
                if !err.remote {
                    self.pusher.lock().expect("pusher mutex poisoned").seen = None;
                }
                let details = err.details.as_ref().map(Value::to_string);
                tracing::warn!(
                    event = "config.push_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %main,
                    code = %err.code,
                    detail = %err.message,
                    details = details.as_deref(),
                );
            }
        }
    }

    async fn upload_ui(&self, files: BTreeMap<String, Vec<u8>>) {
        let git = self.config.git.clone();
        let dir = self.projects_dir.clone();
        let found = match tokio::task::spawn_blocking(move || ui_upload::bundles(&*git, &dir, &files)).await {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    event = "ui.upload_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    detail = %err,
                );
                return;
            }
        };
        self.pusher.lock().expect("pusher mutex poisoned").retries.clear();
        for item in found {
            let bundle = match item {
                Found::Problem { project, detail } => {
                    tracing::warn!(
                        event = "ui.upload_failed",
                        instance = %self.config.instance,
                        client = %self.hello.client_name,
                        project = %project,
                        detail = %detail,
                    );
                    continue;
                }
                Found::Source { project, path, files } => match self.build_ui(&project, &path, files).await {
                    Some(bundle) => bundle,
                    None => continue,
                },
                Found::Bundle(bundle) => bundle,
            };
            let known = {
                let pusher = self.pusher.lock().expect("pusher mutex poisoned");
                pusher.uploaded.get(&bundle.plugin) == Some(&bundle.sha256)
            };
            if !known {
                self.send_ui(bundle, None).await;
            }
        }
    }

    async fn build_ui(&self, project: &str, path: &str, files: BTreeMap<String, Vec<u8>>) -> Option<Bundle> {
        let built = if self.hello.capabilities.iter().any(|capability| capability == NODE) {
            ui_build::build(&self.config.state_dir, &self.config.node, project, files).await
        } else {
            Err(BuildError {
                code: UI_NODE_NOT_FOUND,
                message: format!(
                    "this client reported no node capability (no node and npm on its PATH when the daemon started); the main repository client builds {project}/{path} with Node {NODE_RANGE} and npm: install them there and restart the daemon"
                ),
            })
        };
        let files = match built {
            Ok(files) => files,
            Err(err) => {
                tracing::warn!(
                    event = "ui.build_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %project,
                    path = %path,
                    code = %err.code,
                    detail = %err.message,
                );
                return None;
            }
        };
        match ui_upload::pack(project, path, &files, Source::ClientBuild) {
            Ok(bundle) => {
                if let Err(reason) = ui_build::check_built(&files) {
                    tracing::warn!(
                        event = "ui.plugin_rejected",
                        instance = %self.config.instance,
                        client = %self.hello.client_name,
                        project = %project,
                        plugin = %bundle.plugin,
                        reason = %reason,
                    );
                    return None;
                }
                tracing::info!(
                    event = "ui.built",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %project,
                    path = %path,
                    plugin = %bundle.plugin,
                    sha256 = %bundle.sha256,
                    files = files.len(),
                );
                Some(bundle)
            }
            Err(detail) => {
                tracing::warn!(
                    event = "ui.upload_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %project,
                    detail = %detail,
                );
                None
            }
        }
    }

    async fn send_ui(&self, bundle: Bundle, delay: Option<Duration>) {
        match ui_upload::upload(&self.target, &bundle).await {
            Ok(build) => {
                tracing::info!(
                    event = "ui.uploaded",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %bundle.project,
                    plugin = %bundle.plugin,
                    source = bundle.source.name(),
                    sha256 = %bundle.sha256,
                    build = %build,
                );
                self.pusher
                    .lock()
                    .expect("pusher mutex poisoned")
                    .uploaded
                    .insert(bundle.plugin, bundle.sha256);
            }
            Err(err) => {
                let delay = err
                    .retry
                    .then(|| delay.map_or(self.config.reconnect_min, |delay| (delay * 2).min(self.config.reconnect_max)));
                tracing::warn!(
                    event = "ui.upload_failed",
                    instance = %self.config.instance,
                    client = %self.hello.client_name,
                    project = %bundle.project,
                    plugin = %bundle.plugin,
                    source = bundle.source.name(),
                    detail = %err.detail,
                    retry_ms = delay.map(|delay| u64::try_from(delay.as_millis()).expect("retry delay fits in u64")),
                );
                if let Some(delay) = delay {
                    let at = Instant::now() + delay;
                    let plugin = bundle.plugin.clone();
                    self.pusher
                        .lock()
                        .expect("pusher mutex poisoned")
                        .retries
                        .insert(plugin, Retry { bundle, delay, at });
                }
            }
        }
    }

    async fn retry_uploads(&self) {
        let now = Instant::now();
        let due: Vec<Retry> = {
            let mut pusher = self.pusher.lock().expect("pusher mutex poisoned");
            let plugins: Vec<String> = pusher
                .retries
                .iter()
                .filter(|(_, retry)| retry.at <= now)
                .map(|(plugin, _)| plugin.clone())
                .collect();
            plugins
                .iter()
                .filter_map(|plugin| pusher.retries.remove(plugin))
                .collect()
        };
        for retry in due {
            self.send_ui(retry.bundle, Some(retry.delay)).await;
        }
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
