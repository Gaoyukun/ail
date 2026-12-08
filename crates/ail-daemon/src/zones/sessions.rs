use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ail_harness::{
    CONFIG_KNOB_UNAVAILABLE, ConfigKnob, ConfigOption, HarnessAdapter, HarnessDef, HarnessError,
    HarnessSession, InputBlock, McpLaunch, OUTPUT_TAIL_BYTES, OpenSessionRequest, OsProcessTree,
    SESSION_CLOSED, ScriptEngine, SessionConfig, TURN_FAILED, TurnEvent, TurnEventKind, TurnInput,
};
use ail_proto::fam::session as wire;
use ail_proto::{ErrBody, Link, Msg, PROTO_FRAME_TOO_LARGE, Request, encode, hex};
use ail_tools::{MachineDir, MachineSet, ToolCtx};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::daemon::Running;
use crate::error::{INVALID_ARGUMENT, IO};
use crate::projects;
use crate::switch::DAEMON_RESTARTED;
use crate::zones::{Messages, Receive};

mod inject;

pub(crate) const AIL_MCP_ENDPOINT: &str = "AIL_MCP_ENDPOINT";
pub(crate) const AIL_SESSION_AUTH: &str = "AIL_SESSION_AUTH";
const PLUGIN_PLACEHOLDER: &str = "{plugin}";
const STAGING_BYTES: usize = 8;
const HUMAN: &str = "human";
const ENGINE: &str = "engine";
const INPUT_FENCE: &str = "ail-input";
const TURN_ANSWER_WAIT: Duration = Duration::from_secs(10);

type Work = Pin<Box<dyn Future<Output = Result<Msg, ErrBody>> + Send>>;

#[derive(Clone)]
struct Held {
    session: Arc<dyn HarnessSession>,
    interactive: bool,
    cwd: PathBuf,
}

#[derive(Default)]
struct Turns {
    running: HashMap<String, usize>,
    drained: HashSet<String>,
    restarted: HashSet<String>,
}

pub(crate) struct SessionHost {
    held: Mutex<HashMap<String, Held>>,
    turns: watch::Sender<Turns>,
}

impl Default for SessionHost {
    fn default() -> Self {
        Self {
            held: Mutex::default(),
            turns: watch::Sender::new(Turns::default()),
        }
    }
}

struct InFlight {
    running: Arc<Running>,
    session_id: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.running.sessions.turns.send_modify(|turns| {
            let count = turns
                .running
                .get_mut(&self.session_id)
                .expect("an in-flight turn is counted until it is answered");
            *count -= 1;
            if *count == 0 {
                turns.running.remove(&self.session_id);
            }
        });
    }
}

impl SessionHost {
    fn in_flight(running: &Arc<Running>, session_id: &str) -> InFlight {
        running.sessions.turns.send_modify(|turns| {
            *turns.running.entry(session_id.to_string()).or_default() += 1;
        });
        InFlight {
            running: running.clone(),
            session_id: session_id.to_string(),
        }
    }

    fn drained(&self, session_id: &str) -> bool {
        self.turns.borrow().drained.contains(session_id)
    }

    fn get(&self, session_id: &str) -> Result<Held, ErrBody> {
        self.held
            .lock()
            .expect("session host mutex poisoned")
            .get(session_id)
            .cloned()
            .ok_or_else(|| ErrBody::new(SESSION_CLOSED, format!("session {session_id} is not open on this client")))
    }

    fn hold(&self, session_id: &str, held: Held) {
        self.held
            .lock()
            .expect("session host mutex poisoned")
            .insert(session_id.to_string(), held);
    }

    fn release(&self, session_id: &str) {
        self.held
            .lock()
            .expect("session host mutex poisoned")
            .remove(session_id);
    }

    fn drain(&self) -> Vec<(String, Held)> {
        self.held
            .lock()
            .expect("session host mutex poisoned")
            .drain()
            .collect()
    }
}

trait EffectBody: DeserializeOwned + Send + 'static {
    fn effect_id(&self) -> &str;

    fn turn_of(&self) -> Option<&str> {
        None
    }
}

