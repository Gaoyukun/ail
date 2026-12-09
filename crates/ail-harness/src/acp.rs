mod def;
mod peer;
mod prep;
mod reply;
mod transport;
mod wire;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, EnvVariable, ImageContent, LoadSessionRequest, McpServer,
    McpServerStdio, NewSessionRequest, PromptRequest, PromptResponse, ResumeSessionRequest,
    SessionConfigOption, SessionConfigOptionValue, SetSessionConfigOptionRequest,
    StopReason as AcpStopReason, TextContent, Usage as AcpUsage,
};
use ail_proto::fam::session::{StopReason, Usage};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::time::{Instant, sleep_until, timeout};

use crate::adapter::{
    CloseReport, ConfigKnob, ConfigOption, HarnessAdapter, HarnessDef, HarnessSession, InputBlock,
    OpenSessionRequest, SessionCapabilities, TurnEvents, TurnInput, TurnOutcome,
};
use crate::error::HarnessError;
use crate::process::{ProcessTree, TreeCommand};

pub use def::{
    ALLOW_MCP_SERVER_ENV, ALLOW_READ_DIR_ENV, ALLOW_READ_TOOL_ENV, ALLOW_TOOLS_ENV, AcpHarnessDef,
    MCP_ENDPOINT_ENV, PrepStep, PromptErrorResume, ResumeMethod, SESSION_AUTH_ENV, SESSION_CWD,
    SessionFile, UsageCostMode,
};
use peer::{Peer, RpcFailure};
use wire::{Wire, micro_usd, normalize_options};

const EXIT_AFTER_DISCONNECT: Duration = Duration::from_secs(5);
const INVALID_PARAMS: i64 = -32602;
const SUMMARY_CHARS: usize = 200;

pub struct AcpAdapter {
    harness: String,
    def: Arc<AcpHarnessDef>,
    tree: Arc<dyn ProcessTree>,
    instance: String,
}

struct Established {
    external: String,
    options: Vec<ConfigOption>,
    capabilities: SessionCapabilities,
    adapter_version: String,
}

impl AcpAdapter {
    pub fn new(
        def: &HarnessDef,
        tree: Arc<dyn ProcessTree>,
        instance: impl Into<String>,
    ) -> Result<AcpAdapter, HarnessError> {
        Ok(AcpAdapter {
            harness: def.name.clone(),
            def: Arc::new(AcpHarnessDef::parse(def)?),
            tree,
            instance: instance.into(),
        })
    }

