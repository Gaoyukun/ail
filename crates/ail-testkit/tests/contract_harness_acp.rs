use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ail_harness::{
    AcpAdapter, AdapterKind, ConfigKnob, HarnessAdapter, HarnessDef, HarnessError,
    HarnessSession, InputBlock, McpLaunch, OpenSessionRequest, OsProcessTree, ProcessTree,
    SessionConfig, TreeCommand, TreeProcess, TurnEvent, TurnEventKind, TurnInput, TurnOutcome,
};
use ail_testkit::{FaultProcessTree, contract_yaml, temp_dir};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, sleep};

const MOCK: &str = env!("CARGO_BIN_EXE_mock-acp-agent");
const INSTANCE: &str = "dev-contract-harness-acp";

struct Spawn {
    command: TreeCommand,
    files: BTreeMap<String, Option<String>>,
    git: bool,
}

struct Recorder {
    inner: Arc<dyn ProcessTree>,
    watch: Vec<String>,
    spawns: Arc<Mutex<Vec<Spawn>>>,
}

impl ProcessTree for Recorder {
    fn spawn(&self, command: &TreeCommand) -> std::io::Result<TreeProcess> {
        let files = self
            .watch
            .iter()
            .map(|path| (path.clone(), fs::read_to_string(command.cwd.join(path)).ok()))
            .collect();
        self.spawns.lock().unwrap().push(Spawn {
            command: command.clone(),
            files,
            git: command.cwd.join(".git").is_dir(),
        });
        self.inner.spawn(command)
    }
}

struct Case {
    id: String,
    data: Value,
    root: PathBuf,
    draft: PathBuf,
    ail: PathBuf,
    wire_log: PathBuf,
    spawns: Arc<Mutex<Vec<Spawn>>>,
    adapter: AcpAdapter,
}

type Events = Arc<Mutex<Vec<TurnEvent>>>;

fn sink(events: &Events) -> ail_harness::TurnEvents {
    let events = Arc::clone(events);
    Box::new(move |event| events.lock().unwrap().push(event))
}

fn input(text: &str) -> TurnInput {
    TurnInput {
        turn_id: "turn".to_string(),
        human: true,
        blocks: vec![InputBlock::Text {
            text: text.to_string(),
        }],
        script_input: None,
    }
}

fn yaml_json(value: &serde_yaml::Value) -> Value {
    serde_json::to_value(value).expect("contract YAML converts to JSON")
}

