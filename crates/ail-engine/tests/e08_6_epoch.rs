mod support;

use ail_engine::zones::sessions::{
    Block, ContextUsage, Injection, Note, Owner, SessionsCommand, SessionsEffect, TurnEnd, TurnInput,
};
use ail_engine::{Actor, Command, EffectAction, Outcome};
use ail_store::{ChatBlockRow, EpochSnapshotRow, LogBatch, content_hash};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, input_block, turn_effect};

const CLIENT: &str = "c2";
const OVER: ContextUsage = ContextUsage { used: 170_000, size: 200_000 };
const UNDER: ContextUsage = ContextUsage { used: 150_000, size: 200_000 };
const NOTE: &str = "The user wants m1 shipped before m2; the m2 schema question is still open.";

async fn end(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput, text: &str, context: Option<ContextUsage>) -> Outcome {
    let blocks = if text.is_empty() {
        Vec::new()
    } else {
        vec![Block {
            kind: "assistant_message".to_string(),
            summary: text.chars().take(40).collect(),
            content: json!({ "text": text }),
        }]
    };
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks,
                    raw: text.to_string(),
                    usage: None,
                    context,
                    tool_spans: Vec::new(),
                    report: None,
                    duration_ms: 5,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn end is applied")
}

fn turn(outcome: &Outcome) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, CLIENT);
    (turn_id.to_string(), input.clone())
}

async fn inbox(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", session_id).await[0][0].clone()
}

fn rotated(notes: &[Note]) -> Vec<(String, i64, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::EpochRotated { session_id, epoch, snapshot_ref } => Some((session_id.clone(), *epoch, snapshot_ref.clone())),
            _ => None,
        })
        .collect()
}

fn handoff_failures(notes: &[Note]) -> Vec<(i64, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::EpochHandoffFailed { epoch, reason, .. } => Some((*epoch, reason.clone())),
            _ => None,
        })
        .collect()
}

