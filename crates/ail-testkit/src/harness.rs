use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ail_harness::{
    CloseReport, ConfigKnob, ConfigOption, HarnessAdapter, HarnessError, HarnessSession,
    OpenSessionRequest, SessionCapabilities, TurnEvent, TurnEventKind, TurnEvents, TurnInput,
    TurnOutcome,
};
use ail_proto::fam::session::StopReason;
use futures_util::future::BoxFuture;
use tokio::sync::watch;

pub struct FakeTurn {
    events: Vec<TurnEventKind>,
    end: FakeEnd,
}

enum FakeEnd {
    Outcome(TurnOutcome),
    Fail(HarnessError),
    UntilCancelled,
}

impl FakeTurn {
    pub fn outcome(events: Vec<TurnEventKind>, outcome: TurnOutcome) -> FakeTurn {
        FakeTurn {
            events,
            end: FakeEnd::Outcome(outcome),
        }
    }

    pub fn fails(events: Vec<TurnEventKind>, error: HarnessError) -> FakeTurn {
        FakeTurn {
            events,
            end: FakeEnd::Fail(error),
        }
    }

    pub fn until_cancelled(events: Vec<TurnEventKind>) -> FakeTurn {
        FakeTurn {
            events,
            end: FakeEnd::UntilCancelled,
        }
    }
}

#[derive(Default)]
struct Script {
    config: Vec<ConfigOption>,
    turns: VecDeque<FakeTurn>,
    open_failures: VecDeque<HarnessError>,
    close_failures: VecDeque<Vec<u32>>,
    opened: Vec<OpenSessionRequest>,
    inputs: Vec<TurnInput>,
}

struct Shared {
    harness_id: String,
    interactive: bool,
    script: Mutex<Script>,
}

impl Shared {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script
            .lock()
            .expect("fake harness script mutex poisoned")
    }
}

#[derive(Clone)]
pub struct FakeHarness {
    shared: Arc<Shared>,
}

impl FakeHarness {
    pub fn new(harness_id: impl Into<String>, interactive: bool) -> FakeHarness {
        FakeHarness {
            shared: Arc::new(Shared {
                harness_id: harness_id.into(),
                interactive,
                script: Mutex::new(Script::default()),
            }),
        }
    }

    pub fn with_config(self, options: Vec<ConfigOption>) -> FakeHarness {
        self.shared.script().config = options;
        self
    }

    pub fn push_turn(&self, turn: FakeTurn) {
        self.shared.script().turns.push_back(turn);
    }

    pub fn fail_next_open(&self, error: HarnessError) {
        self.shared.script().open_failures.push_back(error);
    }

    pub fn fail_next_close(&self, surviving_pids: Vec<u32>) {
        self.shared
            .script()
            .close_failures
            .push_back(surviving_pids);
    }

    pub fn opened(&self) -> Vec<OpenSessionRequest> {
        self.shared.script().opened.clone()
    }

    pub fn inputs(&self) -> Vec<TurnInput> {
        self.shared.script().inputs.clone()
    }
}

fn apply_config(
    options: &mut [ConfigOption],
    knob: ConfigKnob,
    value: &str,
) -> Result<(), HarnessError> {
    let Some(option) = options.iter_mut().find(|option| option.knob == Some(knob)) else {
        return Err(HarnessError::ConfigKnobUnavailable { knob });
    };
    if !option.choices.iter().any(|choice| choice.id == value) {
        return Err(HarnessError::InvalidConfigValue {
            knob,
            value: value.to_string(),
        });
    }
    option.current = value.to_string();
    Ok(())
}

impl HarnessAdapter for FakeHarness {
    fn harness_id(&self) -> &str {
        &self.shared.harness_id
    }

    fn interactive(&self) -> bool {
        self.shared.interactive
    }

    fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> BoxFuture<'_, Result<Box<dyn HarnessSession>, HarnessError>> {
        Box::pin(async move {
            let mut script = self.shared.script();
            script.opened.push(request.clone());
            if let Some(error) = script.open_failures.pop_front() {
                return Err(error);
            }
            if request.resume.is_some() && !self.shared.interactive {
                return Err(HarnessError::ResumeUnsupported);
            }
            let mut config = script.config.clone();
            for knob in ConfigKnob::ORDER {
                if let Some(value) = request.config.get(knob) {
                    apply_config(&mut config, knob, value)?;
                }
            }
            let external_session_id = request
                .resume
                .clone()
                .unwrap_or_else(|| format!("fake-{}", request.session_id));
            let session: Box<dyn HarnessSession> = Box::new(FakeSession {
                shared: self.shared.clone(),
                external_session_id,
                state: Mutex::new(SessionState {
                    config,
                    closing: false,
                    closed: false,
                    surviving: Vec::new(),
                    turn: None,
                }),
            });
            Ok(session)
        })
    }
}

#[derive(Clone, Copy)]
enum TurnStop {
    Cancelled,
    Closed,
}

struct SessionState {
    config: Vec<ConfigOption>,
    closing: bool,
    closed: bool,
    surviving: Vec<u32>,
    turn: Option<(u64, watch::Sender<Option<TurnStop>>)>,
}