    async fn open(&self, request: OpenSessionRequest) -> Result<AcpSession, HarnessError> {
        let started = Instant::now();
        let cwd = draft_dir(&request.draft_dir)?;
        if !request.mcp.program.is_absolute() {
            return Err(boot(format!(
                "the MCP shim {} is not an absolute path",
                request.mcp.program.display()
            )));
        }
        let cwd_text = cwd.display().to_string();
        let fill = |text: &str| text.replace(SESSION_CWD, &cwd_text);
        let mut env: BTreeMap<String, String> = self
            .def
            .env
            .iter()
            .filter(|(name, _)| !is_allow_name(name))
            .map(|(name, value)| (name.clone(), fill(value)))
            .collect();
        put_path_first(&mut env, &request.mcp.program)?;
        let mut env_json = self.def.env_json.clone();
        if let Err(failure) =
            prep::prepare(&self.def, &*self.tree, &cwd, &mut env, &mut env_json).await
        {
            tracing::error!(
                event = "harness.prep_failed",
                instance = %self.instance,
                session_id = %request.session_id,
                harness = %self.harness,
                step = %failure.step,
                reason = %failure.reason,
            );
            return Err(boot(format!(
                "prep step {} failed: {}",
                failure.step, failure.reason
            )));
        }
        for (name, value) in &env_json {
            let text = serde_json::to_string(value)
                .map_err(|e| boot(format!("encode env_json {name}: {e}")))?;
            env.insert(name.clone(), text);
        }
        let mut env_remove = Vec::new();
        match &self.def.media_read_tool {
            Some(tool) => {
                env.insert(ALLOW_READ_TOOL_ENV.to_string(), tool.clone());
                env.insert(ALLOW_READ_DIR_ENV.to_string(), cwd_text.clone());
            }
            None => {
                env_remove.push(ALLOW_READ_TOOL_ENV.to_string());
                env_remove.push(ALLOW_READ_DIR_ENV.to_string());
            }
        }
        for name in [ALLOW_MCP_SERVER_ENV, ALLOW_TOOLS_ENV] {
            if !env.keys().any(|key| same_name(key, name)) {
                env_remove.push(name.to_string());
            }
        }
        let command = TreeCommand {
            program: PathBuf::from(fill(&self.def.program)),
            args: self.def.args.iter().map(|arg| fill(arg)).collect(),
            cwd: cwd.clone(),
            env,
            env_remove,
        };
        let wire = Arc::new(Wire::new(
            request.session_id.clone(),
            self.instance.clone(),
            self.def.config_ids.clone(),
        ));
        let hidden: Vec<String> = request.mcp.env.values().cloned().collect();
        let peer = Peer::spawn(
            &*self.tree,
            &command,
            Arc::clone(&wire),
            self.def.reject_option_id_preference.clone(),
            &hidden,
        )
        .await
        .map_err(|e| boot(format!("start {}: {e}", command.program.display())))?;
        let established = match self.establish(&peer, &wire, &request, &cwd).await {
            Ok(established) => established,
            Err(error) => {
                if let Err(surviving_pids) = peer.adapter.close().await {
                    tracing::error!(
                        event = "harness.open_cleanup_failed",
                        instance = %self.instance,
                        session_id = %request.session_id,
                        harness = %self.harness,
                        error = %error,
                        surviving_pids = ?surviving_pids,
                    );
                    return Err(HarnessError::CloseFailed { surviving_pids });
                }
                return Err(error);
            }
        };
        let boot_ms = elapsed_ms(started);
        tracing::info!(
            event = "harness.boot",
            instance = %self.instance,
            session_id = %request.session_id,
            harness = %self.harness,
            adapter_version = %established.adapter_version,
            boot_ms,
            resumed = request.resume.is_some(),
        );
        Ok(AcpSession {
            session: request.session_id,
            instance: self.instance.clone(),
            def: Arc::clone(&self.def),
            external: established.external,
            capabilities: established.capabilities,
            boot_ms,
            peer,
            wire,
            state: Mutex::new(State {
                config: established.options,
                turn: None,
                closed: false,
                cost_micro: 0,
            }),
            lifecycle: AsyncMutex::new(()),
        })
    }

