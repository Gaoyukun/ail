use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::mcp::McpClient;
use crate::{Fallible, spawn_linger};

const SESSION_ID: &str = "mock-session";

enum Inbound {
    Frame(Value),
    Eof,
}

enum Flow {
    Continue,
    Eof,
}

struct Agent {
    scenario: Value,
    inbound: Receiver<Inbound>,
    output: io::Stdout,
    wire: File,
    options: Vec<Value>,
    resumed: bool,
    prompts: usize,
    requests: u64,
    cancelled: bool,
    mcp_servers: Value,
    mcp: Option<McpClient>,
}

pub fn run(path: &Path) -> Fallible<()> {
    let scenario: Value = serde_json::from_slice(&fs::read(path)?)?;
    if let Some(code) = scenario.get("exit_before_initialize").and_then(Value::as_i64) {
        eprintln!("mock agent exits before initialize");
        std::process::exit(i32::try_from(code)?);
    }
    let wire_path = scenario
        .get("wire_log")
        .and_then(Value::as_str)
        .ok_or("the scenario has no wire_log")?;
    let wire = OpenOptions::new().create(true).append(true).open(wire_path)?;
    for _ in 0..scenario.get("spawn_children").and_then(Value::as_u64).unwrap_or(0) {
        spawn_linger()?;
    }
    let (sender, inbound) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else {
                break;
            };
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                eprintln!("mock agent got a line that is not JSON: {line}");
                break;
            };
            if sender.send(Inbound::Frame(frame)).is_err() {
                return;
            }
        }
        let _ = sender.send(Inbound::Eof);
    });
    let options = config_options(&scenario)?;
    let mut agent = Agent {
        scenario,
        inbound,
        output: io::stdout(),
        wire,
        options,
        resumed: false,
        prompts: 0,
        requests: 0,
        cancelled: false,
        mcp_servers: Value::Null,
        mcp: None,
    };
    agent.serve()?;
    if agent.scenario.get("linger_on_eof") == Some(&Value::Bool(true)) {
        std::thread::sleep(Duration::from_secs(60));
    }
    Ok(())
}

fn config_options(scenario: &Value) -> Fallible<Vec<Value>> {
    let defaults = json!([
        {"id": "mode", "category": "mode", "values": ["default", "plan", "bypass"]},
        {"id": "model", "category": "model", "values": ["m1", "m2"]},
        {"id": "effort", "category": "thought_level", "values": ["low", "high"]}
    ]);
    let given = scenario.get("config_options").unwrap_or(&defaults);
    let items = given.as_array().ok_or("config_options is not a list")?;
    items
        .iter()
        .map(|item| {
            let id = item["id"].as_str().ok_or("a config option has no id")?;
            let values = item["values"]
                .as_array()
                .ok_or("a config option has no values")?;
            let first = values.first().ok_or("a config option has no values")?;
            Ok(json!({
                "id": id,
                "name": id,
                "type": "select",
                "category": item["category"],
                "currentValue": first,
                "options": values
                    .iter()
                    .map(|value| json!({"value": value, "name": value}))
                    .collect::<Vec<_>>(),
            }))
        })
        .collect()
}

impl Agent {
    fn record(&mut self, frame: &Value) -> Fallible<()> {
        writeln!(self.wire, "{frame}")?;
        self.wire.flush()?;
        Ok(())
    }

    fn send(&mut self, message: Value) -> Fallible<()> {
        let mut output = self.output.lock();
        writeln!(output, "{message}")?;
        output.flush()?;
        Ok(())
    }

    fn respond(&mut self, request: &Value, result: Value) -> Fallible<()> {
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
    }

    fn fail(&mut self, request: &Value, error: &Value) -> Fallible<()> {
        let mut error = error.clone();
        if error.get("message").is_none() {
            error["message"] = json!("mock error");
        }
        self.send(json!({"jsonrpc": "2.0", "id": request["id"], "error": error}))
    }

