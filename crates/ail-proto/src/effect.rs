use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::Mutex;

use tokio::sync::watch;

use crate::error::{ErrBody, LINK_CLOSED};
use crate::msg::Msg;

pub type Outcome = Result<Msg, ErrBody>;

enum Entry {
    Running(watch::Receiver<Option<Outcome>>),
    Done(Outcome),
}

struct Ledger {
    entries: HashMap<String, Entry>,
    done: VecDeque<String>,
}

pub struct EffectLedger {
    keep: usize,
    ledger: Mutex<Ledger>,
}

enum Role {
    Run(watch::Sender<Option<Outcome>>),
    Wait(watch::Receiver<Option<Outcome>>),
    Replay(Outcome),
}

impl EffectLedger {
    pub fn new(keep: usize) -> EffectLedger {
        assert!(keep > 0, "the effect ledger keeps at least one finished effect");
        EffectLedger {
            keep,
            ledger: Mutex::new(Ledger {
                entries: HashMap::new(),
                done: VecDeque::new(),
            }),
        }
    }

    pub async fn run<F, Fut>(&self, effect_id: &str, execute: F) -> Outcome
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Outcome>,
    {
        let role = {
            let mut ledger = self.ledger.lock().expect("effect ledger mutex poisoned");
            match ledger.entries.get(effect_id) {
                Some(Entry::Done(outcome)) => Role::Replay(outcome.clone()),
                Some(Entry::Running(running)) => Role::Wait(running.clone()),
                None => {
                    let (tx, rx) = watch::channel(None);
                    ledger
                        .entries
                        .insert(effect_id.to_string(), Entry::Running(rx));
                    Role::Run(tx)
                }
            }
        };
        match role {
            Role::Replay(outcome) => outcome,
            Role::Wait(mut running) => match running.wait_for(Option::is_some).await {
                Ok(outcome) => outcome.clone().expect("wait_for returns a finished outcome"),
                Err(_) => Err(ErrBody::new(
                    LINK_CLOSED,
                    format!("effect {effect_id} was abandoned before it finished"),
                )),
            },
            Role::Run(tx) => {
                let mut guard = Abandon {
                    ledger: self,
                    effect_id,
                    armed: true,
                };
                let outcome = execute().await;
                self.finish(effect_id, outcome.clone());
                guard.armed = false;
                tx.send_replace(Some(outcome.clone()));
                outcome
            }
        }
    }

    fn finish(&self, effect_id: &str, outcome: Outcome) {
        let mut ledger = self.ledger.lock().expect("effect ledger mutex poisoned");
        ledger
            .entries
            .insert(effect_id.to_string(), Entry::Done(outcome));
        ledger.done.push_back(effect_id.to_string());
        while ledger.done.len() > self.keep {
            if let Some(oldest) = ledger.done.pop_front() {
                ledger.entries.remove(&oldest);
            }
        }
    }
}

struct Abandon<'a> {
    ledger: &'a EffectLedger,
    effect_id: &'a str,
    armed: bool,
}

impl Drop for Abandon<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.ledger
                .ledger
                .lock()
                .expect("effect ledger mutex poisoned")
                .entries
                .remove(self.effect_id);
        }
    }
}