fn snapshots(outcome: &Outcome) -> Vec<&EpochSnapshotRow> {
    outcome
        .appends
        .iter()
        .filter_map(|batch| match batch {
            LogBatch::Transcripts(transcripts) => Some(transcripts.epoch_snapshots.iter()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn chat_rows(outcome: &Outcome) -> Vec<&ChatBlockRow> {
    outcome
        .appends
        .iter()
        .filter_map(|batch| match batch {
            LogBatch::Transcripts(transcripts) => Some(transcripts.chat_blocks.iter()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn item<'a>(inject: &'a Injection, name: &str) -> &'a Value {
    &inject
        .items
        .iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| panic!("no {name} item in {inject:?}"))
        .value
}

fn names(inject: &Injection) -> Vec<&str> {
    inject.items.iter().map(|item| item.name.as_str()).collect()
}

fn user(text: &str) -> ail_engine::zones::sessions::InputBlock {
    input_block("user_message", "human", text, json!({ "text": text }))
}

fn orchestrator(workflow_id: &str) -> Owner {
    Owner::Workflow {
        workflow_id: workflow_id.to_string(),
        node_id: "plan".to_string(),
    }
}

async fn over_threshold(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput) -> (String, TurnInput) {
    let ended = end(bench, session_id, turn_id, input, "ok", Some(OVER)).await;
    assert!(rotated(&applied(&ended).1).is_empty(), "nothing rotates before the handoff note is in");
    let (handoff_id, handoff) = turn(&ended);
    assert!(handoff.handoff, "{handoff:?}");
    assert_eq!(handoff.inject, None, "the handoff turn stays in the old context");
    let [block] = handoff.blocks.as_slice() else {
        panic!("the handoff turn carries only the rotation instruction: {:?}", handoff.blocks);
    };
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("event_envelope", "engine"));
    assert!(block.content["text"].as_str().is_some_and(|text| text.contains("handoff note")), "{block:?}");
    (handoff_id, handoff)
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_6_architect_rotates_at_a_turn_boundary_keeping_session_inbox_and_workflow() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-6-rotate").await;
    bench.epic().await;
    let id = bench.live_session(orchestrator("w_arch"), CLIENT).await;

    let (t1, input) = turn(&bench.say(&id, "plan billing").await);
    assert!(input.inject.is_some(), "the first turn of epoch 0 is injected too");
    let waiting = bench.say(&id, "also split invoices out").await;
    assert!(waiting.effects.is_empty(), "a message during the turn waits: {:?}", waiting.effects);

    let (h, handoff) = over_threshold(&bench, &id, &t1, input).await;
    assert_eq!(handoff.blocks[0].content["epoch"], json!(1));
    assert_eq!(inbox(&bench, &id).await, json!(1), "the handoff turn goes ahead of the queued message, which stays queued");
    let during = bench.say(&id, "one more thing").await;
    assert!(during.effects.is_empty(), "the handoff turn is not interrupted: {:?}", during.effects);
    let workflow = bench.workflow("w_arch").await;

    let handed = end(&bench, &id, &h, handoff, NOTE, None).await;
    let (_, notes) = applied(&handed);
    let rotations = rotated(&notes);
    let [(session_id, epoch, snapshot_ref)] = rotations.as_slice() else {
        panic!("one rotation: {notes:?}");
    };
    assert_eq!((session_id.as_str(), *epoch), (id.as_str(), 1));
    let archived = snapshots(&handed);
    let [snapshot] = archived.as_slice() else {
        panic!("one epoch snapshot: {:?}", handed.appends.len());
    };
    assert_eq!((snapshot.session_id.as_str(), snapshot.epoch), (id.as_str(), 1));
    assert_eq!(&content_hash(&snapshot.content), snapshot_ref, "snapshot_ref names the archived snapshot");
    let stored: Value = serde_json::from_slice(&snapshot.content).expect("the snapshot is JSON");
    assert_eq!(stored["snapshot"]["role"], json!("architect"));
    assert_eq!(stored["snapshot"]["scopes"][0]["goal"]["id"], json!("g_epic"));
    assert_eq!(stored["snapshot"]["scopes"][0]["children"][0]["id"], json!("w_mo"));
    assert_eq!(stored["scope_budget"]["scopes"][0]["scope_id"], json!("g_epic/"));
    let rows = chat_rows(&handed);
    assert!(!rows.is_empty() && rows.iter().all(|row| row.context_epoch == 0), "the handoff turn is archived with epoch 0");
    let [close] = handed.effects.as_slice() else {
        panic!("the old context is closed first: {:?}", handed.effects);
    };
    assert_eq!(close.id, format!("fx_close_{id}_epoch1"));
    assert!(matches!(&close.action, EffectAction::Sessions(SessionsEffect::Close { session_id }) if *session_id == id));

    let session = bench.session(&id).await;
    assert_eq!((&session["context_epoch"], &session["status"]), (&json!(1), &json!("running")));
    assert_eq!(
        bench.rows("SELECT epoch, handoff_note FROM context_epochs WHERE session_id = ?1", &id).await,
        [vec![json!(1), json!(NOTE)]]
    );
    assert_eq!(
        bench.rows("SELECT id, context_epoch, trigger FROM turns WHERE session_id = ?1 ORDER BY seq", &id).await,
        [vec![json!(t1), json!(0), json!("user_message")], vec![json!(h), json!(0), json!("instruction")]]
    );
    assert_eq!(bench.workflow("w_arch").await, workflow, "the workflow topology does not move");
    assert_eq!(inbox(&bench, &id).await, json!(2));

    let closed = bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: id.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("the client reports the old context closed");
    let [open] = closed.effects.as_slice() else {
        panic!("a fresh context opens: {:?}", closed.effects);
    };
    assert_eq!(open.id, format!("fx_open_{id}_epoch1"));
    let EffectAction::Sessions(SessionsEffect::Open { session_id, harness, project, cwd, .. }) = &open.action else {
        panic!("not an open: {open:?}");
    };
    assert_eq!((session_id.as_str(), &harness["name"], project.as_deref()), (id.as_str(), &json!("claude"), Some("app")));
    assert_eq!(cwd, &None, "a project session reopens in its project, not in a stored directory");

    let reopened = bench.live_opened(CLIENT, &id).await;
    let (t3, input) = turn(&reopened);
    assert!(!input.handoff);
    assert_eq!(input.blocks, [user("also split invoices out"), user("one more thing")], "the inbox carries over");
    let inject = input.inject.clone().expect("the first turn of the new epoch is injected");
    assert_eq!(names(&inject), ["scope_budget", "epoch_snapshot", "handoff_note"]);
    assert_eq!(item(&inject, "handoff_note"), &json!(NOTE));
    assert_eq!(item(&inject, "epoch_snapshot"), &stored["snapshot"]);
    assert_eq!(item(&inject, "scope_budget"), &stored["scope_budget"]);
    assert!(inject.files.iter().any(|file| file.path == "README.md"), "project files are injected again");
    assert_eq!(
        bench.rows("SELECT context_epoch FROM turns WHERE id = ?1", &t3).await,
        [vec![json!(1)]]
    );
    assert_eq!(bench.workflow("w_arch").await, workflow, "reopening does not move the workflow either");

    let quiet = end(&bench, &id, &t3, input, "done", Some(UNDER)).await;
    assert!(quiet.effects.is_empty() && rotated(&applied(&quiet).1).is_empty(), "under the threshold nothing rotates");
    let (_, input) = turn(&bench.say(&id, "next").await);
    assert_eq!(input.inject, None, "only the first turn of an epoch is injected");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_6_a_failed_handoff_note_keeps_the_old_epoch_and_warns() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-6-failed").await;
    bench.epic().await;
    let id = bench.live_session(orchestrator("w_mo"), CLIENT).await;

    let (t1, input) = turn(&bench.say(&id, "own m1").await);
    bench.say(&id, "and the m1 tests?").await;
    let (h, handoff) = over_threshold(&bench, &id, &t1, input).await;
    let empty = end(&bench, &id, &h, handoff, "", None).await;
    let (_, notes) = applied(&empty);
    assert_eq!(handoff_failures(&notes), [(1, "the handoff turn wrote no note".to_string())]);
    assert!(rotated(&notes).is_empty() && snapshots(&empty).is_empty());
    let (t3, input) = turn(&empty);
    assert!(!input.handoff);
    assert_eq!(input.inject, None, "the old context goes on");
    assert_eq!(input.blocks, [user("and the m1 tests?")], "the queued message is delivered in the old epoch");

    bench.say(&id, "and docs?").await;
    let (h, handoff) = over_threshold(&bench, &id, &t3, input).await;
    let long = end(&bench, &id, &h, handoff, &"n".repeat(6_001), None).await;
    let (_, notes) = applied(&long);
    assert_eq!(
        handoff_failures(&notes),
        [(1, "the handoff note has 6001 characters, over the bound of 6000".to_string())]
    );
    assert!(rotated(&notes).is_empty());
    let (_, input) = turn(&long);
    assert_eq!(input.blocks, [user("and docs?")]);

    assert_eq!(bench.session(&id).await["context_epoch"], json!(0));
    assert_eq!(bench.count("context_epochs").await, 0);
    let journal = bench.journal_of("g_epic").await;
    assert_eq!(journal.iter().filter(|kind| *kind == "session.epoch_handoff_failed").count(), 2, "{journal:?}");
    assert!(!journal.iter().any(|kind| kind == "session.epoch_rotated"), "{journal:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_6_only_orchestrators_over_the_threshold_rotate() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-6-who").await;
    bench.epic().await;
    let worker = bench.live_session(orchestrator("w_probe"), CLIENT).await;
    let user = bench.live_session(Owner::User, CLIENT).await;
    let router = bench.live_session(Owner::Server, CLIENT).await;

    for id in [&worker, &user] {
        let (t1, input) = turn(&bench.say(id, "hi").await);
        let ended = end(&bench, id, &t1, input, "ok", Some(OVER)).await;
        assert!(ended.effects.is_empty(), "{id} never rotates: {:?}", ended.effects);
    }
    for context in [None, Some(UNDER), Some(ContextUsage { used: 9, size: 0 })] {
        let (t, input) = turn(&bench.say(&router, "status?").await);
        let ended = end(&bench, &router, &t, input, "ok", context).await;
        assert!(ended.effects.is_empty(), "{context:?} does not rotate the Router: {:?}", ended.effects);
    }

    let (t, input) = turn(&bench.say(&router, "status?").await);
    let (h, handoff) = over_threshold(&bench, &router, &t, input).await;
    let handed = end(&bench, &router, &h, handoff, NOTE, None).await;
    assert_eq!(rotated(&applied(&handed).1).len(), 1);
    assert_eq!(bench.session(&router).await["context_epoch"], json!(1));
    for id in [&worker, &user] {
        assert_eq!(bench.session(id).await["context_epoch"], json!(0));
    }
}