impl Case {
    fn new(data: Value, root: &Path) -> Case {
        let id = data["id"].as_str().expect("case id").to_string();
        let draft = root.join("draft");
        fs::create_dir_all(&draft).unwrap();
        let ail = root
            .join("bin")
            .join(format!("ail{}", std::env::consts::EXE_SUFFIX));
        let wire_log = root.join("wire.jsonl");
        let scenario_path = root.join("scenario.json");
        let mut scenario = data.get("agent").cloned().unwrap_or_else(|| json!({}));
        scenario["wire_log"] = json!(wire_log.display().to_string());
        let fault = data.get("process_tree") == Some(&json!("fault_survivor"));
        if fault {
            scenario["linger_on_eof"] = json!(true);
        }
        fs::write(&scenario_path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        let mut spec = Map::new();
        spec.insert("program".to_string(), json!(MOCK));
        let mut env = Map::new();
        env.insert(
            "MOCK_ACP_SCENARIO".to_string(),
            json!(scenario_path.display().to_string()),
        );
        if let Some(Value::Object(def)) = data.get("def") {
            for (key, value) in def {
                match (key.as_str(), value) {
                    ("env", Value::Object(extra)) => env.extend(extra.clone()),
                    _ => {
                        spec.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        spec.insert("env".to_string(), Value::Object(env));
        let def = HarnessDef {
            kind: AdapterKind::Acp,
            name: format!("mock-{id}"),
            spec,
        };
        let watch = data
            .pointer("/expect/files_before_spawn")
            .and_then(Value::as_object)
            .map(|files| files.keys().cloned().collect())
            .unwrap_or_default();
        let inner: Arc<dyn ProcessTree> = if fault {
            Arc::new(FaultProcessTree)
        } else {
            Arc::new(OsProcessTree::new())
        };
        let spawns = Arc::new(Mutex::new(Vec::new()));
        let tree = Arc::new(Recorder {
            inner,
            watch,
            spawns: Arc::clone(&spawns),
        });
        let adapter = AcpAdapter::new(&def, tree, INSTANCE).expect("case def parses");
        Case {
            id,
            data,
            root: root.to_path_buf(),
            draft,
            ail,
            wire_log,
            spawns,
            adapter,
        }
    }

    fn request(&self, resume: Option<String>) -> OpenSessionRequest {
        let request = self.data.get("request").cloned().unwrap_or_else(|| json!({}));
        let config: SessionConfig = request
            .get("config")
            .map(|config| serde_json::from_value(config.clone()).expect("case config"))
            .unwrap_or_default();
        OpenSessionRequest {
            session_id: format!("s-{}", self.id),
            cwd: self.draft.clone(),
            draft_dir: self.draft.clone(),
            config,
            resume: resume.or_else(|| request["resume"].as_str().map(str::to_string)),
            mcp: McpLaunch {
                program: self.ail.clone(),
                env: BTreeMap::from([
                    ("AIL_MCP_ENDPOINT".to_string(), "127.0.0.1:9".to_string()),
                    ("AIL_SESSION_AUTH".to_string(), "contract-session-auth".to_string()),
                ]),
            },
        }
    }

    fn wire(&self) -> Vec<Value> {
        fs::read_to_string(&self.wire_log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("wire log line is JSON"))
            .collect()
    }

    fn fill(&self, text: &str) -> String {
        text.replace("<draft>", &self.draft.display().to_string())
            .replace("<ail 所在目录>", &self.ail.parent().unwrap().display().to_string())
            .replace("<ail>", &self.ail.display().to_string())
    }

    fn agent_spawn<T>(&self, read: impl FnOnce(&Spawn) -> T) -> T {
        let spawns = self.spawns.lock().unwrap();
        let spawn = spawns
            .iter()
            .rev()
            .find(|spawn| spawn.command.program == Path::new(MOCK))
            .expect("the agent was spawned");
        read(spawn)
    }
}

fn method_frames<'a>(wire: &'a [Value], method: &str) -> Vec<&'a Value> {
    wire.iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some(method))
        .collect()
}

fn set_config_lines(frames: &[Value]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame["method"] == "session/set_config_option")
        .map(|frame| {
            format!(
                "session/set_config_option {}={}",
                frame["params"]["configId"].as_str().unwrap_or("?"),
                frame["params"]["value"].as_str().unwrap_or("?")
            )
        })
        .collect()
}

fn walk<'a>(mut value: &'a Value, path: &str) -> Option<Value> {
    let parts: Vec<&str> = path.split('.').collect();
    for (index, part) in parts.iter().enumerate() {
        if *part == "env_names" && index + 1 == parts.len() {
            let names = value
                .get("env")?
                .as_array()?
                .iter()
                .filter_map(|item| item["name"].as_str().map(|name| json!(name)))
                .collect();
            return Some(Value::Array(names));
        }
        let (key, position) = match part.split_once('[') {
            Some((key, rest)) => (key, rest.trim_end_matches(']').parse::<usize>().ok()),
            None => (*part, None),
        };
        value = value.get(key)?;
        if let Some(position) = position {
            value = value.get(position)?;
        }
    }
    Some(value.clone())
}

fn wire_value(wire: &[Value], path: &str) -> Option<Value> {
    for tag in ["request_permission", "elicitation_create"] {
        if let Some(rest) = path.strip_prefix(&format!("{tag}.response.")) {
            let frame = wire.iter().find(|frame| {
                frame.get("method").is_none()
                    && frame["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with(&format!("{tag}-")))
            })?;
            return walk(&frame["result"], rest);
        }
    }
    let (method, rest) = if let Some(rest) = path.strip_prefix("session/") {
        let (name, rest) = rest.split_once('.')?;
        (format!("session/{name}"), rest)
    } else {
        let (name, rest) = path.split_once('.')?;
        (name.to_string(), rest)
    };
    let frame = method_frames(wire, &method).into_iter().next()?;
    walk(frame, rest)
}

fn stop_name(outcome: &TurnOutcome) -> String {
    serde_json::to_value(outcome.stop_reason)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

fn event_name(event: &TurnEvent) -> &'static str {
    match event.event {
        TurnEventKind::TextDelta { .. } => "TextDelta",
        TurnEventKind::ThoughtDelta { .. } => "ThoughtDelta",
        TurnEventKind::ToolCallStarted { .. } => "ToolCallStarted",
        TurnEventKind::ToolCallUpdated { .. } => "ToolCallUpdated",
        TurnEventKind::UsageUpdate { .. } => "UsageUpdate",
        TurnEventKind::PermissionHandled { .. } => "PermissionHandled",
        TurnEventKind::ElicitationRejected { .. } => "ElicitationRejected",
        TurnEventKind::ConfigOptionUpdated { .. } => "ConfigOptionUpdated",
        TurnEventKind::HistoryReplay { .. } => "HistoryReplay",
    }
}

fn usage_matches(outcome: &TurnOutcome, expected: &Value) -> Result<(), String> {
    let actual = serde_json::to_value(&outcome.usage).unwrap();
    for (field, want) in expected.as_object().ok_or("usage expectation is a mapping")? {
        let got = actual.get(field).cloned().unwrap_or(Value::Null);
        if &got != want {
            return Err(format!("usage {field} = {got}, want {want} (usage {actual})"));
        }
    }
    Ok(())
}

fn listing(root: &Path, skip: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.starts_with(skip) {
                continue;
            }
            if path.is_dir() {
                stack.push(path.clone());
            }
            out.insert(path);
        }
    }
    out
}

