mod support;

use ail_engine::zones::sessions::{INVALID_REPORT, Note, SessionsCommand};
use ail_engine::{Actor, Command};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{
    Bench, applied, end_turn, goal_created, inbox_ops, input_block, opened, ops, script_input, tick_notes, transitions,
    turn_effect,
};

async fn wake_at(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT wake_at FROM sessions WHERE id = ?1", session_id).await[0][0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_wake_registers_overwrites_and_fires_when_due() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-wake").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, workflow_id, id, _) = goal_created(&created);
    let (t1, script) = opened(&bench, &id).await;
    assert_eq!(bench.next_deadline().await, None);

    bench.backlog(&id, &[("instruction", "architect", json!({ "text": "check again" }))]).await;
    let first = end_turn(
        &bench,
        &id,
        &t1,
        script_input(script),
        json!({ "state": "progress", "summary": "waiting", "wake_after_s": 30 }),
    )
    .await;
    let first_wake = bench.now() + 30_000;
    let (_, notes) = applied(&first);
    assert!(transitions(&notes).is_empty(), "a pending wake keeps the workflow running: {notes:?}");
    assert_eq!(wake_at(&bench, &id).await, json!(first_wake));
    assert_eq!(bench.next_deadline().await, Some(first_wake));
    let (t2, input) = turn_effect(&first, "c2");
    let script = input.script.clone().expect("a script turn carries script input");
    assert_eq!(script["turn_seq"], json!(2));
    assert_eq!(script["prev_report"], json!({ "state": "progress", "summary": "waiting", "wake_after_s": 30 }));
    assert_eq!(
        script["trigger_message"],
        json!([{ "kind": "event_envelope", "origin_kind": "architect", "summary": "check again", "content": { "text": "check again" } }])
    );
    let (t2, input) = (t2.to_string(), input.clone());

    let second = end_turn(
        &bench,
        &id,
        &t2,
        input,
        json!({ "state": "progress", "summary": "still waiting", "wake_after_s": 60 }),
    )
    .await;
    let wake = bench.now() + 60_000;
    assert!(second.effects.is_empty(), "{:?}", second.effects);
    assert_eq!(
        bench.rows("SELECT id, wake_at FROM sessions WHERE wake_at IS NOT NULL AND id = ?1", &id).await,
        [[json!(id), json!(wake)]],
        "the new wake replaces the pending one"
    );
    assert_eq!(bench.next_deadline().await, Some(wake));
    assert_eq!(bench.rows("SELECT state FROM workflows WHERE id = ?1", &workflow_id).await, [[json!("running")]]);

    bench.clock.advance(wake - 1 - bench.now());
    let early = bench.tick().await;
    assert!(early.effects.is_empty(), "nothing is due yet: {:?}", early.effects);
    assert!(tick_notes(&early).is_empty());
    assert_eq!(wake_at(&bench, &id).await, json!(wake));

    bench.clock.advance(1);
    let due = bench.tick().await;
    assert_eq!(inbox_ops(&tick_notes(&due)), ops(&[("enqueue", 1), ("deliver", 1)]));
    let (t3, input) = turn_effect(&due, "c2");
    assert_eq!(input.blocks, [input_block("system_info", "engine", "wake", json!({ "wake_at": wake }))]);
    let script = input.script.as_ref().expect("a script turn carries script input");
    assert_eq!(script["trigger_message"][0]["kind"], json!("system_info"));
    assert_eq!(bench.rows("SELECT trigger FROM turns WHERE id = ?1", t3).await, [[json!("wake")]]);
    assert_eq!(wake_at(&bench, &id).await, Value::Null);
    assert_eq!(bench.next_deadline().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_wake_survives_a_manual_release() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-close").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, _, id, _) = goal_created(&created);
    let (t1, script) = opened(&bench, &id).await;
    end_turn(
        &bench,
        &id,
        &t1,
        script_input(script),
        json!({ "state": "progress", "summary": "waiting", "wake_after_s": 30 }),
    )
    .await;
    let wake = bench.now() + 30_000;

    let closed = bench
        .apply(Actor::Human, Command::Sessions(SessionsCommand::Close { session_id: id.clone() }))
        .await
        .expect("close the session");
    assert!(closed.effects.is_empty(), "the script process is already gone: {:?}", closed.effects);
    assert_eq!(wake_at(&bench, &id).await, json!(wake), "a manual release keeps the wake");
    assert_eq!(bench.next_deadline().await, Some(wake));

    bench.clock.advance(wake - bench.now());
    let due = bench.tick().await;
    assert_eq!(inbox_ops(&tick_notes(&due)), ops(&[("enqueue", 1), ("deliver", 1)]));
    turn_effect(&due, "c2");
    assert_eq!(bench.count("turns").await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_8_wake_after_s_needs_a_positive_count_with_progress() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-8-invalid").await;
    for (why, report) in [
        ("zero", json!({ "state": "progress", "summary": "s", "wake_after_s": 0 })),
        ("text", json!({ "state": "progress", "summary": "s", "wake_after_s": "30" })),
        ("too far", json!({ "state": "progress", "summary": "s", "wake_after_s": u64::MAX })),
        ("done", json!({ "state": "done", "summary": "s", "wake_after_s": 30 })),
    ] {
        let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
        let (_, _, id, _) = goal_created(&created);
        let (turn, script) = opened(&bench, &id).await;
        let ended = end_turn(&bench, &id, &turn, script_input(script), report).await;
        let (_, notes) = applied(&ended);
        assert!(
            notes.iter().any(|note| matches!(note, Note::ReportRejected { code, .. } if code == INVALID_REPORT)),
            "{why}: {notes:?}"
        );
        assert_eq!(wake_at(&bench, &id).await, Value::Null, "{why}");
    }
    assert_eq!(bench.next_deadline().await, None);
}