    async fn establish(
        &self,
        peer: &Peer,
        wire: &Wire,
        request: &OpenSessionRequest,
        cwd: &Path,
    ) -> Result<Established, HarnessError> {
        let initialize = match peer.initialize().await {
            Ok(initialize) => initialize,
            Err(failure) => return Err(boot_failure(peer, "initialize", failure).await),
        };
        let agent = &initialize.agent_capabilities;
        let capabilities = SessionCapabilities {
            resume: agent.session_capabilities.resume.is_some() || agent.load_session,
            images: agent.prompt_capabilities.image,
        };
        let adapter_version = initialize
            .agent_info
            .as_ref()
            .map_or_else(String::new, |info| info.version.clone());
        let env = request
            .mcp
            .env
            .iter()
            .map(|(name, value)| EnvVariable::new(name.clone(), value.clone()))
            .collect();
        let servers = vec![McpServer::Stdio(
            McpServerStdio::new("ail", request.mcp.program.clone()).env(env),
        )];
        let meta = self.def.session_new_meta.clone();
        let (external, options) = match &request.resume {
            None => {
                let mut new = NewSessionRequest::new(cwd).mcp_servers(servers);
                new.meta = meta;
                let reply = match peer.rpc(peer.cx.send_request(new).block_task()).await {
                    Ok(reply) => reply,
                    Err(failure) => return Err(boot_failure(peer, "session/new", failure).await),
                };
                (reply.session_id.to_string(), reply.config_options)
            }
            Some(id) => {
                let resume = agent.session_capabilities.resume.is_some();
                let method = match self.def.resume_method {
                    ResumeMethod::ResumeSession if resume => ResumeMethod::ResumeSession,
                    ResumeMethod::LoadSession if agent.load_session => ResumeMethod::LoadSession,
                    _ if resume => ResumeMethod::ResumeSession,
                    _ if agent.load_session => ResumeMethod::LoadSession,
                    _ => return Err(HarnessError::ResumeUnsupported),
                };
                let options = match method {
                    ResumeMethod::ResumeSession => {
                        let mut resume =
                            ResumeSessionRequest::new(id.clone(), cwd).mcp_servers(servers);
                        resume.meta = meta;
                        match peer.rpc(peer.cx.send_request(resume).block_task()).await {
                            Ok(reply) => reply.config_options,
                            Err(failure) => {
                                return Err(boot_failure(peer, "session/resume", failure).await);
                            }
                        }
                    }
                    ResumeMethod::LoadSession => {
                        let mut load = LoadSessionRequest::new(id.clone(), cwd).mcp_servers(servers);
                        load.meta = meta;
                        wire.begin_loading();
                        let reply = peer.rpc(peer.cx.send_request(load).block_task()).await;
                        wire.end_loading();
                        match reply {
                            Ok(reply) => reply.config_options,
                            Err(failure) => {
                                return Err(boot_failure(peer, "session/load", failure).await);
                            }
                        }
                    }
                };
                (id.clone(), options)
            }
        };
        let mut options = match options {
            Some(options) => normalize(&options, wire)?,
            None => wire.take_config().unwrap_or_default(),
        };
        for knob in ConfigKnob::ORDER {
            let wanted = match knob {
                ConfigKnob::Mode => request
                    .config
                    .mode
                    .as_deref()
                    .or(self.def.default_mode.as_deref()),
                _ => request.config.get(knob),
            };
            let Some(value) = wanted else {
                continue;
            };
            options = set_option(peer, wire, &external, &options, knob, value, true).await?;
        }
        Ok(Established {
            external,
            options,
            capabilities,
            adapter_version,
        })
    }
}

impl HarnessAdapter for AcpAdapter {
    fn harness_id(&self) -> &str {
        &self.harness
    }

    fn interactive(&self) -> bool {
        true
    }

    fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> BoxFuture<'_, Result<Box<dyn HarnessSession>, HarnessError>> {
        Box::pin(async move {
            let session = self.open(request).await?;
            Ok(Box::new(session) as Box<dyn HarnessSession>)
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum Stop {
    Cancelled { at: Instant },
    Closed,
}

struct State {
    config: Vec<ConfigOption>,
    turn: Option<watch::Sender<Option<Stop>>>,
    closed: bool,
    cost_micro: u64,
}

struct AcpSession {
    session: String,
    instance: String,
    def: Arc<AcpHarnessDef>,
    external: String,
    capabilities: SessionCapabilities,
    boot_ms: u64,
    peer: Peer,
    wire: Arc<Wire>,
    state: Mutex<State>,
    lifecycle: AsyncMutex<()>,
}

struct TurnSlot<'a>(&'a Mutex<State>);

impl Drop for TurnSlot<'_> {
    fn drop(&mut self) {
        self.0.lock().expect("acp session mutex poisoned").turn = None;
    }
}

struct Prompted {
    response: Option<PromptResponse>,
    resumes: u32,
}

impl AcpSession {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("acp session mutex poisoned")
    }