struct Observed {
    open_error: Option<HarnessError>,
    session: Option<Box<dyn HarnessSession>>,
    outcomes: Vec<TurnOutcome>,
    turn_error: Option<HarnessError>,
    events: Events,
    second_error: Option<HarnessError>,
    finished_after_cancel: Option<Duration>,
    close: Option<Result<(), HarnessError>>,
    then_error: Option<HarnessError>,
    restart_cost: Option<Option<u64>>,
    alive_after: Option<bool>,
    outside_before: BTreeSet<PathBuf>,
}

async fn play(case: &Case) -> Observed {
    let outside_before = listing(&case.root, &case.draft);
    let mut observed = Observed {
        open_error: None,
        session: None,
        outcomes: Vec::new(),
        turn_error: None,
        events: Arc::new(Mutex::new(Vec::new())),
        second_error: None,
        finished_after_cancel: None,
        close: None,
        then_error: None,
        restart_cost: None,
        alive_after: None,
        outside_before,
    };
    let session = match case.adapter.open_session(case.request(None)).await {
        Ok(session) => session,
        Err(error) => {
            observed.open_error = Some(error);
            return observed;
        }
    };
    let agent = case.data.get("agent").cloned().unwrap_or_else(|| json!({}));
    let action = case.data.get("action").cloned().unwrap_or_else(|| json!({}));
    let turns = agent
        .get("turns")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let wants_turn = agent.get("turn").is_some() || turns > 0 || action.get("cancel_after_ms").is_some();
    if let Some(after) = action.get("second_run_turn_after_ms").and_then(Value::as_u64) {
        let first = session.run_turn(input("first"), sink(&observed.events));
        let second = async {
            sleep(Duration::from_millis(after)).await;
            session.run_turn(input("second"), sink(&observed.events)).await
        };
        let (first, second) = tokio::join!(first, second);
        match first {
            Ok(outcome) => observed.outcomes.push(outcome),
            Err(error) => observed.turn_error = Some(error),
        }
        observed.second_error = second.err();
    } else if let Some(after) = action.get("cancel_after_ms").and_then(Value::as_u64) {
        let turn = session.run_turn(input("cancel me"), sink(&observed.events));
        let cancel = async {
            sleep(Duration::from_millis(after)).await;
            session.cancel_turn().await.expect("cancel_turn");
            Instant::now()
        };
        let (result, cancelled_at) = tokio::join!(turn, cancel);
        observed.finished_after_cancel = Some(cancelled_at.elapsed());
        match result {
            Ok(outcome) => observed.outcomes.push(outcome),
            Err(error) => observed.turn_error = Some(error),
        }
    } else if wants_turn {
        for _ in 0..turns.max(1) {
            match session.run_turn(input("hello"), sink(&observed.events)).await {
                Ok(outcome) => observed.outcomes.push(outcome),
                Err(error) => {
                    observed.turn_error = Some(error);
                    break;
                }
            }
        }
    }
    if agent.get("restart_then_turns").is_some() {
        let external = session.external_session_id().to_string();
        session.close().await.expect("close before the cold start");
        let resumed = case
            .adapter
            .open_session(case.request(Some(external)))
            .await
            .expect("cold start");
        let outcome = resumed
            .run_turn(input("after restart"), sink(&observed.events))
            .await
            .expect("turn after the cold start");
        observed.restart_cost = Some(outcome.usage.as_ref().and_then(|usage| usage.cost_microusd));
        resumed.close().await.expect("close after the cold start");
        observed.alive_after = Some(resumed.process_alive());
        return observed;
    }
    if action.get("close") == Some(&json!(true)) {
        observed.close = Some(session.close().await.map(|_| ()));
        if action.get("then_run_turn") == Some(&json!(true)) {
            observed.then_error = session.run_turn(input("late"), sink(&observed.events)).await.err();
        }
    }
    observed.alive_after = Some(session.process_alive());
    observed.session = Some(session);
    observed
}