    fn update(&mut self, update: Value) -> Fallible<()> {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": SESSION_ID, "update": update},
        }))
    }

    fn next(&mut self, deadline: Option<Instant>) -> Fallible<Option<Inbound>> {
        let received = match deadline {
            None => self.inbound.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(deadline) => self
                .inbound
                .recv_timeout(deadline.saturating_duration_since(Instant::now())),
        };
        match received {
            Ok(Inbound::Frame(frame)) => {
                self.record(&frame)?;
                Ok(Some(Inbound::Frame(frame)))
            }
            Ok(Inbound::Eof) | Err(RecvTimeoutError::Disconnected) => Ok(Some(Inbound::Eof)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
        }
    }

    fn serve(&mut self) -> Fallible<()> {
        loop {
            let Some(inbound) = self.next(None)? else {
                continue;
            };
            let Inbound::Frame(frame) = inbound else {
                return Ok(());
            };
            if let Flow::Eof = self.handle(frame)? {
                return Ok(());
            }
        }
    }

    fn handle(&mut self, frame: Value) -> Fallible<Flow> {
        let Some(method) = frame.get("method").and_then(Value::as_str).map(str::to_string) else {
            return Ok(Flow::Continue);
        };
        if frame.get("id").is_none() {
            return Ok(Flow::Continue);
        }
        match method.as_str() {
            "initialize" => {
                let capabilities = self.capabilities();
                self.respond(
                    &frame,
                    json!({
                        "protocolVersion": 1,
                        "agentInfo": {"name": "mock-acp-agent", "version": "1.0.0"},
                        "agentCapabilities": capabilities,
                    }),
                )?;
            }
            "session/new" => {
                self.mcp_servers = frame["params"]["mcpServers"].clone();
                let options = self.options.clone();
                self.respond(&frame, json!({"sessionId": SESSION_ID, "configOptions": options}))?;
            }
            "session/resume" => {
                self.mcp_servers = frame["params"]["mcpServers"].clone();
                self.resumed = true;
                let options = self.options.clone();
                self.respond(&frame, json!({"configOptions": options}))?;
            }
            "session/load" => {
                self.mcp_servers = frame["params"]["mcpServers"].clone();
                self.resumed = true;
                let replays = self
                    .scenario
                    .get("load_replays")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                for step in replays.as_array().ok_or("load_replays is not a list")? {
                    self.chunk(step)?;
                }
                let options = self.options.clone();
                self.respond(&frame, json!({"configOptions": options}))?;
            }
            "session/set_config_option" => self.set_config(&frame)?,
            "session/prompt" => return self.prompt(&frame),
            _ => self.fail(&frame, &json!({"code": -32601, "message": format!("mock agent has no {method}")}))?,
        }
        Ok(Flow::Continue)
    }

    fn capabilities(&self) -> Value {
        let given = self.scenario.get("capabilities");
        let flag = |name: &str, default: bool| {
            given.map_or(default, |caps| caps.get(name) == Some(&Value::Bool(true)))
        };
        let mut capabilities = json!({
            "loadSession": flag("loadSession", false),
            "promptCapabilities": {"image": true},
            "sessionCapabilities": {},
        });
        if flag("session.resume", true) {
            capabilities["sessionCapabilities"]["resume"] = json!({});
        }
        capabilities
    }

    fn set_config(&mut self, frame: &Value) -> Fallible<()> {
        if let Some(error) = self.scenario.get("set_config_error").cloned() {
            return self.fail(frame, &error);
        }
        let id = frame["params"]["configId"].as_str().ok_or("set_config_option has no configId")?;
        let value = frame["params"]["value"].clone();
        let Some(option) = self.options.iter_mut().find(|option| option["id"] == id) else {
            return self.fail(frame, &json!({"code": -32602, "message": format!("no option {id}")}));
        };
        let known = option["options"]
            .as_array()
            .is_some_and(|choices| choices.iter().any(|choice| choice["value"] == value));
        if !known {
            return self.fail(frame, &json!({"code": -32602, "message": format!("{id} has no value {value}")}));
        }
        option["currentValue"] = value;
        let options = self.options.clone();
        self.respond(frame, json!({"configOptions": options}))
    }

    fn turn_steps(&self, index: usize, request: &Value) -> Fallible<Vec<Value>> {
        if self.scenario.get("prompt_steps") == Some(&Value::Bool(true)) {
            let text = request["params"]["prompt"].as_array().and_then(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .find(|text| !text.starts_with("```ail-input"))
            });
            let text = match (text, self.scenario.get("envelope_steps")) {
                (Some(text), _) => text,
                (None, Some(Value::Array(steps))) => return Ok(steps.clone()),
                (None, _) => return Err(format!("prompt_steps needs a text block in the prompt: {request}").into()),
            };
            let steps: Value = serde_json::from_str(text)
                .map_err(|e| format!("prompt_steps: the prompt is not a JSON list of steps ({e}): {text}"))?;
            return match steps {
                Value::Array(steps) => Ok(steps),
                other => Err(format!("prompt_steps: the prompt is not a list: {other}").into()),
            };
        }
        let key = match index {
            0 => "turn",
            1 => "next_prompt",
            2 => "third_prompt",
            _ => "",
        };
        Ok(self
            .scenario
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![json!({"end": "end_turn"})]))
    }

    fn mcp_call(&mut self, call: &Value) -> Fallible<()> {
        let name = call["name"].as_str().ok_or_else(|| format!("mcp_call has no tool name: {call}"))?;
        self.mcp_request("tools/call", json!({"name": name, "arguments": call["arguments"]}))
    }

    fn mcp_request(&mut self, method: &str, params: Value) -> Fallible<()> {
        if self.mcp.is_none() {
            self.mcp = Some(McpClient::start(&self.mcp_servers)?);
        }
        let client = self.mcp.as_mut().ok_or("the ail MCP server is not running")?;
        let answer = client.request(method, params)?;
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": answer.to_string()},
        }))
    }

    fn turn_extra(&self, index: usize) -> Value {
        let key = if self.resumed { "restart_then_turns" } else { "turns" };
        self.scenario
            .get(key)
            .and_then(|turns| turns.get(index))
            .cloned()
            .unwrap_or_else(|| json!({}))
    }

    fn chunk(&mut self, step: &Value) -> Fallible<bool> {
        for kind in ["agent_message_chunk", "agent_thought_chunk", "user_message_chunk"] {
            if let Some(text) = step.get(kind) {
                self.update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}}))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn prompt(&mut self, request: &Value) -> Fallible<Flow> {
        let index = self.prompts;
        self.prompts += 1;
        self.cancelled = false;
        let steps = self.turn_steps(index, request)?;
        let extra = self.turn_extra(index);
        let started = Instant::now();
        for step in &steps {
            if let Some(after) = step.get("after_ms").and_then(Value::as_u64) {
                if let Flow::Eof = self.wait_until(Some(started + Duration::from_millis(after)))? {
                    return Ok(Flow::Eof);
                }
            }
            if let Some(on_cancel) = step.get("on_cancel") {
                while !self.cancelled {
                    if let Flow::Eof = self.wait_until(None)? {
                        return Ok(Flow::Eof);
                    }
                }
                if on_cancel == "ignore" {
                    return self.ignore();
                }
                return self.end(request, on_cancel, &extra);
            }
            if self.cancelled {
                return self.end(request, &json!({"end": "cancelled"}), &extra);
            }
            if self.chunk(step)? {
                continue;
            }
            if let Some(call) = step.get("mcp_call") {
                self.mcp_call(call)?;
                continue;
            }
            if let Some(context) = step.get("context_usage") {
                self.update(json!({"sessionUpdate": "usage_update", "used": context["used"], "size": context["size"]}))?;
                continue;
            }
            if step.get("mcp_list").is_some() {
                self.mcp_request("tools/list", json!({}))?;
                continue;
            }
            if let Some(ask) = step.get("request_permission") {
                let mut options = ask["options"].as_array().cloned().ok_or("request_permission has no options")?;
                for option in &mut options {
                    if option.get("name").is_none() {
                        option["name"] = option["optionId"].clone();
                    }
                }
                let params = json!({
                    "sessionId": SESSION_ID,
                    "toolCall": {"toolCallId": "tool-1", "title": "mock tool"},
                    "options": options,
                });
                if let Flow::Eof = self.ask("session/request_permission", "request_permission", params)? {
                    return Ok(Flow::Eof);
                }
                continue;
            }
            if let Some(ask) = step.get("elicitation_create") {
                let params = json!({
                    "sessionId": SESSION_ID,
                    "mode": "form",
                    "message": ask["message"],
                    "requestedSchema": {"type": "object", "properties": {}},
                });
                if let Flow::Eof = self.ask("elicitation/create", "elicitation_create", params)? {
                    return Ok(Flow::Eof);
                }
                continue;
            }
            if let Some(error) = step.get("error") {
                self.fail(request, error)?;
                return Ok(Flow::Continue);
            }
            if let Some(code) = step.get("exit").and_then(Value::as_i64) {
                if let Some(text) = step.get("stderr").and_then(Value::as_str) {
                    eprintln!("{text}");
                }
                std::process::exit(i32::try_from(code)?);
            }
            if step.get("end").is_some() {
                return self.end(request, step, &extra);
            }
            return Err(format!("mock agent does not know the turn step {step}").into());
        }
        self.end(request, &json!({"end": "end_turn"}), &extra)
    }

    fn ask(&mut self, method: &str, tag: &str, params: Value) -> Fallible<Flow> {
        self.requests += 1;
        let id = format!("{tag}-{}", self.requests);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            match self.next(None)? {
                None => continue,
                Some(Inbound::Eof) => return Ok(Flow::Eof),
                Some(Inbound::Frame(frame)) => {
                    if frame.get("method").is_none() && frame.get("id") == Some(&json!(id)) {
                        return Ok(Flow::Continue);
                    }
                    self.side(frame)?;
                }
            }
        }
    }

    fn wait_until(&mut self, deadline: Option<Instant>) -> Fallible<Flow> {
        loop {
            match self.next(deadline)? {
                None => return Ok(Flow::Continue),
                Some(Inbound::Eof) => return Ok(Flow::Eof),
                Some(Inbound::Frame(frame)) => {
                    let cancel = frame.get("method") == Some(&json!("session/cancel"));
                    self.side(frame)?;
                    if cancel && deadline.is_none() {
                        return Ok(Flow::Continue);
                    }
                }
            }
        }
    }

    fn side(&mut self, frame: Value) -> Fallible<()> {
        match frame.get("method").and_then(Value::as_str) {
            Some("session/cancel") => self.cancelled = true,
            Some(_) if frame.get("id").is_some() => {
                self.fail(&frame, &json!({"code": -32603, "message": "mock agent is busy in a turn"}))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn ignore(&mut self) -> Fallible<Flow> {
        loop {
            match self.next(None)? {
                Some(Inbound::Eof) => return Ok(Flow::Eof),
                Some(Inbound::Frame(frame)) => self.side(frame)?,
                None => {}
            }
        }
    }

    fn end(&mut self, request: &Value, step: &Value, extra: &Value) -> Fallible<Flow> {
        if let Some(cost) = extra.get("cost_usd") {
            self.update(json!({
                "sessionUpdate": "usage_update",
                "used": 0,
                "size": 0,
                "cost": {"amount": cost, "currency": "USD"},
            }))?;
        }
        let mut result = Map::new();
        result.insert("stopReason".to_string(), step["end"].clone());
        if let Some(usage) = step.get("usage").or_else(|| extra.get("usage")) {
            result.insert("usage".to_string(), usage.clone());
        }
        self.respond(request, Value::Object(result))?;
        Ok(Flow::Continue)
    }
}