    async fn turn(&self, input: TurnInput, events: TurnEvents) -> Result<TurnOutcome, HarnessError> {
        let mut stop = {
            let mut state = self.state();
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            if state.turn.is_some() {
                return Err(HarnessError::TurnAlreadyActive);
            }
            let (sender, receiver) = watch::channel(None);
            state.turn = Some(sender);
            receiver
        };
        let _slot = TurnSlot(&self.state);
        if let Some(exit) = self.peer.adapter.exited() {
            return Err(HarnessError::TurnFailed {
                reason: "process_exited".to_string(),
                exit_code: exit.code,
                signal: exit.signal,
                output_tail: self.peer.adapter.output_tail().await,
            });
        }
        if !self.capabilities.images
            && input
                .blocks
                .iter()
                .any(|block| matches!(block, InputBlock::Image { .. }))
        {
            return Err(HarnessError::TurnFailed {
                reason: "images_unsupported".to_string(),
                exit_code: None,
                signal: None,
                output_tail: String::new(),
            });
        }
        let turn_id = input.turn_id;
        let content = input
            .blocks
            .into_iter()
            .map(|block| match block {
                InputBlock::Text { text } => ContentBlock::Text(TextContent::new(text)),
                InputBlock::Image { mime_type, data } => {
                    ContentBlock::Image(ImageContent::new(data, mime_type))
                }
            })
            .collect();
        let cumulative = self.def.usage_cost_mode == UsageCostMode::CumulativeSessionUsd;
        let cost_base = cumulative.then(|| self.state().cost_micro);
        self.wire
            .begin_turn(Arc::new(events), Instant::now(), cost_base);
        let prompted = self.prompt(content, &mut stop).await;
        let turn = self.wire.end_turn().expect("the running turn owns the wire");
        if let Some(config) = self.wire.take_config() {
            self.state().config = config;
        }
        let prompted = prompted?;
        let cancelled_by_user = matches!(*stop.borrow(), Some(Stop::Cancelled { .. }));
        let stop_reason = match prompted.response.as_ref().map(|r| r.stop_reason) {
            None => StopReason::Cancelled,
            Some(AcpStopReason::EndTurn) => StopReason::EndTurn,
            Some(AcpStopReason::MaxTokens) => StopReason::MaxTokens,
            Some(AcpStopReason::MaxTurnRequests) => StopReason::MaxTurnRequests,
            Some(AcpStopReason::Refusal) => StopReason::Refusal,
            Some(AcpStopReason::Cancelled)
                if turn.permission_rejected
                    && self.def.reject_permission_may_cancel_turn
                    && !cancelled_by_user =>
            {
                StopReason::PermissionRejected
            }
            Some(AcpStopReason::Cancelled) => StopReason::Cancelled,
            Some(other) => {
                return Err(HarnessError::ProtocolError {
                    code: 0,
                    message: format!("session/prompt ended with an unknown stop reason {other:?}"),
                });
            }
        };
        let cost_microusd = match (cost_base, turn.cost_usd) {
            (Some(base), Some(amount)) => {
                let micro = micro_usd(amount);
                self.state().cost_micro = micro;
                Some(micro.saturating_sub(base))
            }
            _ => None,
        };
        let usage = normalize_usage(
            prompted.response.and_then(|response| response.usage),
            self.def.reasoning_tokens_exposed,
            cost_microusd,
        );
        let reply = reply::split(&turn.raw, summary);
        match &reply.fence {
            Some(Ok(state)) => tracing::info!(
                event = "session.report_split",
                instance = %self.instance,
                session_id = %self.session,
                turn_id = %turn_id,
                state = %state,
                blocks = reply.blocks.len(),
            ),
            Some(Err(error)) => tracing::warn!(
                event = "session.report_invalid",
                instance = %self.instance,
                session_id = %self.session,
                turn_id = %turn_id,
                detail = %error,
            ),
            None => {}
        }
        Ok(TurnOutcome {
            stop_reason,
            blocks: reply.blocks,
            raw: turn.raw,
            usage,
            context: turn.context,
            tool_spans: turn.spans,
            report: reply.report,
            prompt_resumes: prompted.resumes,
        })
    }

