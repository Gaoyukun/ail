mod support;

use ail_engine::zones::sessions::{
    Block, ContextUsage, InputBlock, NewSession, Note, Owner, RESTART_LIMIT, SessionsCommand, SessionsEffect, Settings,
    StartBy, TurnEnd, TurnInput,
};
use ail_engine::{Actor, Command, Effect, EffectAction, Outcome};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, goal_created, input_block, notes, only_effect, opened, turn_effect};

const USER: &str = "c1";
const NODE: &str = "c2";
const OVER: ContextUsage = ContextUsage { used: 170_000, size: 200_000 };
const NOTE: &str = "The user wants m1 shipped before m2.";

fn user(text: &str) -> InputBlock {
    input_block("user_message", "human", text, json!({ "text": text }))
}

fn turn(outcome: &Outcome, client: &str) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, client);
    (turn_id.to_string(), input.clone())
}

fn stops(notes: &[Note]) -> Vec<(String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::TurnEnded { turn_id, stop, .. } => Some((turn_id.clone(), stop.clone())),
            _ => None,
        })
        .collect()
}

fn moves(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SessionState { field, from, to, trigger, .. } if field == "status" => {
                Some(format!("{from}->{to} by {trigger}"))
            }
            _ => None,
        })
        .collect()
}

fn required(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::ResumeRequired { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .collect()
}

fn ids(effects: &[Effect]) -> Vec<String> {
    effects.iter().map(|effect| effect.id.clone()).collect()
}

fn close_of<'a>(outcome: &'a Outcome, session_id: &str) -> &'a Effect {
    let [close] = outcome.effects.as_slice() else {
        panic!("expected one close: {:?}", outcome.effects);
    };
    assert!(
        matches!(&close.action, EffectAction::Sessions(SessionsEffect::Close { session_id: id }) if id == session_id),
        "{close:?}"
    );
    close
}

async fn session(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT status, restart_count, error, close_sent_at IS NOT NULL, process_alive FROM sessions WHERE id = ?1",
            id,
        )
        .await
        .remove(0)
}

async fn turn_row(bench: &Bench, turn_id: &str) -> Vec<Value> {
    bench
        .rows("SELECT outcome, input IS NOT NULL, trigger FROM turns WHERE id = ?1", turn_id)
        .await
        .remove(0)
}

async fn inbox(bench: &Bench, id: &str) -> Vec<Vec<Value>> {
    bench
        .rows("SELECT kind, origin_kind FROM session_inbox WHERE session_id = ?1 ORDER BY id", id)
        .await
}

async fn closed(bench: &Bench, client: &str, id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(client.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: id.to_string(),
                killed_pids: vec![41],
            }),
        )
        .await
        .expect("the client reports the session closed")
}