impl EffectBody for wire::Open {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }
}

impl EffectBody for wire::Turn {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn turn_of(&self) -> Option<&str> {
        Some(&self.session_id)
    }
}

impl EffectBody for wire::Cancel {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }
}

impl EffectBody for wire::Close {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }
}

impl EffectBody for wire::Configure {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }
}

pub(crate) fn messages() -> Messages {
    vec![
        (("session", "open"), Receive::Request(|running, request| effect(running, request, open))),
        (("session", "turn"), Receive::Request(|running, request| effect(running, request, turn))),
        (("session", "cancel"), Receive::Request(|running, request| effect(running, request, cancel))),
        (("session", "configure"), Receive::Request(|running, request| effect(running, request, configure))),
        (("session", "close"), Receive::Request(|running, request| effect(running, request, close))),
    ]
}

pub(crate) fn script_adapter(def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
    Ok(Arc::new(ScriptEngine::new(def, Arc::new(OsProcessTree::new()))?))
}

fn effect<B: EffectBody>(running: &Arc<Running>, request: Request, work: fn(Arc<Running>, B, Link) -> Work) {
    let running = running.clone();
    tokio::spawn(async move {
        let body: B = match request.msg.parse() {
            Ok(body) => body,
            Err(err) => return running.answer(request, Err(err.body())),
        };
        let _in_flight = body.turn_of().map(|session_id| SessionHost::in_flight(&running, session_id));
        let effect_id = body.effect_id().to_string();
        let link = request.link().clone();
        let outcome = tokio::select! {
            _ = running.cancel.cancelled() => return,
            outcome = running.ledger.run(&effect_id, || work(running.clone(), body, link)) => outcome,
        };
        running.answer(request, outcome);
    });
}

fn harness_body(err: &HarnessError) -> ErrBody {
    let details = match err {
        HarnessError::CloseFailed { surviving_pids } => Some(json!({ "surviving_pids": surviving_pids })),
        HarnessError::ProtocolError { code, .. } => Some(json!({ "rpc_code": code })),
        _ => None,
    };
    ErrBody {
        code: err.code().to_string(),
        message: err.to_string(),
        details,
    }
}

fn turn_failed(failure: wire::TurnFailure) -> ErrBody {
    ErrBody {
        code: TURN_FAILED.to_string(),
        message: format!("the turn failed: {}", failure.reason),
        details: Some(json!(failure)),
    }
}

fn io_body(context: impl std::fmt::Display, err: impl std::fmt::Display) -> ErrBody {
    ErrBody::new(IO, format!("{context}: {err}"))
}

fn millis(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).expect("a session time fits in u64")
}

fn tail(text: &str) -> String {
    let mut start = text.len().saturating_sub(OUTPUT_TAIL_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

fn single_name(name: &str, what: &str) -> Result<(), ErrBody> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(part)), None) if part == name && !name.contains(['/', '\\']) => Ok(()),
        _ => Err(ErrBody::new(INVALID_ARGUMENT, format!("{what} {name:?} is not a single directory name"))),
    }
}

fn relative(path: &str) -> Result<PathBuf, ErrBody> {
    let parsed = Path::new(path);
    if path.is_empty() || !parsed.components().all(|part| matches!(part, Component::Normal(_))) {
        return Err(ErrBody::new(
            INVALID_ARGUMENT,
            format!("plugin file {path:?} is not a plain relative path"),
        ));
    }
    Ok(parsed.to_path_buf())
}

fn write_snapshot(root: &Path, dir: &Path, staging: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<(), ErrBody> {
    if dir.exists() {
        return Ok(());
    }
    fs::create_dir_all(staging).map_err(|e| io_body(format!("create {}", staging.display()), e))?;
    for (path, bytes) in files {
        let target = staging.join(relative(path)?);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| io_body(format!("create {}", parent.display()), e))?;
        }
        fs::write(&target, bytes).map_err(|e| io_body(format!("write {}", target.display()), e))?;
        let mut permissions = fs::metadata(&target)
            .map_err(|e| io_body(format!("read {}", target.display()), e))?
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&target, permissions)
            .map_err(|e| io_body(format!("make {} read-only", target.display()), e))?;
    }
    match fs::rename(staging, dir) {
        Ok(()) => Ok(()),
        Err(_) if dir.exists() => fs::remove_dir_all(staging)
            .map_err(|e| io_body(format!("remove {} after another open won", staging.display()), e)),
        Err(e) => Err(io_body(format!("move {} to {}", staging.display(), root.display()), e)),
    }
}