    async fn prompt(
        &self,
        content: Vec<ContentBlock>,
        stop: &mut watch::Receiver<Option<Stop>>,
    ) -> Result<Prompted, HarnessError> {
        let rule = self.def.prompt_error_resume.as_ref();
        let mut content = content;
        let mut resumes = 0u32;
        let mut progress_at: Option<u64> = None;
        loop {
            let request = PromptRequest::new(self.external.clone(), content);
            let sent = self.peer.rpc(self.peer.cx.send_request(request).block_task());
            let failure = match self.wait_prompt(sent, stop).await? {
                Ok(response) => {
                    return Ok(Prompted {
                        response: Some(response),
                        resumes,
                    });
                }
                Err(failure) => failure,
            };
            if failure.disconnected {
                return Err(self.process_failure().await);
            }
            let matched = rule.filter(|rule| resumable(rule, &failure));
            if matched.is_some() && stop.borrow().is_some() {
                return Ok(Prompted {
                    response: None,
                    resumes,
                });
            }
            let progress = self.wire.progress();
            let Some(rule) = matched.filter(|_| progress_at.is_none_or(|at| progress > at)) else {
                let mut message = failure.describe();
                if resumes > 0 {
                    message.push_str(&format!(
                        "; automatic continuation was sent {resumes} time(s) before this error"
                    ));
                }
                return Err(HarnessError::ProtocolError {
                    code: failure.code,
                    message,
                });
            };
            resumes += 1;
            progress_at = Some(progress);
            tracing::info!(
                event = "harness.prompt_resumed",
                instance = %self.instance,
                session_id = %self.session,
                code = failure.code,
                resumes,
            );
            content = vec![ContentBlock::Text(TextContent::new(rule.message.clone()))];
        }
    }