async fn end(bench: &Bench, id: &str, turn_id: &str, input: TurnInput, text: &str, context: Option<ContextUsage>) -> Outcome {
    bench
        .apply(
            Actor::Client(NODE.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: text.chars().take(40).collect(),
                        content: json!({ "text": text }),
                    }],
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

fn hint(block: &InputBlock, turn_id: &str, why: Value) {
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("system_info", "engine"), "{block:?}");
    assert_eq!((&block.content["turn_id"], &block.content["why"]), (&json!(turn_id), &why), "{block:?}");
    assert!(block.content["text"].as_str().is_some_and(|text| text.contains("restarted")), "{block:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_an_interrupted_chat_resumes_its_turn_with_the_original_input() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-chat").await;
    let id = bench.live_session(Owner::User, USER).await;
    let (t1, first) = turn(&bench.say(&id, "fix the parser").await, USER);
    assert_eq!(first.blocks, [user("fix the parser")]);
    assert!(bench.say(&id, "and add a test").await.effects.is_empty(), "a message during the turn waits");

    let recovered = bench.recover().await;
    let recovered_notes = notes(&recovered);
    assert_eq!(stops(&recovered_notes), [(t1.clone(), "interrupted_restart".to_string())]);
    assert_eq!(moves(&recovered_notes), ["running->ready by interrupted_restart"]);
    assert!(required(&recovered_notes).is_empty(), "{recovered_notes:?}");
    let close = close_of(&recovered, &id).clone();
    assert_eq!(turn_row(&bench, &t1).await, [json!("interrupted_restart"), json!(1), json!("user_message")]);
    assert_eq!(session(&bench, &id).await, [json!("ready"), json!(1), Value::Null, json!(1), json!(1)]);
    assert_eq!(
        inbox(&bench, &id).await,
        [vec![json!("user_message"), json!("human")], vec![json!("resume"), json!("human")]]
    );

    let again = bench.recover().await;
    assert_eq!(ids(&again.effects), std::slice::from_ref(&close.id), "a second restart sends the same close again");
    assert!(notes(&again).is_empty(), "{:?}", again.reply);

    let cold = closed(&bench, USER, &id).await;
    let SessionsEffect::Open { resume, .. } = only_effect(&cold, USER) else {
        panic!("the resume entry cold-starts the chat: {:?}", cold.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-live"));
    let (t2, resumed) = turn(&bench.live_opened(USER, &id).await, USER);
    let [original, note, later] = resumed.blocks.as_slice() else {
        panic!("the original input, the restart hint, then the waiting message: {:?}", resumed.blocks);
    };
    assert_eq!((original, later), (&user("fix the parser"), &user("and add a test")));
    hint(note, &t1, json!({ "reason": "DESK_RESTARTED", "restart_count": 1 }));
    assert_eq!(turn_row(&bench, &t2).await, [Value::Null, json!(1), json!("user_message")]);
    assert_eq!(turn_row(&bench, &t1).await[1], json!(0), "the next turn takes over the kept input");
    assert!(inbox(&bench, &id).await.is_empty());

    bench.finish(USER, &id, &t2, resumed, "end_turn", None).await;
    assert_eq!(session(&bench, &id).await, [json!("ready"), json!(0), Value::Null, json!(0), json!(1)]);
    assert_eq!(turn_row(&bench, &t2).await[..2], [json!("completed"), json!(0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_a_taken_over_node_resumes_only_the_chat_turn_and_keeps_the_scheduled_input() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-held").await;
    let (_, id) = bench.chat_node("held").await;
    bench
        .seed(format!("UPDATE sessions SET external_session_id = 'ext-node' WHERE id = '{id}'"))
        .await;
    bench
        .control(SessionsCommand::Takeover { session_id: id.clone() })
        .await
        .expect("a person takes the node over");
    let (t1, _) = turn(&bench.say(&id, "look at the failing test").await, NODE);
    let posted = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: id.clone(),
                by: StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "carry on with m1" }),
            }),
        )
        .await
        .expect("the architect's message waits for the person");
    assert!(posted.effects.is_empty(), "{:?}", posted.effects);

    let recovered = bench.recover().await;
    assert_eq!(stops(&notes(&recovered)), [(t1.clone(), "interrupted_restart".to_string())]);
    close_of(&recovered, &id);
    let queued: Vec<Value> = inbox(&bench, &id).await.into_iter().map(|row| row[1].clone()).collect();
    assert_eq!(queued, [json!("architect"), json!("human")]);

    let cold = closed(&bench, NODE, &id).await;
    let SessionsEffect::Open { resume, .. } = only_effect(&cold, NODE) else {
        panic!("the interrupted chat cold-starts the held node: {:?}", cold.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-node"));
    let (t2, resumed) = turn(&bench.live_opened(NODE, &id).await, NODE);
    let [original, note] = resumed.blocks.as_slice() else {
        panic!("only the interrupted chat is resumed: {:?}", resumed.blocks);
    };
    assert_eq!(original, &user("look at the failing test"));
    hint(note, &t1, json!({ "reason": "DESK_RESTARTED", "restart_count": 1 }));
    assert_eq!(turn_row(&bench, &t2).await[2], json!("user_message"));
    let left: Vec<Value> = inbox(&bench, &id).await.into_iter().map(|row| row[1].clone()).collect();
    assert_eq!(left, [json!("architect")], "the scheduled input stays while the node is held");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_leaves_idle_sessions_alone() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-idle").await;
    let id = bench.live_session(Owner::User, USER).await;
    let (t1, input) = turn(&bench.say(&id, "hi").await, USER);
    bench.finish(USER, &id, &t1, input, "end_turn", None).await;
    let (_, node) = bench.chat_node("idle").await;

    let recovered = bench.recover().await;
    assert!(recovered.effects.is_empty(), "{:?}", recovered.effects);
    assert!(notes(&recovered).is_empty(), "{:?}", recovered.reply);
    for session_id in [&id, &node] {
        assert_eq!(session(&bench, session_id).await, [json!("ready"), json!(0), Value::Null, json!(0), json!(1)]);
        assert!(inbox(&bench, session_id).await.is_empty(), "{session_id} gets no resume");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_too_many_interruptions_in_a_row_fail_the_session() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-limit").await;
    let id = bench.live_session(Owner::User, USER).await;
    bench
        .seed(format!("UPDATE sessions SET restart_count = {} WHERE id = '{id}'", RESTART_LIMIT - 1))
        .await;
    let (t1, _) = turn(&bench.say(&id, "fix the parser").await, USER);

    let recovered = bench.recover().await;
    let recovered_notes = notes(&recovered);
    assert_eq!(moves(&recovered_notes), ["running->failed by interrupted_restart"]);
    let reasons = required(&recovered_notes);
    assert!(
        reasons.len() == 1 && reasons[0].starts_with("DESK_RESTARTED: ") && reasons[0].contains(&format!("{RESTART_LIMIT} times")),
        "{reasons:?}"
    );
    close_of(&recovered, &id);
    let row = session(&bench, &id).await;
    assert_eq!((&row[0], &row[1], &row[2]), (&json!("failed"), &json!(RESTART_LIMIT), &json!(reasons[0])));
    assert_eq!(turn_row(&bench, &t1).await[..2], [json!("interrupted_restart"), json!(1)], "the input stays for a retry");
    assert!(inbox(&bench, &id).await.is_empty(), "nothing resumes on its own");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_an_open_in_flight_is_sent_again_and_a_first_open_fails() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-open").await;
    let id = bench.live_session(Owner::User, USER).await;
    let closing = bench.control(SessionsCommand::Close { session_id: id.clone() }).await.expect("close the chat");
    close_of(&closing, &id);
    assert!(closed(&bench, USER, &id).await.effects.is_empty());
    let cold = bench.say(&id, "back").await;
    let SessionsEffect::Open { resume, .. } = only_effect(&cold, USER) else {
        panic!("the message cold-starts the chat: {:?}", cold.effects);
    };
    assert_eq!(resume.as_deref(), Some("ext-live"));

    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: USER.to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a chat");
    let SessionsEffect::Open { session_id: fresh, .. } = only_effect(&created, USER) else {
        panic!("creating a chat opens it: {:?}", created.effects);
    };
    let fresh = fresh.clone();

    let recovered = bench.recover().await;
    assert_eq!(ids(&recovered.effects), [cold.effects[0].id.clone()], "only the cold start is sent again");
    assert_eq!(recovered.effects[0].action, cold.effects[0].action);
    let recovered_notes = notes(&recovered);
    assert_eq!(moves(&recovered_notes), ["running->failed by interrupted_restart"]);
    let reasons = required(&recovered_notes);
    assert!(reasons.len() == 1 && reasons[0].starts_with("DESK_RESTARTED: "), "{reasons:?}");
    assert_eq!(session(&bench, &fresh).await[..3], [json!("failed"), json!(0), json!(reasons[0])]);
    assert_eq!(session(&bench, &id).await[0], json!("running"), "the cold start is still on its way");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_a_config_change_in_flight_is_sent_again_under_its_id() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-config").await;
    let id = bench.live_session(Owner::User, USER).await;
    let idle = bench.live_session(Owner::User, USER).await;
    let changing = bench
        .control(SessionsCommand::Configure {
            session_id: id.clone(),
            config_id: "model".to_string(),
            value: "m2".to_string(),
        })
        .await
        .expect("change the model");
    let [sent] = changing.effects.as_slice() else {
        panic!("the change is sent at once: {:?}", changing.effects);
    };
    assert!(matches!(&sent.action, EffectAction::Sessions(SessionsEffect::Configure { .. })), "{sent:?}");

    let recovered = bench.recover().await;
    assert_eq!(recovered.effects, changing.effects, "the same change goes out again under its id");
    assert!(notes(&recovered).is_empty(), "{:?}", recovered.reply);
    assert_eq!(
        bench.rows("SELECT json_extract(config_change, '$.status') FROM sessions WHERE id = ?1", &id).await,
        [vec![json!("applying")]]
    );
    assert!(inbox(&bench, &idle).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_a_rotation_in_flight_is_sent_again_under_its_epoch_ids() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-epoch").await;
    bench.epic().await;
    let id = bench
        .live_session(
            Owner::Workflow {
                workflow_id: "w_arch".to_string(),
                node_id: "plan".to_string(),
            },
            NODE,
        )
        .await;
    let (t1, input) = turn(&bench.say(&id, "plan billing").await, NODE);
    let (h, handoff) = turn(&end(&bench, &id, &t1, input, "ok", Some(OVER)).await, NODE);
    assert!(handoff.handoff, "{handoff:?}");
    let handed = end(&bench, &id, &h, handoff, NOTE, None).await;
    assert_eq!(ids(&handed.effects), [format!("fx_close_{id}_epoch1")]);

    let recovered = bench.recover().await;
    assert_eq!(ids(&recovered.effects), [format!("fx_close_{id}_epoch1")]);
    assert_eq!(recovered.effects[0].action, handed.effects[0].action);
    let reopening = closed(&bench, NODE, &id).await;
    assert_eq!(ids(&reopening.effects), [format!("fx_open_{id}_epoch1")]);
    let recovered = bench.recover().await;
    assert_eq!(ids(&recovered.effects), [format!("fx_open_{id}_epoch1")]);
    assert_eq!(recovered.effects[0].action, reopening.effects[0].action);
    assert!(notes(&recovered).is_empty(), "{:?}", recovered.reply);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_an_interrupted_handoff_turn_keeps_the_old_epoch() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-handoff").await;
    bench.epic().await;
    let id = bench
        .live_session(
            Owner::Workflow {
                workflow_id: "w_arch".to_string(),
                node_id: "plan".to_string(),
            },
            NODE,
        )
        .await;
    let (t1, input) = turn(&bench.say(&id, "plan billing").await, NODE);
    let (h, _) = turn(&end(&bench, &id, &t1, input, "ok", Some(OVER)).await, NODE);

    let recovered = bench.recover().await;
    let recovered_notes = notes(&recovered);
    assert_eq!(stops(&recovered_notes), [(h.clone(), "interrupted_restart".to_string())]);
    let failures: Vec<(i64, String)> = recovered_notes
        .iter()
        .filter_map(|note| match note {
            Note::EpochHandoffFailed { epoch, reason, .. } => Some((*epoch, reason.clone())),
            _ => None,
        })
        .collect();
    assert!(
        failures.len() == 1 && failures[0].0 == 1 && failures[0].1.starts_with("DESK_RESTARTED: "),
        "{failures:?}"
    );
    close_of(&recovered, &id);
    assert!(inbox(&bench, &id).await.is_empty(), "a handoff turn is not resumed");
    assert_eq!(bench.session(&id).await["context_epoch"], json!(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_4_restart_an_interrupted_script_turn_is_cancelled_and_fails() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-4-restart-script").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, _, id, _) = goal_created(&created);
    let (t1, _) = opened(&bench, &id).await;

    let recovered = bench.recover().await;
    let [cancel] = recovered.effects.as_slice() else {
        panic!("the script turn is cancelled: {:?}", recovered.effects);
    };
    assert_eq!(cancel.id, format!("fx_cancel_{t1}"));
    assert_eq!(
        cancel.action,
        EffectAction::Sessions(SessionsEffect::Cancel {
            session_id: id.clone(),
            turn_id: t1.clone(),
        })
    );
    let recovered_notes = notes(&recovered);
    assert_eq!(stops(&recovered_notes), [(t1.clone(), "interrupted_restart".to_string())]);
    assert!(moves(&recovered_notes).contains(&"running->failed by interrupted_restart".to_string()), "{recovered_notes:?}");
    let reasons = required(&recovered_notes);
    assert!(reasons.len() == 1 && reasons[0].starts_with("DESK_RESTARTED: script turn"), "{reasons:?}");
    assert_eq!(turn_row(&bench, &t1).await, [json!("interrupted_restart"), json!(1), json!("instruction")]);
    assert_eq!(session(&bench, &id).await[..3], [json!("failed"), json!(1), json!(reasons[0])]);
}