async fn materialize(running: &Running, plugin: &wire::PluginFiles) -> Result<PathBuf, ErrBody> {
    single_name(&plugin.plugin, "plugin")?;
    single_name(&plugin.snapshot, "plugin snapshot")?;
    let files = plugin.decode_files().map_err(|e| e.body())?;
    let root = if plugin.plugin == projects::OFFICIAL {
        running.config.state_dir.join(projects::OFFICIAL)
    } else {
        running.config.state_dir.join("plugins").join(&plugin.plugin)
    };
    let dir = root.join(&plugin.snapshot);
    let mut salt = [0u8; STAGING_BYTES];
    getrandom::fill(&mut salt).map_err(|e| io_body("draw a staging name", e))?;
    let staging = root.join(format!(".{}-{}", plugin.snapshot, hex(&salt)));
    let target = dir.clone();
    tokio::task::spawn_blocking(move || write_snapshot(&root, &target, &staging, &files))
        .await
        .map_err(|e| io_body("the plugin materialization task", e))??;
    Ok(dir)
}

fn substitute(def: &mut HarnessDef, dir: &Path) -> Result<(), ErrBody> {
    let dir = dir
        .to_str()
        .ok_or_else(|| ErrBody::new(IO, format!("{} is not UTF-8", dir.display())))?;
    if let Some(Value::Array(argv)) = def.spec.get_mut("argv") {
        for arg in argv.iter_mut() {
            if let Value::String(text) = arg {
                *text = text.replace(PLUGIN_PLACEHOLDER, dir);
            }
        }
    }
    Ok(())
}

fn config_entries(options: &[ConfigOption]) -> Vec<wire::ConfigEntry> {
    options
        .iter()
        .filter_map(|option| {
            let category = match option.knob? {
                ConfigKnob::Mode => wire::ConfigCategory::Mode,
                ConfigKnob::Model => wire::ConfigCategory::Model,
                ConfigKnob::Thinking => wire::ConfigCategory::ThoughtLevel,
            };
            Some(wire::ConfigEntry {
                id: option.id.clone(),
                name: option.name.clone(),
                category,
                current: option.current.clone(),
                options: option
                    .choices
                    .iter()
                    .map(|choice| wire::ConfigChoice {
                        id: choice.id.clone(),
                        name: choice.name.clone(),
                    })
                    .collect(),
            })
        })
        .collect()
}

fn readback(session: &dyn HarnessSession) -> wire::SessionSettings {
    let options = session.current_config();
    let current = |knob: ConfigKnob| {
        options
            .iter()
            .find(|option| option.knob == Some(knob))
            .map(|option| option.current.clone())
    };
    wire::SessionSettings {
        mode: current(ConfigKnob::Mode),
        model: current(ConfigKnob::Model),
        thinking: current(ConfigKnob::Thinking),
    }
}