struct FakeSession {
    shared: Arc<Shared>,
    external_session_id: String,
    state: Mutex<SessionState>,
}

struct ActiveTurn<'a> {
    session: &'a FakeSession,
    id: u64,
}

impl Drop for ActiveTurn<'_> {
    fn drop(&mut self) {
        let mut state = self.session.state();
        if state
            .turn
            .as_ref()
            .is_some_and(|(active, _)| *active == self.id)
        {
            state.turn = None;
        }
    }
}

impl FakeSession {
    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .expect("fake session state mutex poisoned")
    }

    fn start(
        &self,
        input: &TurnInput,
    ) -> Result<(u64, FakeTurn, watch::Receiver<Option<TurnStop>>), HarnessError> {
        let mut state = self.state();
        if state.closing {
            return Err(HarnessError::SessionClosed);
        }
        if state.turn.is_some() {
            return Err(HarnessError::TurnAlreadyActive);
        }
        if input.human && !self.shared.interactive {
            return Err(HarnessError::NonInteractiveSession);
        }
        let mut script = self.shared.script();
        script.inputs.push(input.clone());
        let turn = script.turns.pop_front().unwrap_or_else(|| {
            FakeTurn::fails(
                Vec::new(),
                HarnessError::TurnFailed {
                    reason: "fake_script_exhausted".to_string(),
                    exit_code: None,
                    signal: None,
                    output_tail: format!(
                        "FakeHarness has no scripted turn left for {}",
                        input.turn_id
                    ),
                },
            )
        });
        let id = script.inputs.len() as u64;
        let (stop, stopped) = watch::channel(None);
        state.turn = Some((id, stop));
        Ok((id, turn, stopped))
    }
}

impl HarnessSession for FakeSession {
    fn external_session_id(&self) -> &str {
        &self.external_session_id
    }

    fn capabilities(&self) -> SessionCapabilities {
        SessionCapabilities {
            resume: self.shared.interactive,
            images: self.shared.interactive,
        }
    }

    fn boot_duration_ms(&self) -> u64 {
        0
    }

    fn process_alive(&self) -> bool {
        let state = self.state();
        (self.shared.interactive && !state.closed)
            || state.turn.is_some()
            || !state.surviving.is_empty()
    }

    fn process_tree_pids(&self) -> Vec<u32> {
        self.state().surviving.clone()
    }

    fn current_config(&self) -> Vec<ConfigOption> {
        self.state().config.clone()
    }

    fn set_config(
        &self,
        knob: ConfigKnob,
        value: String,
    ) -> BoxFuture<'_, Result<Vec<ConfigOption>, HarnessError>> {
        Box::pin(async move {
            let mut state = self.state();
            if state.closing {
                return Err(HarnessError::SessionClosed);
            }
            apply_config(&mut state.config, knob, &value)?;
            Ok(state.config.clone())
        })
    }

    fn run_turn(
        &self,
        input: TurnInput,
        events: TurnEvents,
    ) -> BoxFuture<'_, Result<TurnOutcome, HarnessError>> {
        Box::pin(async move {
            let started = Instant::now();
            let (id, turn, mut stopped) = self.start(&input)?;
            let _active = ActiveTurn { session: self, id };
            for event in turn.events {
                let at_ms =
                    u64::try_from(started.elapsed().as_millis()).expect("turn time fits in u64");
                events(TurnEvent { at_ms, event });
            }
            match turn.end {
                FakeEnd::Outcome(outcome) => Ok(outcome),
                FakeEnd::Fail(error) => {
                    if let HarnessError::CloseFailed { surviving_pids } = &error {
                        self.state().surviving = surviving_pids.clone();
                    }
                    Err(error)
                }
                FakeEnd::UntilCancelled => {
                    let stop = stopped
                        .wait_for(Option::is_some)
                        .await
                        .map(|stop| *stop)
                        .expect("the fake session keeps the stop sender while the turn runs");
                    match stop {
                        Some(TurnStop::Cancelled) => {
                            Ok(TurnOutcome::stopped(StopReason::Cancelled))
                        }
                        Some(TurnStop::Closed) | None => Err(HarnessError::SessionClosed),
                    }
                }
            }
        })
    }

    fn cancel_turn(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move {
            let state = self.state();
            if state.closing {
                return Err(HarnessError::SessionClosed);
            }
            if let Some((_, stop)) = &state.turn {
                stop.send_replace(Some(TurnStop::Cancelled));
            }
            Ok(())
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<CloseReport, HarnessError>> {
        Box::pin(async move {
            let mut state = self.state();
            if state.closed {
                return Err(HarnessError::SessionClosed);
            }
            state.closing = true;
            if let Some((_, stop)) = state.turn.take() {
                stop.send_replace(Some(TurnStop::Closed));
            }
            if let Some(surviving_pids) = self.shared.script().close_failures.pop_front() {
                state.surviving = surviving_pids.clone();
                return Err(HarnessError::CloseFailed { surviving_pids });
            }
            state.surviving.clear();
            state.closed = true;
            Ok(CloseReport::default())
        })
    }
}
