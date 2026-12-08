use std::collections::BTreeMap;

use serde::Serialize;

use crate::error::TelemetryError;

pub const BUCKET_MIN_MS: i64 = 60_000;
pub const BUCKET_DEFAULT_MS: i64 = 30 * 60_000;
pub const BUCKETS_MAX: u64 = 2_000;
pub const POINTS_MAX: usize = 1_000;
pub const WATERFALL_BARS_MAX: usize = 2_000;
pub const SPIKES_MAX: usize = 20;
pub const SUMMARY_SPIKES_MAX: usize = 3;
pub const SPIKE_BUCKETS: i64 = 48;
pub const SPIKE_FACTOR: i64 = 3;
pub const BOTTLENECKS_MAX: usize = 5;
pub const RESULT_MAX_BYTES: usize = 4 * 1024 * 1024;

macro_rules! closed_set {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

closed_set!(SpanKind {
    HarnessBoot => "harness_boot",
    LlmCall => "llm_call",
    ToolCall => "tool_call",
    ScriptExec => "script_exec",
    Closing => "closing",
    BackgroundJob => "background_job",
    ResourceQueue => "resource_queue",
    EventDebounce => "event_debounce",
    WakeWait => "wake_wait",
    BlockedWait => "blocked_wait",
    HumanWait => "human_wait",
    SubSessionWait => "sub_session_wait",
    ChildWorkflowWait => "child_workflow_wait",
});

closed_set!(SpanClass {
    ActiveCompute => "active_compute",
    AsyncBackground => "async_background",
    SystemQueueWait => "system_queue_wait",
    HumanWait => "human_wait",
    DelegatedWait => "delegated_wait",
});

closed_set!(Precision {
    Exact => "exact",
    AcpEvent => "acp_event",
    Derived => "derived",
});

closed_set!(SpanOutcome {
    Ok => "ok",
    Error => "error",
    Cancelled => "cancelled",
    Timeout => "timeout",
    Backgrounded => "backgrounded",
    InterruptedRestart => "interrupted_restart",
});

closed_set!(PointKind {
    Revise => "revise",
    Reopen => "reopen",
    GateReject => "gate_reject",
    Reassign => "reassign",
    Blocked => "blocked",
    EngineFault => "engine_fault",
    SessionFailed => "session_failed",
    CloseFailed => "close_failed",
    Restart => "restart",
    EpochRotate => "epoch_rotate",
});

impl SpanKind {
    pub fn class(self) -> SpanClass {
        match self {
            Self::HarnessBoot | Self::LlmCall | Self::ToolCall | Self::ScriptExec | Self::Closing => {
                SpanClass::ActiveCompute
            }
            Self::BackgroundJob => SpanClass::AsyncBackground,
            Self::ResourceQueue | Self::EventDebounce | Self::WakeWait | Self::BlockedWait => {
                SpanClass::SystemQueueWait
            }
            Self::HumanWait => SpanClass::HumanWait,
            Self::SubSessionWait | Self::ChildWorkflowWait => SpanClass::DelegatedWait,
        }
    }
}

impl SpanClass {
    pub fn is_leaf(self) -> bool {
        self != SpanClass::DelegatedWait
    }
}

impl SpanOutcome {
    pub fn is_anomaly(self) -> bool {
        !matches!(self, SpanOutcome::Ok | SpanOutcome::Backgrounded)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Window {
    from_ms: i64,
    to_ms: i64,
}

impl Window {
    pub fn new(from_ms: i64, to_ms: i64) -> Result<Window, TelemetryError> {
        match to_ms.checked_sub(from_ms) {
            Some(len) if len > 0 => Ok(Window { from_ms, to_ms }),
            _ => Err(TelemetryError::invalid(format!(
                "the window [{from_ms}, {to_ms}) is not a positive span of milliseconds: from must be before to"
            ))),
        }
    }

    pub fn from_ms(self) -> i64 {
        self.from_ms
    }

    pub fn to_ms(self) -> i64 {
        self.to_ms
    }

    pub fn len_ms(self) -> u64 {
        self.to_ms.abs_diff(self.from_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PanelQuery {
    window: Window,
    bucket_ms: i64,
    goal_id: Option<String>,
    include_postmortem: bool,
}

impl PanelQuery {
    pub fn new(
        window: Window,
        bucket_ms: i64,
        goal_id: Option<String>,
        include_postmortem: bool,
    ) -> Result<PanelQuery, TelemetryError> {
        if bucket_ms < BUCKET_MIN_MS {
            return Err(TelemetryError::invalid(format!(
                "bucket_ms {bucket_ms} is below the minimum of {BUCKET_MIN_MS} (1 minute)"
            )));
        }
        let buckets = window.len_ms().div_ceil(bucket_ms.unsigned_abs());
        if buckets > BUCKETS_MAX {
            return Err(TelemetryError::invalid(format!(
                "the window of {} ms cut into buckets of {bucket_ms} ms makes {buckets} buckets; at most {BUCKETS_MAX}",
                window.len_ms()
            )));
        }
        if goal_id.as_deref() == Some("") {
            return Err(TelemetryError::invalid("goal_id is empty"));
        }
        Ok(PanelQuery {
            window,
            bucket_ms,
            goal_id,
            include_postmortem,
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn bucket_ms(&self) -> i64 {
        self.bucket_ms
    }

    pub fn goal_id(&self) -> Option<&str> {
        self.goal_id.as_deref()
    }

    pub fn include_postmortem(&self) -> bool {
        self.include_postmortem
    }

    pub fn buckets(&self) -> u64 {
        self.window.len_ms().div_ceil(self.bucket_ms.unsigned_abs())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum DiagnoseTarget {
    Goal(String),
    Workflow(String),
    Session(String),
}

impl DiagnoseTarget {
    pub fn parse(id: &str) -> Result<DiagnoseTarget, TelemetryError> {
        let target = match id.split_once('_') {
            Some(("g", rest)) if !rest.is_empty() => DiagnoseTarget::Goal(id.to_string()),
            Some(("w", rest)) if !rest.is_empty() => DiagnoseTarget::Workflow(id.to_string()),
            Some(("s", rest)) if !rest.is_empty() => DiagnoseTarget::Session(id.to_string()),
            _ => {
                return Err(TelemetryError::invalid(format!(
                    "target {id:?} is not a goal (g_), workflow (w_) or session (s_) id"
                )));
            }
        };
        Ok(target)
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Goal(id) | Self::Workflow(id) | Self::Session(id) => id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LeafEffort {
    pub active_compute_ms: i64,
    pub async_background_ms: i64,
    pub system_queue_wait_ms: i64,
    pub human_wait_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DelegatedWait {
    pub sub_session_wait_ms: i64,
    pub child_workflow_wait_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Effort {
    pub leaves: LeafEffort,
    pub delegated: DelegatedWait,
    pub kinds: BTreeMap<SpanKind, i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub output: i64,
    pub reasoning: Option<i64>,
    pub cost_microusd: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tpm {
    pub total: f64,
    pub uncached: f64,
    pub output: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PointEvent {
    pub at_ms: i64,
    pub kind: PointKind,
    pub goal_id: Option<String>,
    pub workflow_id: Option<String>,
    pub session_id: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PanelBucket {
    pub from_ms: i64,
    pub to_ms: i64,
    pub effort: Effort,
    pub inflight: Effort,
    pub wall_ms: i64,
    pub tokens: Tokens,
    pub tpm: Tpm,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Panel {
    pub window: Window,
    pub bucket_ms: i64,
    pub goal_id: Option<String>,
    pub include_postmortem: bool,
    pub as_of_ms: i64,
    pub buckets: Vec<PanelBucket>,
    pub points: Vec<PointEvent>,
    pub points_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaterfallBar {
    pub kind: SpanKind,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub inflight: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaterfallSession {
    pub session_id: String,
    pub workflow_id: Option<String>,
    pub effort: Effort,
    pub bars: Vec<WaterfallBar>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalWaterfall {
    pub goal_id: String,
    pub as_of_ms: i64,
    pub sessions: Vec<WaterfallSession>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallSpan {
    pub seq: i64,
    pub turn_id: Option<String>,
    pub turn_seq: Option<i64>,
    pub batch_id: Option<String>,
    pub call_id: Option<String>,
    pub kind: SpanKind,
    pub name: Option<String>,
    pub precision: Precision,
    pub outcome: SpanOutcome,
    pub started_at_ms: i64,
    pub duration_ms: i64,
    pub ended_at_ms: i64,
    pub is_postmortem: bool,
    pub input_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub ttft_ms: Option<i64>,
    pub cost_microusd: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionCalls {
    pub session_id: String,
    pub items: Vec<CallSpan>,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlowSpan {
    pub session_id: String,
    pub seq: i64,
    pub goal_id: Option<String>,
    pub call_id: Option<String>,
    pub kind: SpanKind,
    pub name: Option<String>,
    pub precision: Precision,
    pub outcome: SpanOutcome,
    pub started_at_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub stages: i64,
    pub total_ms: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub backgrounded: i64,
    pub interrupted: i64,
}

impl Tally {
    pub(crate) fn add(&mut self, outcome: SpanOutcome, duration_ms: i64) {
        self.stages += 1;
        self.total_ms += duration_ms;
        let count = match outcome {
            SpanOutcome::Ok => &mut self.succeeded,
            SpanOutcome::Error | SpanOutcome::Timeout => &mut self.failed,
            SpanOutcome::Cancelled => &mut self.cancelled,
            SpanOutcome::Backgrounded => &mut self.backgrounded,
            SpanOutcome::InterruptedRestart => &mut self.interrupted,
        };
        *count += 1;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopSlow {
    pub window: Window,
    pub limit: u32,
    pub tools: Vec<SlowSpan>,
    pub scripts: Vec<SlowSpan>,
    pub jobs: Vec<SlowSpan>,
    pub queues: Vec<SlowSpan>,
    pub tallies: BTreeMap<SpanKind, Tally>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpikeBucket {
    pub from_ms: i64,
    pub to_ms: i64,
    pub kind: SpanKind,
    pub effort_ms: i64,
    pub baseline_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Anomalies {
    pub window: Window,
    pub bucket_ms: i64,
    pub points: Vec<PointEvent>,
    pub points_truncated: bool,
    pub spikes: Vec<SpikeBucket>,
    pub outcomes: BTreeMap<SpanKind, BTreeMap<SpanOutcome, i64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LeafShare {
    pub active_compute: f64,
    pub async_background: f64,
    pub system_queue_wait: f64,
    pub human_wait: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bottleneck {
    pub kind: SpanKind,
    pub name: Option<String>,
    pub count: i64,
    pub total_ms: i64,
    pub max_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnosis {
    pub target: DiagnoseTarget,
    pub as_of_ms: i64,
    pub effort: Effort,
    pub leaf_share: Option<LeafShare>,
    pub bottlenecks: Vec<Bottleneck>,
    pub spikes: Vec<SpikeBucket>,
    pub events: BTreeMap<PointKind, i64>,
}