fn open(running: Arc<Running>, body: wire::Open, _link: Link) -> Work {
    Box::pin(async move {
        let session_id = body.session_id.clone();
        single_name(&session_id, "session id")?;
        if let Ok(held) = running.sessions.get(&session_id) {
            if !held.interactive || held.session.process_alive() {
                return Err(ErrBody::new(
                    INVALID_ARGUMENT,
                    format!("session {session_id} is already open on this client"),
                ));
            }
            close_held(&running, &session_id, held.session.as_ref()).await?;
        }
        let mut def: HarnessDef = serde_json::from_value(body.harness.clone()).map_err(|e| {
            ErrBody::new(INVALID_ARGUMENT, format!("session {session_id} carries no readable harness definition: {e}"))
        })?;
        if let Some(plugin) = &body.plugin {
            let dir = materialize(&running, plugin).await?;
            substitute(&mut def, &dir)?;
        }
        let draft_dir = running.config.state_dir.join("sessions").join(&session_id);
        fs::create_dir_all(&draft_dir).map_err(|e| io_body(format!("create {}", draft_dir.display()), e))?;
        let cwd = match (&body.project, &body.cwd) {
            (Some(project), None) => projects::project_dir(&running.projects_dir, project)?,
            (Some(project), Some(cwd)) => {
                return Err(ErrBody::new(
                    INVALID_ARGUMENT,
                    format!("session {session_id} names both project {project} and cwd {cwd:?}"),
                ));
            }
            (None, Some(cwd)) => {
                let dir = PathBuf::from(cwd);
                if !dir.is_absolute() || !dir.is_dir() {
                    return Err(ErrBody::new(
                        INVALID_ARGUMENT,
                        format!("session {session_id} would work in {cwd:?}, which is not an existing absolute directory here"),
                    ));
                }
                dir
            }
            (None, None) => draft_dir.clone(),
        };
        let adapter = running.config.adapters.select(&def).map_err(|e| harness_body(&e))?;
        let endpoint = running.mcp.addr().to_string();
        let program = std::env::current_exe().map_err(|e| io_body("locate the ail executable", e))?;
        let home = MachineDir {
            name: running.hello.client_name.clone(),
            cwd: cwd
                .to_str()
                .ok_or_else(|| {
                    ErrBody::new(
                        INVALID_ARGUMENT,
                        format!("session {session_id} would work in {}, which is not UTF-8", cwd.display()),
                    )
                })?
                .to_string(),
        };
        let machine_set =
            MachineSet::new(home, body.machines.clone()).map_err(|e| ErrBody::new(&e.code, e.message))?;
        running
            .tools
            .set_resources(&body.resources)
            .map_err(|e| ErrBody::new(&e.code, e.message))?;
        let token = running
            .tokens
            .issue(ToolCtx {
                session_id: session_id.clone(),
                machine_set,
                permissions: body.permissions.iter().cloned().collect(),
            })
            .map_err(|e| ErrBody::new(e.code(), e.message()))?;
        if let Some(tool) = def.spec.get("media_read_tool").and_then(Value::as_str) {
            running.tools.set_media_reader(&session_id, tool, &draft_dir);
        }
        let request = OpenSessionRequest {
            session_id: session_id.clone(),
            cwd: cwd.clone(),
            draft_dir,
            config: SessionConfig {
                mode: body.settings.mode.clone(),
                model: body.settings.model.clone(),
                thinking: body.settings.thinking.clone(),
            },
            resume: body.resume.clone(),
            mcp: McpLaunch {
                program,
                env: BTreeMap::from([
                    (AIL_MCP_ENDPOINT.to_string(), endpoint),
                    (AIL_SESSION_AUTH.to_string(), token),
                ]),
            },
        };
        let session: Arc<dyn HarnessSession> = match adapter.open_session(request).await {
            Ok(session) => Arc::from(session),
            Err(err) => {
                running.tokens.revoke(&session_id);
                running.tools.clear_media_reader(&session_id);
                tracing::warn!(
                    event = "session.open_failed",
                    instance = %running.config.instance,
                    client = %running.hello.client_name,
                    session_id = %session_id,
                    harness = %def.name,
                    code = err.code(),
                    detail = %err,
                );
                return Err(harness_body(&err));
            }
        };
        let capabilities = session.capabilities();
        let opened = wire::Opened {
            external_session_id: session.external_session_id().to_string(),
            cwd: cwd.display().to_string(),
            interactive: adapter.interactive(),
            resume: capabilities.resume,
            images: capabilities.images,
            boot_duration_ms: session.boot_duration_ms(),
            settings: readback(session.as_ref()),
            configs: config_entries(&session.current_config()),
            process_alive: session.process_alive(),
        };
        running.sessions.hold(
            &session_id,
            Held {
                session,
                interactive: opened.interactive,
                cwd,
            },
        );
        tracing::info!(
            event = "session.opened",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            session_id = %session_id,
            harness = %def.name,
            cwd = %opened.cwd,
            boot_duration_ms = opened.boot_duration_ms,
        );
        Msg::new("session", "opened", &opened).map_err(|e| e.body())
    })
}

