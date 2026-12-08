use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ail_proto::{EffectLedger, LINK_CLOSED, Msg, Outcome, types};
use ail_testkit::contract_yaml;
use tokio::sync::oneshot;

fn effect_types_from_contract() -> Vec<(String, String)> {
    let doc = contract_yaml("proto/families.yaml");
    let mut found = Vec::new();
    for (fam, entries) in doc["families"].as_mapping().expect("families map") {
        for entry in entries.as_sequence().expect("entries") {
            if entry.get("effect").and_then(|e| e.as_bool()) == Some(true) {
                assert_eq!(
                    entry["dir"].as_str(),
                    Some("desk->daemon"),
                    "effect requests come from the desk"
                );
                found.push((
                    fam.as_str().expect("fam").to_string(),
                    entry["t"].as_str().expect("t").to_string(),
                ));
            }
        }
    }
    found
}

#[test]
fn contract_proto_effect_types_are_desk_requests() {
    let listed = effect_types_from_contract();
    let registered: Vec<(String, String)> = types()
        .filter(|ty| ty.effect)
        .map(|ty| (ty.fam.to_string(), ty.t.to_string()))
        .collect();
    assert_eq!(registered, listed);
}

fn done(tag: &str) -> Outcome {
    Ok(Msg::new("project", "ok", serde_json::json!({"tag": tag})).expect("ok message"))
}

#[tokio::test]
async fn contract_proto_effect_ledger_replays_a_finished_effect() {
    let ledger = EffectLedger::new(8);
    let runs = AtomicUsize::new(0);
    let first = ledger
        .run("e_1", || async {
            runs.fetch_add(1, Ordering::SeqCst);
            done("first")
        })
        .await;
    let second = ledger
        .run("e_1", || async {
            runs.fetch_add(1, Ordering::SeqCst);
            done("second")
        })
        .await;
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the duplicate is not executed");
    assert_eq!(first, second, "the duplicate replays the original result");
}

#[tokio::test]
async fn contract_proto_effect_ledger_duplicate_waits_for_the_running_one() {
    let ledger = Arc::new(EffectLedger::new(8));
    let runs = Arc::new(AtomicUsize::new(0));
    let (release, released) = oneshot::channel::<()>();
    let first = {
        let ledger = ledger.clone();
        let runs = runs.clone();
        tokio::spawn(async move {
            ledger
                .run("e_2", || async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    released.await.expect("released");
                    done("slow")
                })
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = {
        let ledger = ledger.clone();
        let runs = runs.clone();
        tokio::spawn(async move {
            ledger
                .run("e_2", || async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    done("duplicate")
                })
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!second.is_finished(), "the duplicate waits for the running effect");
    release.send(()).expect("release the slow effect");
    let first = first.await.expect("first task");
    let second = second.await.expect("second task");
    assert_eq!(first, second);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn contract_proto_effect_ledger_abandoned_effect_runs_again() {
    let ledger = Arc::new(EffectLedger::new(8));
    let (_never, pending) = oneshot::channel::<()>();
    let runner = {
        let ledger = ledger.clone();
        tokio::spawn(async move {
            ledger
                .run("e_3", || async move {
                    pending.await.expect_err("never released");
                    done("never")
                })
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let waiter = {
        let ledger = ledger.clone();
        tokio::spawn(async move { ledger.run("e_3", || async { done("waiter") }).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    runner.abort();
    let waited = waiter.await.expect("waiter task");
    assert_eq!(waited.expect_err("abandoned").code, LINK_CLOSED);
    let rerun = ledger.run("e_3", || async { done("rerun") }).await;
    assert_eq!(rerun, done("rerun"), "an abandoned effect executes on the next delivery");
}

#[tokio::test]
async fn contract_proto_effect_ledger_keeps_a_bounded_history() {
    let ledger = EffectLedger::new(2);
    for id in ["a", "b", "c"] {
        ledger.run(id, || async move { done(id) }).await.expect("ok");
    }
    let again = ledger.run("a", || async { done("again") }).await;
    assert_eq!(again, done("again"), "the oldest finished effect was evicted");
    let kept = ledger.run("c", || async { done("not run") }).await;
    assert_eq!(kept, done("c"));
}
