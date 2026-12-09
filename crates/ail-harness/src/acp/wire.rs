use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ail_proto::fam::session::{ContextUsage, SpanOutcome, ToolSpan, Usage};
use serde_json::Value;
use tokio::time::Instant;

use crate::adapter::{ConfigChoice, ConfigKnob, ConfigOption, TurnEvent, TurnEventKind, TurnEvents};

use super::reply;

pub(crate) struct Wire {
    session: String,
    instance: String,
    config_ids: BTreeMap<ConfigKnob, String>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    loading: bool,
    replay: Vec<Value>,
    turn: Option<TurnWire>,
    config: Option<Vec<ConfigOption>>,
}

pub(crate) struct WatchdogSnapshot {
    pub last_activity: Instant,
    pub tools_active: bool,
    pub report_ready: bool,
}

pub(crate) struct TurnWire {
    started: Instant,
    pub last_activity: Instant,
    events: Arc<TurnEvents>,
    pub raw: String,
    message_closed: bool,
    pub progress: u64,
    tools: HashMap<String, (String, u64)>,
    pub spans: Vec<ToolSpan>,
    pub cost_usd: Option<f64>,
    cost_base: Option<u64>,
    pub context: Option<ContextUsage>,
    pub permission_rejected: bool,
}

pub(crate) fn micro_usd(amount: f64) -> u64 {
    let micro = (amount * 1_000_000.0).round();
    assert!(
        micro.is_finite() && micro >= 0.0,
        "an adapter reported the cost {amount} USD, which is not a non-negative amount"
    );
    micro as u64
}

impl TurnWire {
    fn at_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).expect("turn time fits in u64")
    }

    fn emit(&self, event: TurnEventKind) {
        (self.events)(TurnEvent {
            at_ms: self.at_ms(),
            event,
        });
    }
}