fn delta_of(event: TurnEventKind) -> Option<(wire::DeltaKind, String)> {
    match event {
        TurnEventKind::TextDelta { text } => Some((wire::DeltaKind::Text, text)),
        TurnEventKind::ThoughtDelta { text } => Some((wire::DeltaKind::Thought, text)),
        TurnEventKind::ToolCallStarted { title, .. } => Some((wire::DeltaKind::Tool, title)),
        _ => None,
    }
}

fn harness_block(block: wire::InputBlock) -> Result<InputBlock, ErrBody> {
    if block.kind == wire::ChatBlockKind::UserMessage && block.origin_kind == HUMAN {
        return match block.content.get("text").and_then(Value::as_str) {
            Some(text) => Ok(InputBlock::Text { text: text.to_string() }),
            None => Err(ErrBody::new(
                INVALID_ARGUMENT,
                format!("a human message block has no text: {}", block.content),
            )),
        };
    }
    let envelope = json!({
        "kind": block.kind.name(),
        "origin_kind": block.origin_kind,
        "summary": block.summary,
        "content": block.content,
    });
    Ok(InputBlock::Text {
        text: format!("```{INPUT_FENCE}\n{envelope}\n```"),
    })
}

fn turn(running: Arc<Running>, body: wire::Turn, link: Link) -> Work {
    Box::pin(async move {
        let Held { session, interactive, cwd } = running.sessions.get(&body.session_id)?;
        let started = Instant::now();
        let injection = match body.inject {
            Some(inject) => inject::context_block(&running, &body.session_id, &cwd, inject).await?,
            None => None,
        };
        let first_text: Arc<OnceLock<u64>> = Arc::new(OnceLock::new());
        let seen = first_text.clone();
        let (session_id, turn_id) = (body.session_id.clone(), body.turn_id.clone());
        let instance = running.config.instance.clone();
        let events_link = link.clone();
        let events = Box::new(move |event: TurnEvent| {
            if matches!(event.event, TurnEventKind::TextDelta { .. }) {
                seen.get_or_init(|| millis(started));
            }
            let Some((kind, text)) = delta_of(event.event) else {
                return;
            };
            let delta = wire::Delta {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                kind,
                text,
            };
            if let Err(err) = Msg::new("session", "delta", &delta).and_then(|msg| events_link.send(msg)) {
                tracing::warn!(
                    event = "session.delta_failed",
                    instance = %instance,
                    session_id = %session_id,
                    turn_id = %turn_id,
                    code = %err.code,
                    detail = %err.message,
                );
            }
        });
        let injected = injection.iter().map(|block| wire::InputBlock {
            kind: block.kind,
            origin_kind: ENGINE.to_string(),
            summary: block.summary.clone(),
            content: block.content.clone(),
        });
        let input = TurnInput {
            turn_id: body.turn_id.clone(),
            human: body.blocks.iter().any(|block| block.origin_kind == HUMAN),
            blocks: injected
                .chain(body.blocks)
                .map(harness_block)
                .collect::<Result<_, _>>()?,
            script_input: body.script_input,
        };
        let result = session.run_turn(input, events).await;
        if result.is_err() && running.sessions.drained(&body.session_id) {
            running.sessions.turns.send_modify(|turns| {
                turns.restarted.insert(body.session_id.clone());
            });
            return Err(ErrBody::new(
                DAEMON_RESTARTED,
                format!(
                    "turn {} of session {} was interrupted: the daemon is restarting for a version switch",
                    body.turn_id, body.session_id
                ),
            ));
        }
        let duration_ms = millis(started);
        let process_alive = session.process_alive();
        let interactive_died = interactive && !process_alive;
        let outcome = match result {
            Ok(outcome) => {
                let end = wire::TurnEnd {
                    stop_reason: outcome.stop_reason,
                    blocks: outcome.blocks,
                    raw: outcome.raw,
                    usage: outcome.usage,
                    context: outcome.context,
                    tool_spans: outcome.tool_spans,
                    report: outcome.report,
                    prompt_resumes: outcome.prompt_resumes,
                    duration_ms,
                    ttft_ms: first_text.get().copied(),
                    process_alive,
                    injection: injection.clone(),
                };
                let msg = Msg::new("session", "turn_end", &end).map_err(|e| e.body())?;
                match encode(0, Some(0), &msg) {
                    Ok(_) => Ok(msg),
                    Err(err) if err.code == PROTO_FRAME_TOO_LARGE => Err(turn_failed(wire::TurnFailure {
                        reason: "output_too_large".to_string(),
                        exit_code: None,
                        signal: None,
                        output_tail: tail(&end.raw),
                        duration_ms,
                        process_alive,
                        injection,
                    })),
                    Err(err) => Err(err.body()),
                }
            }
            Err(HarnessError::TurnFailed {
                reason,
                exit_code,
                signal,
                output_tail,
            }) => Err(turn_failed(wire::TurnFailure {
                reason,
                exit_code,
                signal,
                output_tail,
                duration_ms,
                process_alive,
                injection,
            })),
            Err(err) => Err(harness_body(&err)),
        };
        if interactive_died && !running.sessions.drained(&body.session_id) {
            exited(&running, &link, &body.session_id, session.process_tree_pids());
        }
        outcome
    })
}