    fn watchdog_deadline(&self) -> Option<(Instant, bool)> {
        let snap = self.wire.watchdog()?;
        let report_grace = (self.def.zombie_report_grace_ms > 0)
            .then(|| Duration::from_millis(self.def.zombie_report_grace_ms));
        let idle_limit = (self.def.turn_idle_timeout_ms > 0)
            .then(|| Duration::from_millis(self.def.turn_idle_timeout_ms));
        if snap.tools_active {
            let recheck = match (report_grace, idle_limit) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }?;
            return Some((Instant::now() + recheck, false));
        }
        if snap.report_ready
            && let Some(grace) = report_grace
        {
            return Some((snap.last_activity + grace, true));
        }
        idle_limit.map(|limit| (snap.last_activity + limit, false))
    }

    async fn wait_prompt(
        &self,
        sent: impl Future<Output = Result<PromptResponse, RpcFailure>>,
        stop: &mut watch::Receiver<Option<Stop>>,
    ) -> Result<Result<PromptResponse, RpcFailure>, HarnessError> {
        tokio::pin!(sent);
        let grace = Duration::from_millis(self.def.cancel_grace_ms);
        loop {
            let deadline = match *stop.borrow_and_update() {
                Some(Stop::Closed) => return Err(HarnessError::SessionClosed),
                Some(Stop::Cancelled { at }) => Some(at + grace),
                None => None,
            };
            let watchdog = if deadline.is_none() {
                self.watchdog_deadline()
            } else {
                None
            };
            let expired = async {
                match deadline {
                    Some(deadline) => sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            let watchdog_expired = async {
                match watchdog {
                    Some((at, _)) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                result = &mut sent => return Ok(result),
                changed = stop.changed() => {
                    changed.expect("the running turn keeps its stop sender");
                }
                () = expired => return Err(self.grace_expired().await),
                () = watchdog_expired => {
                    if let Some((due_at, harvest_report)) = self.watchdog_deadline()
                        && Instant::now() >= due_at
                        && let Some(snap) = self.wire.watchdog()
                        && !snap.tools_active
                    {
                        if harvest_report && snap.report_ready {
                            tracing::warn!(
                                event = "harness.zombie_report_harvested",
                                instance = %self.instance,
                                session_id = %self.session,
                                zombie_report_grace_ms = self.def.zombie_report_grace_ms,
                            );
                            let _ = self.peer.cx.send_notification(CancelNotification::new(self.external.clone()));
                            self.close_tree().await?;
                            let synthesized: PromptResponse = serde_json::from_value(serde_json::json!({
                                "stopReason": "end_turn"
                            }))
                            .expect("valid end_turn PromptResponse");
                            return Ok(Ok(synthesized));
                        }
                        if !harvest_report {
                            return Err(self.idle_timed_out().await);
                        }
                    }
                }
                _ = self.peer.adapter.wait_exit() => {
                    self.close_tree().await?;
                    return Ok(sent.await);
                }
            }
        }
    }

    async fn idle_timed_out(&self) -> HarnessError {
        tracing::warn!(
            event = "harness.turn_idle_timeout",
            instance = %self.instance,
            session_id = %self.session,
            turn_idle_timeout_ms = self.def.turn_idle_timeout_ms,
        );
        let output_tail = self.peer.adapter.output_tail().await;
        match self.close_tree().await {
            Ok(_) => {
                let exit = self.peer.adapter.exited();
                HarnessError::TurnFailed {
                    reason: "timeout".to_string(),
                    exit_code: exit.as_ref().and_then(|exit| exit.code),
                    signal: exit.as_ref().and_then(|exit| exit.signal),
                    output_tail,
                }
            }
            Err(error) => error,
        }
    }

    async fn grace_expired(&self) -> HarnessError {
        tracing::warn!(
            event = "harness.cancel_grace_expired",
            instance = %self.instance,
            session_id = %self.session,
            cancel_grace_ms = self.def.cancel_grace_ms,
        );
        let output_tail = self.peer.adapter.output_tail().await;
        match self.close_tree().await {
            Ok(_) => {
                let exit = self.peer.adapter.exited();
                HarnessError::TurnFailed {
                    reason: "cancel_grace_expired".to_string(),
                    exit_code: exit.as_ref().and_then(|exit| exit.code),
                    signal: exit.as_ref().and_then(|exit| exit.signal),
                    output_tail,
                }
            }
            Err(error) => error,
        }
    }

    async fn process_failure(&self) -> HarnessError {
        let exit = timeout(EXIT_AFTER_DISCONNECT, self.peer.adapter.wait_exit()).await;
        let output_tail = self.peer.adapter.output_tail().await;
        match exit {
            Ok(exit) => match self.close_tree().await {
                Ok(_) => HarnessError::TurnFailed {
                    reason: "process_exited".to_string(),
                    exit_code: exit.code,
                    signal: exit.signal,
                    output_tail,
                },
                Err(error) => error,
            },
            Err(_) => HarnessError::TurnFailed {
                reason: "connection_lost".to_string(),
                exit_code: None,
                signal: None,
                output_tail,
            },
        }
    }

    async fn close_tree(&self) -> Result<CloseReport, HarnessError> {
        let _lifecycle = self.lifecycle.lock().await;
        if self.state().closed {
            return Ok(CloseReport::default());
        }
        let killed_pids = self.tree_pids();
        match self.peer.adapter.close().await {
            Ok(()) => {
                self.state().closed = true;
                Ok(CloseReport { killed_pids })
            }
            Err(surviving_pids) => {
                tracing::error!(
                    event = "harness.close_failed",
                    instance = %self.instance,
                    session_id = %self.session,
                    surviving_pids = ?surviving_pids,
                );
                Err(HarnessError::CloseFailed { surviving_pids })
            }
        }
    }

    fn tree_pids(&self) -> Vec<u32> {
        match self.peer.adapter.pids() {
            Ok(pids) => pids,
            Err(e) => {
                tracing::error!(
                    event = "harness.tree_unreadable",
                    instance = %self.instance,
                    session_id = %self.session,
                    pid = self.peer.adapter.pid,
                    error = %e,
                );
                vec![self.peer.adapter.pid]
            }
        }
    }

    async fn cancel(&self) -> Result<(), HarnessError> {
        {
            let state = self.state();
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            let Some(turn) = state.turn.as_ref() else {
                return Ok(());
            };
            if turn.borrow().is_some() {
                return Ok(());
            }
            turn.send_replace(Some(Stop::Cancelled { at: Instant::now() }));
        }
        self.peer
            .cx
            .send_notification(CancelNotification::new(self.external.clone()))
            .map_err(|e| HarnessError::ProtocolError {
                code: i64::from(i32::from(e.code)),
                message: format!("session/cancel: {}", self.peer.adapter.redact(&e.message)),
            })
    }

    async fn close(&self) -> Result<CloseReport, HarnessError> {
        {
            let state = self.state();
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            if let Some(turn) = state.turn.as_ref() {
                turn.send_replace(Some(Stop::Closed));
            }
        }
        self.close_tree().await
    }

    async fn configure(
        &self,
        knob: ConfigKnob,
        value: String,
    ) -> Result<Vec<ConfigOption>, HarnessError> {
        let _lifecycle = self.lifecycle.lock().await;
        let options = {
            let mut state = self.state();
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            if let Some(config) = self.wire.take_config() {
                state.config = config;
            }
            state.config.clone()
        };
        let options = set_option(
            &self.peer,
            &self.wire,
            &self.external,
            &options,
            knob,
            &value,
            false,
        )
        .await?;
        self.state().config = options.clone();
        Ok(options)
    }
}

impl HarnessSession for AcpSession {
    fn external_session_id(&self) -> &str {
        &self.external
    }

    fn capabilities(&self) -> SessionCapabilities {
        self.capabilities
    }

    fn boot_duration_ms(&self) -> u64 {
        self.boot_ms
    }

    fn process_alive(&self) -> bool {
        if self.state().closed {
            return false;
        }
        self.peer.adapter.exited().is_none() || !self.tree_pids().is_empty()
    }

    fn process_tree_pids(&self) -> Vec<u32> {
        self.tree_pids()
    }

    fn current_config(&self) -> Vec<ConfigOption> {
        let mut state = self.state();
        if let Some(config) = self.wire.take_config() {
            state.config = config;
        }
        state.config.clone()
    }

    fn set_config(
        &self,
        knob: ConfigKnob,
        value: String,
    ) -> BoxFuture<'_, Result<Vec<ConfigOption>, HarnessError>> {
        Box::pin(self.configure(knob, value))
    }

    fn run_turn(
        &self,
        input: TurnInput,
        events: TurnEvents,
    ) -> BoxFuture<'_, Result<TurnOutcome, HarnessError>> {
        Box::pin(self.turn(input, events))
    }

    fn cancel_turn(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(self.cancel())
    }

    fn close(&self) -> BoxFuture<'_, Result<CloseReport, HarnessError>> {
        Box::pin(AcpSession::close(self))
    }
}

