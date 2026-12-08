use std::sync::{Arc, Barrier};
use std::thread;

use ail_desk::{Entity, InteractionKind, Push, PushPort, Received, Signal};
use serde_json::json;

const PRODUCERS: usize = 8;
const EACH: usize = 4_000;

#[tokio::test]
async fn f_4_interactions_from_concurrent_producers_reach_a_subscriber_in_seq_order() {
    let total = PRODUCERS * EACH;
    let port = PushPort::new(total);
    let mut subscription = port.subscribe();
    let start = Arc::new(Barrier::new(PRODUCERS));
    let producers: Vec<_> = (0..PRODUCERS)
        .map(|n| {
            let port = port.clone();
            let start = start.clone();
            thread::spawn(move || {
                start.wait();
                for _ in 0..EACH {
                    let from = Entity::Client { name: format!("c{n}") };
                    port.interaction(Signal::new(InteractionKind::ClientOnline, from, Entity::Desk, None, json!({ "version": "1" })));
                }
            })
        })
        .collect();
    for producer in producers {
        producer.join().expect("a producer thread");
    }
    let mut seqs = Vec::with_capacity(total);
    for _ in 0..total {
        match subscription.next().await {
            Some(Received::Push(Push::Interaction(interaction))) => seqs.push(interaction.seq),
            other => panic!("expected an interaction, got {other:?}"),
        }
    }
    let first_inversion = seqs.windows(2).position(|pair| pair[0] >= pair[1]);
    assert_eq!(first_inversion, None, "seq falls back at {first_inversion:?}: {:?}", first_inversion.map(|at| &seqs[at..at + 2]));
    assert_eq!((seqs.first(), seqs.last()), (Some(&1), Some(&(total as u64))), "every seq from 1 is sent once");
}