fn cancel(running: Arc<Running>, body: wire::Cancel, _link: Link) -> Work {
    Box::pin(async move {
        let held = running.sessions.get(&body.session_id)?;
        held.session.cancel_turn().await.map_err(|e| harness_body(&e))?;
        Msg::ok("session").map_err(|e| e.body())
    })
}

async fn reconfigure(held: &Held, body: &wire::Configure) -> Result<Vec<wire::ConfigEntry>, ErrBody> {
    let knob = held
        .session
        .current_config()
        .into_iter()
        .find(|option| option.id == body.config_id)
        .and_then(|option| option.knob)
        .ok_or_else(|| {
            ErrBody::new(
                CONFIG_KNOB_UNAVAILABLE,
                format!(
                    "session {} has no mode, model or thought_level option {:?}",
                    body.session_id, body.config_id
                ),
            )
        })?;
    let options = held
        .session
        .set_config(knob, body.value.clone())
        .await
        .map_err(|e| harness_body(&e))?;
    Ok(config_entries(&options))
}

fn configure(running: Arc<Running>, body: wire::Configure, _link: Link) -> Work {
    Box::pin(async move {
        let held = running.sessions.get(&body.session_id)?;
        match reconfigure(&held, &body).await {
            Ok(configs) => {
                tracing::info!(
                    event = "session.configured",
                    instance = %running.config.instance,
                    client = %running.hello.client_name,
                    session_id = %body.session_id,
                    effect_id = %body.effect_id,
                    config_id = %body.config_id,
                    value = %body.value,
                );
                Msg::new("session", "ok", &wire::Configured { configs }).map_err(|e| e.body())
            }
            Err(err) => {
                tracing::warn!(
                    event = "session.configure_failed",
                    instance = %running.config.instance,
                    client = %running.hello.client_name,
                    session_id = %body.session_id,
                    effect_id = %body.effect_id,
                    config_id = %body.config_id,
                    value = %body.value,
                    code = %err.code,
                    detail = %err.message,
                );
                Err(err)
            }
        }
    })
}

async fn close_held(running: &Running, session_id: &str, session: &dyn HarnessSession) -> Result<Vec<u32>, ErrBody> {
    running.tokens.revoke(session_id);
    running.tools.clear_media_reader(session_id);
    match session.close().await {
        Ok(report) => {
            running.sessions.release(session_id);
            tracing::info!(
                event = "session.closed",
                instance = %running.config.instance,
                client = %running.hello.client_name,
                session_id,
                killed_pids = %json!(report.killed_pids),
            );
            Ok(report.killed_pids)
        }
        Err(HarnessError::SessionClosed) => {
            running.sessions.release(session_id);
            tracing::info!(
                event = "session.closed",
                instance = %running.config.instance,
                client = %running.hello.client_name,
                session_id,
                killed_pids = %json!([]),
                detail = "the harness had already closed it when its process exited",
            );
            Ok(Vec::new())
        }
        Err(err) => {
            tracing::error!(
                event = "session.close_failed",
                instance = %running.config.instance,
                client = %running.hello.client_name,
                session_id,
                code = err.code(),
                surviving_pids = %json!(session.process_tree_pids()),
                detail = %err,
            );
            Err(harness_body(&err))
        }
    }
}