fn check(case: &Case, observed: &Observed) -> Vec<String> {
    let mut failures = Vec::new();
    let mut fail = |why: String| failures.push(why);
    let wire = case.wire();
    let expect = case.data["expect"].as_object().expect("case expect").clone();
    let events = observed.events.lock().unwrap().clone();
    let outcome = observed.outcomes.first();
    let error = observed
        .open_error
        .as_ref()
        .or(observed.turn_error.as_ref())
        .or(observed.close.as_ref().and_then(|close| close.as_ref().err()));
    let need_outcome = |key: &str| -> Option<&TurnOutcome> {
        if outcome.is_none() {
            return None;
        }
        let _ = key;
        outcome
    };
    for (key, want) in &expect {
        let result: Result<(), String> = match key.as_str() {
            "error" => match error {
                Some(error) if error.code() == want.as_str().unwrap() => Ok(()),
                other => Err(format!("error {other:?}, want {want}")),
            },
            "code" => match error {
                Some(HarnessError::ProtocolError { code, .. }) if json!(code) == *want => Ok(()),
                other => Err(format!("protocol error code of {other:?}, want {want}")),
            },
            "wire" => {
                let mut problems = Vec::new();
                for (path, expected) in want.as_object().unwrap() {
                    let got = wire_value(&wire, path);
                    let ok = match expected {
                        Value::String(text) if text == "absent" => got.is_none(),
                        Value::String(text) => got == Some(json!(case.fill(text))),
                        other => got.as_ref() == Some(other),
                    };
                    if !ok {
                        problems.push(format!("{path} = {got:?}, want {expected}"));
                    }
                }
                if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
            }
            "wire_order" => {
                let got = set_config_lines(&wire);
                let want: Vec<String> = serde_json::from_value(want.clone()).unwrap();
                if got == want { Ok(()) } else { Err(format!("set_config order {got:?}, want {want:?}")) }
            }
            "wire_order_after_resume" => {
                let start = wire
                    .iter()
                    .position(|frame| frame["method"] == "session/resume")
                    .map_or(wire.len(), |index| index + 1);
                let got = set_config_lines(&wire[start..]);
                let want: Vec<String> = serde_json::from_value(want.clone()).unwrap();
                if got == want { Ok(()) } else { Err(format!("set_config after resume {got:?}, want {want:?}")) }
            }
            "wire_count" => {
                let mut problems = Vec::new();
                for (method, count) in want.as_object().unwrap() {
                    let got = method_frames(&wire, method).len();
                    if json!(got) != *count {
                        problems.push(format!("{method} sent {got} times, want {count}"));
                    }
                }
                if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
            }
            "wire_contains" => {
                let method = want.as_str().unwrap();
                if method_frames(&wire, method).is_empty() { Err(format!("{method} never sent")) } else { Ok(()) }
            }
            "wire_absent" => {
                let method = want.as_str().unwrap();
                if method_frames(&wire, method).is_empty() { Ok(()) } else { Err(format!("{method} was sent")) }
            }
            "current_config" => match &observed.session {
                Some(session) => {
                    let options = session.current_config();
                    let mut problems = Vec::new();
                    for (name, value) in want.as_object().unwrap() {
                        let knob: ConfigKnob = serde_json::from_value(json!(name)).unwrap();
                        let got = options.iter().find(|option| option.knob == Some(knob)).map(|option| option.current.clone());
                        if got.as_deref() != value.as_str() {
                            problems.push(format!("{name} = {got:?}, want {value}"));
                        }
                    }
                    if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
                }
                None => Err("no session".to_string()),
            },
            "events_in_order" => {
                let names: Vec<&str> = events.iter().map(event_name).collect();
                let wanted: Vec<String> = serde_json::from_value(want.clone()).unwrap();
                let mut position = 0;
                let ok = wanted.iter().all(|name| {
                    match names[position..].iter().position(|got| got == name) {
                        Some(found) => {
                            position += found + 1;
                            true
                        }
                        None => false,
                    }
                });
                if ok { Ok(()) } else { Err(format!("events {names:?}, want in order {wanted:?}")) }
            }
            "events_contain" => {
                let name = want.as_str().unwrap();
                if events.iter().any(|event| event_name(event) == name) { Ok(()) } else { Err(format!("no {name} event")) }
            }
            "ttft_ms_at_least" => {
                let first = events.iter().find(|event| matches!(event.event, TurnEventKind::TextDelta { .. }));
                match first {
                    Some(event) if json!(event.at_ms).as_u64() >= want.as_u64() => Ok(()),
                    other => Err(format!("first TextDelta {other:?}, want at least {want} ms")),
                }
            }
            "stop" | "first_stop" => match need_outcome(key) {
                Some(outcome) if stop_name(outcome) == want.as_str().unwrap() => Ok(()),
                Some(outcome) => Err(format!("stop {}, want {want}", stop_name(outcome))),
                None => Err(format!("no outcome ({error:?})")),
            },
            "raw_contains" => match need_outcome(key) {
                Some(outcome) if outcome.raw.contains(want.as_str().unwrap()) => Ok(()),
                Some(outcome) => Err(format!("raw {:?} lacks {want}", outcome.raw)),
                None => Err(format!("no outcome ({error:?})")),
            },
            "raw_not_contains" => match need_outcome(key) {
                Some(outcome) if !outcome.raw.contains(want.as_str().unwrap()) => Ok(()),
                Some(outcome) => Err(format!("raw {:?} has {want}", outcome.raw)),
                None => Err(format!("no outcome ({error:?})")),
            },
            "second_error" => match &observed.second_error {
                Some(error) if error.code() == want.as_str().unwrap() => Ok(()),
                other => Err(format!("second run_turn gave {other:?}, want {want}")),
            },
            "turn_usage" => {
                let wanted = want.as_array().unwrap();
                if observed.outcomes.len() != wanted.len() {
                    Err(format!("{} turns finished, want {}", observed.outcomes.len(), wanted.len()))
                } else {
                    observed
                        .outcomes
                        .iter()
                        .zip(wanted)
                        .try_for_each(|(outcome, want)| usage_matches(outcome, want))
                }
            }
            "usage" => match need_outcome(key) {
                Some(outcome) if want.is_null() && outcome.usage.is_none() => Ok(()),
                Some(outcome) => Err(format!("usage {:?}, want {want}", outcome.usage)),
                None => Err(format!("no outcome ({error:?})")),
            },
            "cost_microusd_after_restart" => match observed.restart_cost {
                Some(cost) if json!(cost) == *want => Ok(()),
                other => Err(format!("cost after restart {other:?}, want {want}")),
            },
            "process_alive_after" => match observed.alive_after {
                Some(alive) if json!(alive) == *want => Ok(()),
                other => Err(format!("process_alive {other:?}, want {want}")),
            },
            "turn_failed" => match error {
                Some(HarnessError::TurnFailed { reason, .. }) if reason == want.as_str().unwrap() => Ok(()),
                other => Err(format!("turn error {other:?}, want TURN_FAILED {want}")),
            },
            "exit_code" => match error {
                Some(HarnessError::TurnFailed { exit_code, .. }) if json!(exit_code) == *want => Ok(()),
                other => Err(format!("exit code of {other:?}, want {want}")),
            },
            "output_tail_ends_with" => match error {
                Some(HarnessError::TurnFailed { output_tail, .. }) if output_tail.ends_with(want.as_str().unwrap()) => Ok(()),
                other => Err(format!("output tail of {other:?}, want ending {want}")),
            },
            "finished_within_ms" => match observed.finished_after_cancel {
                Some(took) if json!(took.as_millis()).as_u64() <= want.as_u64() => Ok(()),
                other => Err(format!("finished {other:?} after cancel, want within {want} ms")),
            },
            "close" => match &observed.close {
                Some(Ok(())) if want["surviving_pids"] == json!([]) => Ok(()),
                other => Err(format!("close {other:?}, want {want}")),
            },
            "then_error" => match &observed.then_error {
                Some(error) if error.code() == want.as_str().unwrap() => Ok(()),
                other => Err(format!("run_turn after close gave {other:?}, want {want}")),
            },
            "surviving_pids_non_empty" => match error {
                Some(HarnessError::CloseFailed { surviving_pids }) if !surviving_pids.is_empty() => Ok(()),
                other => Err(format!("close error {other:?}, want surviving pids")),
            },
            "files_before_spawn" => case.agent_spawn(|spawn| {
                let mut problems = Vec::new();
                for (path, content) in want.as_object().unwrap() {
                    let got = spawn.files.get(path).cloned().flatten();
                    if got.as_deref() != Some(case.fill(content.as_str().unwrap()).as_str()) {
                        problems.push(format!("{path} held {got:?} at spawn, want {content}"));
                    }
                }
                if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
            }),
            "argv_contains" => case.agent_spawn(|spawn| {
                let wanted: Vec<String> = serde_json::from_value(want.clone()).unwrap();
                let missing: Vec<String> = wanted
                    .iter()
                    .map(|arg| case.fill(arg))
                    .filter(|arg| !spawn.command.args.contains(arg))
                    .collect();
                if missing.is_empty() { Ok(()) } else { Err(format!("argv {:?} lacks {missing:?}", spawn.command.args)) }
            }),
            "files_written_outside_draft" => {
                let after = listing(&case.root, &case.draft);
                let mut added: Vec<&PathBuf> = after.difference(&observed.outside_before).collect();
                added.retain(|path| **path != case.wire_log);
                if json!(added.len()) == *want { Ok(()) } else { Err(format!("files written outside the draft: {added:?}")) }
            }
            "draft_is_git_repo_before_spawn" => case.agent_spawn(|spawn| {
                if json!(spawn.git) == *want { Ok(()) } else { Err(format!("draft was a git repo at spawn: {}", spawn.git)) }
            }),
            "spawn_env_contains" => case.agent_spawn(|spawn| {
                let mut problems = Vec::new();
                for (name, value) in want.as_object().unwrap() {
                    let got = spawn.command.env.get(name);
                    if got.map(String::as_str) != Some(case.fill(value.as_str().unwrap()).as_str()) {
                        problems.push(format!("{name} = {got:?}, want {value}"));
                    }
                }
                if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
            }),
            "spawn_path_first_entry" => case.agent_spawn(|spawn| {
                let path = spawn.command.env.get("PATH").cloned().unwrap_or_default();
                let first = std::env::split_paths(&path).next();
                let want = PathBuf::from(case.fill(want.as_str().unwrap()));
                if first.as_ref() == Some(&want) { Ok(()) } else { Err(format!("PATH starts with {first:?}, want {want:?}")) }
            }),
            "ail_set_env_names_exclude_substrings" => case.agent_spawn(|spawn| {
                let banned: Vec<String> = serde_json::from_value(want.clone()).unwrap();
                let names: Vec<String> = spawn
                    .command
                    .env
                    .keys()
                    .chain(case.request(None).mcp.env.keys())
                    .filter(|name| banned.iter().any(|bad| name.to_ascii_uppercase().contains(bad)))
                    .cloned()
                    .collect();
                if names.is_empty() { Ok(()) } else { Err(format!("aiL set {names:?}")) }
            }),
            "second_prompt_text" => {
                let prompts = method_frames(&wire, "session/prompt");
                let got = prompts.get(1).and_then(|frame| frame.pointer("/params/prompt/0/text")).cloned();
                if got.as_ref() == Some(want) { Ok(()) } else { Err(format!("second prompt text {got:?}, want {want}")) }
            }
            "resumes" => {
                let prompts = method_frames(&wire, "session/prompt").len();
                let from_wire = prompts.saturating_sub(1);
                let from_outcome = outcome.map(|outcome| outcome.prompt_resumes as usize);
                if json!(from_wire) != *want {
                    Err(format!("{from_wire} continuations on the wire, want {want}"))
                } else if from_outcome.is_some_and(|got| json!(got) != *want) {
                    Err(format!("outcome counts {from_outcome:?} continuations, want {want}"))
                } else {
                    Ok(())
                }
            }
            other => Err(format!("the test does not know the expectation {other}")),
        };
        if let Err(why) = result {
            fail(format!("{key}: {why}"));
        }
    }
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_harness_acp_cases() {
    let doc = contract_yaml("harness/acp.yaml");
    let cases = doc["cases"].as_sequence().expect("cases list");
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for raw in cases {
        let data = yaml_json(raw);
        let scratch = temp_dir();
        let case = Case::new(data, scratch.path());
        let observed = play(&case).await;
        for why in check(&case, &observed) {
            failures.push(format!("{}: {why}", case.id));
        }
        if let Some(session) = &observed.session {
            let _ = session.close().await;
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
