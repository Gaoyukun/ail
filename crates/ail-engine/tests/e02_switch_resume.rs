mod support;

use ail_engine::zones::clients::{ClientsCommand, ClientsReply, SwitchEnding};
use ail_engine::zones::sessions::{
    DAEMON_RESTARTED, Exit, InputBlock, Note, Owner, RESTART_LIMIT, SessionsCommand, SessionsEffect, TurnFailure, TurnInput,
};
use ail_engine::{Actor, Command, EffectAction, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, input_block, notes, turn_effect};

const C1: &str = "c1";

fn user(text: &str) -> InputBlock {
    input_block("user_message", "human", text, json!({ "text": text }))
}

fn turn(outcome: &Outcome) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, C1);
    (turn_id.to_string(), input.clone())
}

fn cold_starts(outcome: &Outcome) -> Vec<String> {
    outcome
        .effects
        .iter()
        .map(|effect| match &effect.action {
            EffectAction::Sessions(SessionsEffect::Open { session_id, resume, .. }) => {
                assert_eq!(resume.as_deref(), Some("ext-live"), "a cold start resumes the session: {effect:?}");
                session_id.clone()
            }
            other => panic!("only cold starts are sent after the switch: {other:?}"),
        })
        .collect()
}

fn hint(block: &InputBlock, turn_id: &str, count: i64) {
    assert_eq!((block.kind.as_str(), block.origin_kind.as_str()), ("system_info", "engine"), "{block:?}");
    assert_eq!(
        (&block.content["turn_id"], &block.content["why"]),
        (&json!(turn_id), &json!({ "reason": DAEMON_RESTARTED, "restart_count": count })),
        "{block:?}"
    );
}

async fn begin(bench: &Bench) -> i64 {
    bench
        .seed(format!(
            "INSERT INTO version_switches (client, from_version, to_version, artifact_sha256, phase, started_at) \
             VALUES ('{C1}', 'test', 'next', 'ab12', 'preflight', {now}); \
             UPDATE clients SET state = 'switching' WHERE name = '{C1}';",
            now = bench.now()
        ))
        .await;
    let open = bench
        .rows("SELECT id FROM version_switches WHERE client = ?1 AND ended_at IS NULL", C1)
        .await;
    open[0][0].as_i64().expect("a switch id is an integer")
}

fn switch_ended(switch_id: i64, ending: SwitchEnding) -> Command {
    Command::Clients(ClientsCommand::SwitchEnded {
        client: C1.to_string(),
        switch_id,
        ending,
        online: true,
    })
}

async fn switch_state(bench: &Bench, switch_id: i64) -> Vec<Value> {
    let mut row = bench
        .rows(
            "SELECT v.phase, v.error, v.ended_at IS NOT NULL, c.state FROM version_switches v \
             JOIN clients c ON c.name = v.client WHERE v.id = ?1",
            &switch_id.to_string(),
        )
        .await
        .remove(0);
    row[2] = json!(row[2] == json!(1));
    row
}

async fn release(bench: &Bench, switch_id: i64, ending: SwitchEnding) -> (Vec<String>, Outcome) {
    let released = bench
        .apply(Actor::Engine, switch_ended(switch_id, ending))
        .await
        .expect("release the held inputs");
    let Reply::Clients(ClientsReply::Released { resumed, .. }) = &released.reply else {
        panic!("the release names the resumed sessions: {:?}", released.reply);
    };
    (resumed.clone(), released)
}