fn close(running: Arc<Running>, body: wire::Close, _link: Link) -> Work {
    Box::pin(async move {
        let held = running.sessions.get(&body.session_id)?;
        let killed_pids = close_held(&running, &body.session_id, held.session.as_ref()).await?;
        Msg::new("session", "closed", &wire::Closed { killed_pids }).map_err(|e| e.body())
    })
}

pub(crate) struct Drained {
    pub(crate) closed: Vec<String>,
    pub(crate) failed: Vec<String>,
}

pub(crate) async fn drain(running: &Running, link: &Link) -> Drained {
    let held = running.sessions.drain();
    running.sessions.turns.send_modify(|turns| {
        turns.drained.extend(held.iter().map(|(session_id, _)| session_id.clone()));
    });
    let mut drained = Drained {
        closed: Vec::new(),
        failed: Vec::new(),
    };
    for (session_id, held) in held {
        let closed = close_held(running, &session_id, held.session.as_ref()).await;
        tracing::info!(
            event = "session.shutdown_closed",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            session_id = %session_id,
            ok = closed.is_ok(),
        );
        match closed {
            Ok(_) => drained.closed.push(session_id),
            Err(err) => drained.failed.push(format!(
                "session {session_id}: {}: {}; surviving pids {}",
                err.code,
                err.message,
                json!(held.session.process_tree_pids())
            )),
        }
    }
    let mut turns = running.sessions.turns.subscribe();
    let answered = tokio::time::timeout(TURN_ANSWER_WAIT, turns.wait_for(|turns| turns.running.is_empty()))
        .await
        .is_ok();
    if !answered {
        let open: Vec<String> = running.sessions.turns.borrow().running.keys().cloned().collect();
        drained.failed.push(format!(
            "the in-flight turns of sessions {} were not answered within {} s",
            json!(open),
            TURN_ANSWER_WAIT.as_secs()
        ));
    }
    let (restarted, unanswered) = {
        let turns = running.sessions.turns.borrow();
        (turns.restarted.clone(), turns.running.keys().cloned().collect::<HashSet<String>>())
    };
    for session_id in &drained.closed {
        if !restarted.contains(session_id) && !unanswered.contains(session_id) {
            exited(running, link, session_id, Vec::new());
        }
    }
    running.sessions.turns.send_modify(|turns| {
        turns.drained.clear();
        turns.restarted.clear();
    });
    drained
}

fn exited(running: &Running, link: &Link, session_id: &str, surviving_pids: Vec<u32>) {
    let exited = wire::Exited {
        session_id: session_id.to_string(),
        exit_code: None,
        signal: None,
        output_tail: String::new(),
        surviving_pids,
    };
    if let Err(err) = Msg::new("session", "exited", &exited).and_then(|msg| link.send(msg)) {
        tracing::warn!(
            event = "session.exited_unsent",
            instance = %running.config.instance,
            session_id,
            code = %err.code,
            detail = %err.message,
        );
    }
}

pub(crate) async fn shutdown(running: &Running) -> Drained {
    let mut drained = Drained {
        closed: Vec::new(),
        failed: Vec::new(),
    };
    for (session_id, held) in running.sessions.drain() {
        let closed = close_held(running, &session_id, held.session.as_ref()).await;
        tracing::info!(
            event = "session.shutdown_closed",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            session_id = %session_id,
            ok = closed.is_ok(),
        );
        match closed {
            Ok(_) => drained.closed.push(session_id),
            Err(err) => drained.failed.push(format!(
                "session {session_id}: {}: {}; surviving pids {}",
                err.code,
                err.message,
                json!(held.session.process_tree_pids())
            )),
        }
    }
    drained
}
