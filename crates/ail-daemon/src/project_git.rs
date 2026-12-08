use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::sync::oneshot;

const KEY_PREFIX: &str = "core:project-git:";

pub(crate) struct ProjectGit {
    instance: String,
    client: String,
    lanes: Mutex<HashMap<String, Arc<Lane>>>,
}

struct Lane {
    key: String,
    instance: String,
    client: String,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    busy: bool,
    waiters: VecDeque<oneshot::Sender<()>>,
}

pub(crate) struct Slot {
    lane: Arc<Lane>,
    source: String,
    effect_id: String,
}

impl ProjectGit {
    pub(crate) fn new(instance: String, client: String) -> ProjectGit {
        ProjectGit {
            instance,
            client,
            lanes: Mutex::new(HashMap::new()),
        }
    }

    fn lane(&self, project: &str) -> Arc<Lane> {
        let mut lanes = self.lanes.lock().expect("project git lanes mutex poisoned");
        lanes
            .entry(project.to_string())
            .or_insert_with(|| {
                Arc::new(Lane {
                    key: format!("{KEY_PREFIX}{project}"),
                    instance: self.instance.clone(),
                    client: self.client.clone(),
                    queue: Mutex::new(Queue::default()),
                })
            })
            .clone()
    }

    pub(crate) async fn acquire(&self, project: &str, source: &str, effect_id: &str) -> Slot {
        let lane = self.lane(project);
        let turn = {
            let mut queue = lane.queue.lock().expect("project git queue mutex poisoned");
            tracing::info!(
                event = "resource.hit",
                instance = %lane.instance,
                client = %lane.client,
                session_id = "",
                keys = %json!([lane.key]),
                source = %source,
                project = %project,
                effect_id = %effect_id,
            );
            if queue.busy {
                let (handover, turn) = oneshot::channel();
                queue.waiters.push_back(handover);
                tracing::info!(
                    event = "resource.queued",
                    instance = %lane.instance,
                    key = %lane.key,
                    client = %lane.client,
                    position = queue.waiters.len(),
                    source = %source,
                    effect_id = %effect_id,
                );
                Some(turn)
            } else {
                queue.busy = true;
                None
            }
        };
        if let Some(turn) = turn {
            turn.await
                .expect("a queued project git request is handed the slot; its sender lives in the lane");
        }
        tracing::info!(
            event = "resource.granted",
            instance = %lane.instance,
            key = %lane.key,
            client = %lane.client,
            session_id = "",
            source = %source,
            effect_id = %effect_id,
        );
        Slot {
            lane,
            source: source.to_string(),
            effect_id: effect_id.to_string(),
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut queue = self.lane.queue.lock().expect("project git queue mutex poisoned");
        tracing::info!(
            event = "resource.released",
            instance = %self.lane.instance,
            key = %self.lane.key,
            client = %self.lane.client,
            next = queue.waiters.len(),
            source = %self.source,
            effect_id = %self.effect_id,
        );
        queue.busy = false;
        while let Some(handover) = queue.waiters.pop_front() {
            if handover.send(()).is_ok() {
                queue.busy = true;
                break;
            }
        }
    }
}