fn boot(reason: String) -> HarnessError {
    HarnessError::BootFailed { reason }
}

async fn boot_failure(peer: &Peer, stage: &str, failure: RpcFailure) -> HarnessError {
    if failure.disconnected {
        let exit = timeout(EXIT_AFTER_DISCONNECT, peer.adapter.wait_exit()).await;
        let tail = peer.adapter.output_tail().await;
        let how = match exit {
            Ok(exit) => format!("exited (code {:?}, signal {:?})", exit.code, exit.signal),
            Err(_) => "closed its output".to_string(),
        };
        return boot(format!(
            "{} {how} during {stage}: {}; output tail: {tail}",
            peer.adapter.program,
            failure.describe()
        ));
    }
    if failure.code == 0 {
        return boot(format!("{stage}: {}", failure.describe()));
    }
    HarnessError::ProtocolError {
        code: failure.code,
        message: format!("{stage}: {}", failure.describe()),
    }
}

fn normalize(options: &[SessionConfigOption], wire: &Wire) -> Result<Vec<ConfigOption>, HarnessError> {
    let value = serde_json::to_value(options).map_err(|e| HarnessError::ProtocolError {
        code: 0,
        message: format!("encode configOptions: {e}"),
    })?;
    normalize_options(Some(&value), wire.config_ids()).map_err(|message| {
        HarnessError::ProtocolError { code: 0, message }
    })
}