impl Wire {
    pub fn new(session: String, instance: String, config_ids: BTreeMap<ConfigKnob, String>) -> Wire {
        Wire {
            session,
            instance,
            config_ids,
            state: Mutex::new(State::default()),
        }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn config_ids(&self) -> &BTreeMap<ConfigKnob, String> {
        &self.config_ids
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("acp wire mutex poisoned")
    }

    pub fn inbound(&self, line: &str) -> Result<(), String> {
        let frame: Value = serde_json::from_str(line)
            .map_err(|e| format!("the adapter wrote a line that is not JSON ({e}): {line:.200}"))?;
        if frame.get("method").and_then(Value::as_str) != Some("session/update") {
            return Ok(());
        }
        let update = frame
            .pointer("/params/update")
            .ok_or_else(|| format!("session/update without params.update: {line:.200}"))?;
        self.update(update)
    }

    pub fn begin_loading(&self) {
        self.state().loading = true;
    }

    pub fn end_loading(&self) {
        self.state().loading = false;
    }

    pub fn begin_turn(&self, events: Arc<TurnEvents>, started: Instant, cost_base: Option<u64>) {
        let mut state = self.state();
        assert!(state.turn.is_none(), "only one turn owns the wire");
        let replay = std::mem::take(&mut state.replay);
        let turn = TurnWire {
            started,
            last_activity: started,
            events,
            raw: String::new(),
            message_closed: false,
            progress: 0,
            tools: HashMap::new(),
            spans: Vec::new(),
            cost_usd: None,
            cost_base,
            context: None,
            permission_rejected: false,
        };
        for raw in replay {
            turn.emit(TurnEventKind::HistoryReplay { raw });
        }
        state.turn = Some(turn);
    }

    pub fn end_turn(&self) -> Option<TurnWire> {
        self.state().turn.take()
    }

    pub fn progress(&self) -> u64 {
        self.state().turn.as_ref().map_or(0, |turn| turn.progress)
    }

    pub fn watchdog(&self) -> Option<WatchdogSnapshot> {
        let state = self.state();
        let turn = state.turn.as_ref()?;
        Some(WatchdogSnapshot {
            last_activity: turn.last_activity,
            tools_active: !turn.tools.is_empty(),
            report_ready: reply::has_valid_report(&turn.raw),
        })
    }

    pub fn take_config(&self) -> Option<Vec<ConfigOption>> {
        self.state().config.take()
    }

    pub fn permission(&self, request: Value, option_id: Option<String>, rejected: bool) {
        let mut state = self.state();
        match state.turn.as_mut() {
            Some(turn) => {
                turn.last_activity = Instant::now();
                turn.permission_rejected |= rejected;
                turn.emit(TurnEventKind::PermissionHandled { request, option_id });
            }
            None => tracing::warn!(
                event = "harness.outside_turn",
                instance = %self.instance,
                session_id = %self.session,
                kind = "request_permission",
            ),
        }
    }

    pub fn elicitation(&self, request: Value) {
        let state = self.state();
        match state.turn.as_ref() {
            Some(turn) => turn.emit(TurnEventKind::ElicitationRejected { request }),
            None => tracing::warn!(
                event = "harness.outside_turn",
                instance = %self.instance,
                session_id = %self.session,
                kind = "elicitation_create",
            ),
        }
    }

    fn update(&self, update: &Value) -> Result<(), String> {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("session/update without sessionUpdate: {update}"))?;
        let mut state = self.state();
        if state.loading {
            state.replay.push(update.clone());
            return Ok(());
        }
        if kind == "config_option_update" {
            let options = normalize_options(update.get("configOptions"), &self.config_ids)?;
            if let Some(turn) = state.turn.as_ref() {
                turn.emit(TurnEventKind::ConfigOptionUpdated {
                    options: options.clone(),
                });
            }
            state.config = Some(options);
            return Ok(());
        }
        let Some(turn) = state.turn.as_mut() else {
            if matches!(
                kind,
                "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
            ) {
                tracing::warn!(
                    event = "harness.outside_turn",
                    instance = %self.instance,
                    session_id = %self.session,
                    kind = %kind,
                );
            }
            return Ok(());
        };
        turn.last_activity = Instant::now();
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let Some(text) = update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                turn.progress += 1;
                if kind == "agent_message_chunk" {
                    if turn.message_closed && !turn.raw.is_empty() && !turn.raw.ends_with('\n') {
                        turn.raw.push('\n');
                    }
                    turn.message_closed = false;
                    turn.raw.push_str(text);
                    turn.emit(TurnEventKind::TextDelta {
                        text: text.to_string(),
                    });
                } else {
                    turn.message_closed = true;
                    turn.emit(TurnEventKind::ThoughtDelta {
                        text: text.to_string(),
                    });
                }
            }
            "tool_call" | "tool_call_update" => {
                let id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{kind} without toolCallId: {update}"))?
                    .to_string();
                turn.progress += 1;
                turn.message_closed = true;
                let at = turn.at_ms();
                if kind == "tool_call" {
                    let title = update
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    turn.tools.insert(id.clone(), (title.clone(), at));
                    turn.emit(TurnEventKind::ToolCallStarted {
                        tool_call_id: id.clone(),
                        title,
                        raw: update.clone(),
                    });
                } else {
                    if let Some(title) = update.get("title").and_then(Value::as_str)
                        && let Some(entry) = turn.tools.get_mut(&id)
                    {
                        entry.0 = title.to_string();
                    }
                    turn.emit(TurnEventKind::ToolCallUpdated {
                        tool_call_id: id.clone(),
                        raw: update.clone(),
                    });
                }
                let outcome = match update.get("status").and_then(Value::as_str) {
                    Some("completed") => Some(SpanOutcome::Ok),
                    Some("failed") => Some(SpanOutcome::Error),
                    _ => None,
                };
                if let Some(outcome) = outcome
                    && let Some((name, start_ms)) = turn.tools.remove(&id)
                {
                    turn.spans.push(ToolSpan {
                        call_id: id,
                        name,
                        start_ms,
                        duration_ms: at.saturating_sub(start_ms),
                        outcome,
                    });
                }
            }
            "usage_update" => {
                if let (Some(used), Some(size)) = (
                    update.get("used").and_then(Value::as_u64),
                    update.get("size").and_then(Value::as_u64),
                ) {
                    turn.context = Some(ContextUsage { used, size });
                }
                if let Some(amount) = update.pointer("/cost/amount").and_then(Value::as_f64) {
                    turn.cost_usd = Some(amount);
                    if let Some(base) = turn.cost_base {
                        turn.emit(TurnEventKind::UsageUpdate {
                            usage: Usage {
                                cost_microusd: Some(micro_usd(amount).saturating_sub(base)),
                                ..Usage::default()
                            },
                        });
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn normalize_options(
    options: Option<&Value>,
    config_ids: &BTreeMap<ConfigKnob, String>,
) -> Result<Vec<ConfigOption>, String> {
    let Some(options) = options else {
        return Ok(Vec::new());
    };
    let items = options
        .as_array()
        .ok_or_else(|| format!("configOptions is not a list: {options}"))?;
    items
        .iter()
        .map(|item| normalize_option(item, config_ids))
        .collect()
}

fn normalize_option(
    item: &Value,
    config_ids: &BTreeMap<ConfigKnob, String>,
) -> Result<ConfigOption, String> {
    let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_string);
    let id = text("id").ok_or_else(|| format!("config option without id: {item}"))?;
    let category = text("category");
    let knob = match category.as_deref() {
        Some("mode") => Some(ConfigKnob::Mode),
        Some("model") => Some(ConfigKnob::Model),
        Some("thought_level") => Some(ConfigKnob::Thinking),
        _ => None,
    }
    .or_else(|| {
        config_ids
            .iter()
            .find(|(_, config_id)| **config_id == id)
            .map(|(knob, _)| *knob)
    });
    let current = match item.get("currentValue") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let mut choices = Vec::new();
    for entry in item
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match entry.get("options").and_then(Value::as_array) {
            Some(group) => choices.extend(group.iter().filter_map(choice)),
            None => choices.extend(choice(entry)),
        }
    }
    Ok(ConfigOption {
        name: text("name").unwrap_or_else(|| id.clone()),
        id,
        knob,
        current,
        choices,
    })
}

fn choice(entry: &Value) -> Option<ConfigChoice> {
    let id = entry.get("value").and_then(Value::as_str)?.to_string();
    let name = entry
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    Some(ConfigChoice { id, name })
}
