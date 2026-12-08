use std::sync::{Arc, Mutex};

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::hub::now_ms;

pub const PUSH_BACKLOG: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Clients,
    Artifacts,
    Sessions,
    Session,
    Config,
    Ui,
    DeskState,
    Goals,
    Goal,
    Workflow,
    Events,
    Reports,
    Jobs,
    Terminals,
    Switches,
    Journal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    Text,
    Thought,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InteractionKind {
    EventEnqueued,
    EventDropped,
    EventDelivered,
    SessionMessage,
    SessionCancel,
    SessionTakeover,
    SessionHandback,
    WorkflowDispatched,
    WorkflowReplaced,
    WorkflowSent,
    WorkflowTerminated,
    WorkflowVerified,
    WorkflowUnlocked,
    ChainMoved,
    WorkflowClosing,
    ReportPushed,
    ReportWithdrawn,
    ReportReplied,
    SubcallStarted,
    SubcallEnded,
    JobStarted,
    JobEnded,
    ResourceQueued,
    ResourceGranted,
    ResourceReleased,
    ResourceCancelled,
    ClientOnline,
    ClientOffline,
    ClientSwitch,
}

impl InteractionKind {
    pub const ALL: [InteractionKind; 29] = [
        Self::EventEnqueued,
        Self::EventDropped,
        Self::EventDelivered,
        Self::SessionMessage,
        Self::SessionCancel,
        Self::SessionTakeover,
        Self::SessionHandback,
        Self::WorkflowDispatched,
        Self::WorkflowReplaced,
        Self::WorkflowSent,
        Self::WorkflowTerminated,
        Self::WorkflowVerified,
        Self::WorkflowUnlocked,
        Self::ChainMoved,
        Self::WorkflowClosing,
        Self::ReportPushed,
        Self::ReportWithdrawn,
        Self::ReportReplied,
        Self::SubcallStarted,
        Self::SubcallEnded,
        Self::JobStarted,
        Self::JobEnded,
        Self::ResourceQueued,
        Self::ResourceGranted,
        Self::ResourceReleased,
        Self::ResourceCancelled,
        Self::ClientOnline,
        Self::ClientOffline,
        Self::ClientSwitch,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::EventEnqueued => "event.enqueued",
            Self::EventDropped => "event.dropped",
            Self::EventDelivered => "event.delivered",
            Self::SessionMessage => "session.message",
            Self::SessionCancel => "session.cancel",
            Self::SessionTakeover => "session.takeover",
            Self::SessionHandback => "session.handback",
            Self::WorkflowDispatched => "workflow.dispatched",
            Self::WorkflowReplaced => "workflow.replaced",
            Self::WorkflowSent => "workflow.sent",
            Self::WorkflowTerminated => "workflow.terminated",
            Self::WorkflowVerified => "workflow.verified",
            Self::WorkflowUnlocked => "workflow.unlocked",
            Self::ChainMoved => "chain.moved",
            Self::WorkflowClosing => "workflow.closing",
            Self::ReportPushed => "report.pushed",
            Self::ReportWithdrawn => "report.withdrawn",
            Self::ReportReplied => "report.replied",
            Self::SubcallStarted => "subcall.started",
            Self::SubcallEnded => "subcall.ended",
            Self::JobStarted => "job.started",
            Self::JobEnded => "job.ended",
            Self::ResourceQueued => "resource.queued",
            Self::ResourceGranted => "resource.granted",
            Self::ResourceReleased => "resource.released",
            Self::ResourceCancelled => "resource.cancelled",
            Self::ClientOnline => "client.online",
            Self::ClientOffline => "client.offline",
            Self::ClientSwitch => "client.switch",
        }
    }
}

impl Serialize for InteractionKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entity {
    Human,
    Desk,
    Router { session_id: Option<String> },
    Workflow { id: String },
    Session { id: String },
    Job { id: String },
    Resource { key: String, client: String },
    Client { name: String },
    Project { name: String },
    Plugin { id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Interaction {
    pub seq: u64,
    pub at: i64,
    pub kind: InteractionKind,
    pub from: Entity,
    pub to: Entity,
    pub goal_id: Option<String>,
    pub detail: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    kind: InteractionKind,
    from: Entity,
    to: Entity,
    goal_id: Option<String>,
    detail: Map<String, Value>,
}

impl Signal {
    pub fn new(kind: InteractionKind, from: Entity, to: Entity, goal_id: Option<String>, detail: Value) -> Signal {
        let Value::Object(detail) = detail else {
            unreachable!("the detail of {} is built as a JSON object", kind.name());
        };
        Signal {
            kind,
            from,
            to,
            goal_id,
            detail,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Push {
    Changed {
        kind: ChangeKind,
        id: Option<String>,
    },
    Delta {
        session_id: String,
        turn_id: String,
        kind: DeltaKind,
        text: String,
    },
    Interaction(Interaction),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Received {
    Push(Push),
    Missed(u64),
}

#[derive(Debug, Clone)]
pub struct PushPort {
    sender: broadcast::Sender<Push>,
    seq: Arc<Mutex<u64>>,
}

impl PushPort {
    pub fn new(backlog: usize) -> PushPort {
        let (sender, _) = broadcast::channel(backlog);
        PushPort {
            sender,
            seq: Arc::new(Mutex::new(0)),
        }
    }

    pub fn changed(&self, kind: ChangeKind, id: Option<String>) {
        self.publish(Push::Changed { kind, id });
    }

    pub fn delta(&self, session_id: String, turn_id: String, kind: DeltaKind, text: String) {
        self.publish(Push::Delta {
            session_id,
            turn_id,
            kind,
            text,
        });
    }

    pub fn interaction(&self, signal: Signal) {
        let Signal {
            kind,
            from,
            to,
            goal_id,
            detail,
        } = signal;
        let mut seq = self.seq.lock().expect("interaction seq mutex poisoned");
        *seq += 1;
        self.publish(Push::Interaction(Interaction {
            seq: *seq,
            at: now_ms(),
            kind,
            from,
            to,
            goal_id,
            detail,
        }));
    }

    pub fn subscribe(&self) -> PushSubscription {
        PushSubscription {
            receiver: self.sender.subscribe(),
        }
    }

    fn publish(&self, push: Push) {
        match self.sender.send(push) {
            Ok(_subscribers) => {}
            Err(_no_subscriber) => {}
        }
    }
}

pub struct PushSubscription {
    receiver: broadcast::Receiver<Push>,
}

impl PushSubscription {
    pub async fn next(&mut self) -> Option<Received> {
        match self.receiver.recv().await {
            Ok(push) => Some(Received::Push(push)),
            Err(RecvError::Lagged(missed)) => Some(Received::Missed(missed)),
            Err(RecvError::Closed) => None,
        }
    }
}