async fn set_option(
    peer: &Peer,
    wire: &Wire,
    external: &str,
    options: &[ConfigOption],
    knob: ConfigKnob,
    value: &str,
    booting: bool,
) -> Result<Vec<ConfigOption>, HarnessError> {
    let option = options
        .iter()
        .find(|option| option.knob == Some(knob))
        .ok_or(HarnessError::ConfigKnobUnavailable { knob })?;
    let invalid = || HarnessError::InvalidConfigValue {
        knob,
        value: value.to_string(),
    };
    if !option.choices.iter().any(|choice| choice.id == value) {
        return Err(invalid());
    }
    let request = SetSessionConfigOptionRequest::new(
        external.to_string(),
        option.id.clone(),
        SessionConfigOptionValue::value_id(value.to_string()),
    );
    let reply = match peer.rpc(peer.cx.send_request(request).block_task()).await {
        Ok(reply) => reply,
        Err(failure) if failure.code == INVALID_PARAMS => return Err(invalid()),
        Err(failure) if booting => {
            return Err(boot_failure(peer, "session/set_config_option", failure).await);
        }
        Err(failure) => {
            return Err(HarnessError::ProtocolError {
                code: failure.code,
                message: format!("session/set_config_option: {}", failure.describe()),
            });
        }
    };
    let updated = normalize(&reply.config_options, wire)?;
    let applied = updated
        .iter()
        .any(|item| item.id == option.id && item.current == value);
    if !applied {
        return Err(invalid());
    }
    Ok(updated)
}

fn resumable(rule: &PromptErrorResume, failure: &RpcFailure) -> bool {
    if failure.code != rule.code {
        return false;
    }
    let Some(Value::Object(data)) = &failure.data else {
        return false;
    };
    rule.error_data
        .iter()
        .all(|(key, value)| data.get(key) == Some(value))
}

fn normalize_usage(
    usage: Option<AcpUsage>,
    reasoning_exposed: bool,
    cost_microusd: Option<u64>,
) -> Option<Usage> {
    let usage = usage.filter(|usage| {
        usage.total_tokens > 0
            || usage.input_tokens > 0
            || usage.output_tokens > 0
            || usage.thought_tokens.is_some_and(|n| n > 0)
            || usage.cached_read_tokens.is_some_and(|n| n > 0)
            || usage.cached_write_tokens.is_some_and(|n| n > 0)
    });
    if usage.is_none() && cost_microusd.is_none() {
        return None;
    }
    Some(match usage {
        Some(usage) => Usage {
            input_tokens: Some(usage.input_tokens),
            cache_read_tokens: usage.cached_read_tokens,
            cache_write_tokens: usage.cached_write_tokens,
            output_tokens: Some(usage.output_tokens),
            reasoning_tokens: if reasoning_exposed {
                usage.thought_tokens
            } else {
                None
            },
            cost_microusd,
        },
        None => Usage {
            cost_microusd,
            ..Usage::default()
        },
    })
}

fn summary(raw: &str) -> String {
    let line = raw.lines().find(|line| !line.trim().is_empty()).unwrap_or("");
    line.trim().chars().take(SUMMARY_CHARS).collect()
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).expect("boot time fits in u64")
}

fn draft_dir(cwd: &Path) -> Result<PathBuf, HarnessError> {
    let cwd = std::path::absolute(cwd)
        .map_err(|e| boot(format!("resolve the session draft directory {}: {e}", cwd.display())))?;
    if !cwd.is_dir() {
        return Err(boot(format!(
            "the session draft directory {} is not a directory",
            cwd.display()
        )));
    }
    Ok(cwd.components().collect())
}

fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn is_allow_name(name: &str) -> bool {
    same_name(name, ALLOW_READ_TOOL_ENV) || same_name(name, ALLOW_READ_DIR_ENV)
}

fn put_path_first(env: &mut BTreeMap<String, String>, shim: &Path) -> Result<(), HarnessError> {
    let dir = shim
        .parent()
        .ok_or_else(|| boot(format!("the MCP shim {} has no directory", shim.display())))?;
    let inherited = env
        .iter()
        .find(|(name, _)| same_name(name, "PATH"))
        .map(|(_, value)| OsString::from(value))
        .or_else(|| std::env::var_os("PATH"));
    env.retain(|name, _| !same_name(name, "PATH"));
    let dirs =
        std::iter::once(dir.to_path_buf()).chain(inherited.iter().flat_map(std::env::split_paths));
    let path = std::env::join_paths(dirs)
        .map_err(|e| boot(format!("build PATH with {}: {e}", dir.display())))?;
    let path = path
        .into_string()
        .map_err(|_| boot("PATH is not Unicode".to_string()))?;
    env.insert("PATH".to_string(), path);
    Ok(())
}