async fn restarted(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput) -> Outcome {
    bench
        .apply(
            Actor::Client(C1.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                failure: TurnFailure {
                    code: DAEMON_RESTARTED.to_string(),
                    message: format!("turn {turn_id} was interrupted: the daemon is restarting for a version switch"),
                    reason: None,
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: None,
                    process_alive: None,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the drained turn is reported")
}

async fn exited(bench: &Bench, session_id: &str) -> Outcome {
    bench
        .apply(
            Actor::Client(C1.to_string()),
            Command::Sessions(SessionsCommand::Exited {
                session_id: session_id.to_string(),
                exit: Exit {
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    surviving_pids: Vec::new(),
                },
            }),
        )
        .await
        .expect("the drained idle session is reported")
}

async fn session(bench: &Bench, id: &str) -> Vec<Value> {
    bench
        .rows("SELECT status, restart_count, process_alive, error FROM sessions WHERE id = ?1", id)
        .await
        .remove(0)
}

async fn inbox(bench: &Bench, id: &str) -> Vec<String> {
    bench
        .rows("SELECT kind FROM session_inbox WHERE session_id = ?1 ORDER BY id", id)
        .await
        .into_iter()
        .map(|row| row[0].as_str().expect("an inbox kind is text").to_string())
        .collect()
}

fn stops(notes: &[Note]) -> Vec<String> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::TurnEnded { stop, .. } => Some(stop.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_switch_holds_inputs_from_preflight_and_resumes_after_it_ends() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e02-3-hold").await;
    let busy = bench.live_session(Owner::User, C1).await;
    let idle = bench.live_session(Owner::User, C1).await;
    let (t1, first) = turn(&bench.say(&busy, "fix the parser").await);
    let switch_id = begin(&bench).await;

    let said = bench.say(&idle, "rename the flag").await;
    assert!(said.effects.is_empty(), "no turn starts on a live session during preflight: {:?}", said.effects);
    let failed = restarted(&bench, &busy, &t1, first).await;
    assert_eq!(stops(&notes(&failed)), ["interrupted_restart"]);
    assert!(failed.effects.is_empty(), "no close, no turn and no cold start before draining: {:?}", failed.effects);
    assert_eq!(session(&bench, &busy).await, [json!("ready"), json!(1), json!(0), Value::Null]);
    assert_eq!(inbox(&bench, &busy).await, ["resume"]);
    assert_eq!(
        bench.rows("SELECT outcome FROM turns WHERE id = ?1", &t1).await,
        [[json!("interrupted_restart")]]
    );

    assert!(exited(&bench, &idle).await.effects.is_empty());
    let later = bench.say(&busy, "and add a test").await;
    assert!(later.effects.is_empty(), "no cold start during the switch: {:?}", later.effects);
    let again = bench.say(&idle, "and the docs").await;
    assert!(again.effects.is_empty(), "no cold start during the switch: {:?}", again.effects);
    let handshake = "the new build did not answer the handshake";
    let (resumed, released) = release(&bench, switch_id, SwitchEnding::RolledBack(handshake.to_string())).await;
    assert_eq!(resumed, [busy.clone()]);
    assert_eq!(cold_starts(&released), [busy.clone(), idle.clone()], "the resumed session is sent first");
    assert_eq!(
        switch_state(&bench, switch_id).await,
        [json!("failed"), json!(handshake), json!(true), json!("online")],
        "a rollback during preflight ends the switch as failed"
    );
    let again = bench
        .apply(Actor::Engine, switch_ended(switch_id, SwitchEnding::Done))
        .await
        .expect("a second end is answered");
    assert_eq!(
        again.reply,
        Reply::Clients(ClientsReply::AlreadyEnded {
            client: C1.to_string(),
            switch_id
        })
    );
    assert!(again.effects.is_empty(), "{:?}", again.effects);

    let (t2, input) = turn(&bench.live_opened(C1, &busy).await);
    let [original, note, waiting] = input.blocks.as_slice() else {
        panic!("the original input, the restart hint, then the message sent during the switch: {:?}", input.blocks);
    };
    assert_eq!((original, waiting), (&user("fix the parser"), &user("and add a test")));
    hint(note, &t1, 1);
    assert_ne!(t2, t1);
    let (_, input) = turn(&bench.live_opened(C1, &idle).await);
    assert_eq!(input.blocks, [user("rename the flag"), user("and the docs")], "the idle session only gets its messages");
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_4_switch_breaker_fails_a_session_interrupted_too_many_times_in_a_row() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e02-4-breaker").await;
    let id = bench.live_session(Owner::User, C1).await;
    let (mut turn_id, mut current) = turn(&bench.say(&id, "fix the parser").await);
    for count in 1..RESTART_LIMIT {
        let switch_id = begin(&bench).await;
        restarted(&bench, &id, &turn_id, current).await;
        assert_eq!(session(&bench, &id).await, [json!("ready"), json!(count), json!(0), Value::Null]);
        let (resumed, released) = release(&bench, switch_id, SwitchEnding::Done).await;
        assert_eq!(resumed, [id.clone()], "interruption {count} resumes");
        assert_eq!(cold_starts(&released), [id.clone()]);
        let (next, input) = turn(&bench.live_opened(C1, &id).await);
        assert_eq!(input.blocks[0], user("fix the parser"), "interruption {count} resends the original input");
        hint(&input.blocks[1], &turn_id, count);
        (turn_id, current) = (next, input);
    }

    let switch_id = begin(&bench).await;
    let tripped = restarted(&bench, &id, &turn_id, current).await;
    let reasons: Vec<String> = notes(&tripped)
        .into_iter()
        .filter_map(|note| match note {
            Note::ResumeRequired { reason, .. } => Some(reason),
            _ => None,
        })
        .collect();
    let [reason] = reasons.as_slice() else {
        panic!("the breaker asks for a manual resume once: {reasons:?}");
    };
    assert!(
        reason.starts_with("DAEMON_RESTARTED: ") && reason.contains(&format!("{RESTART_LIMIT} times in a row")),
        "{reason}"
    );
    assert_eq!(session(&bench, &id).await, [json!("failed"), json!(RESTART_LIMIT), json!(0), json!(reason)]);
    assert!(inbox(&bench, &id).await.is_empty(), "nothing resumes on its own");
    let (resumed, released) = release(&bench, switch_id, SwitchEnding::Done).await;
    assert!(resumed.is_empty() && released.effects.is_empty(), "{resumed:?} {:?}", released.effects);
}

#[tokio::test(flavor = "multi_thread")]
async fn e02_3_a_switch_end_whose_release_fails_rolls_back_and_ends_once_the_release_can_run() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e02-3-one-tx").await;
    let id = bench.live_session(Owner::User, C1).await;
    let switch_id = begin(&bench).await;
    assert!(bench.say(&id, "rename the flag").await.effects.is_empty());
    let body = bench.rows("SELECT body FROM session_inbox WHERE session_id = ?1", &id).await.remove(0).remove(0);
    bench
        .seed(format!("UPDATE session_inbox SET body = 'not json' WHERE session_id = '{id}';"))
        .await;

    let failed = bench
        .apply(Actor::Engine, switch_ended(switch_id, SwitchEnding::Done))
        .await
        .expect_err("a held input that cannot be delivered fails the whole switch end");
    assert!(failed.message.contains("is not JSON"), "{failed:?}");
    assert_eq!(
        switch_state(&bench, switch_id).await,
        [json!("preflight"), Value::Null, json!(false), json!("switching")],
        "the switch end rolls back with the failed release"
    );
    assert_eq!(inbox(&bench, &id).await, ["user_message"], "the held input stays held");

    let body = body.as_str().expect("an inbox body is text").replace('\'', "''");
    bench
        .seed(format!("UPDATE session_inbox SET body = '{body}' WHERE session_id = '{id}';"))
        .await;
    let (resumed, released) = release(&bench, switch_id, SwitchEnding::Done).await;
    assert!(resumed.is_empty(), "{resumed:?}");
    assert_eq!(
        switch_state(&bench, switch_id).await,
        [json!("done"), Value::Null, json!(true), json!("online")]
    );
    let (_, input) = turn(&released);
    assert_eq!(input.blocks, [user("rename the flag")]);
}
