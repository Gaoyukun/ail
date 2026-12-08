mod support;

use ail_config::{PERMISSION_FORBIDDEN, UNKNOWN_ROLE};
use ail_engine::zones::sessions::{
    NewSession, Note, OpenedInfo, Owner, SessionsCommand, SessionsEffect, SessionsReply, Settings, TurnInput,
};
use ail_engine::{AUTHZ_DENIED, Actor, Command, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, inbox_ops, input_block, only_effect, ops, turn_effect};

const PLUGIN: &str = "version: 1
roles:
  - name: checker
    executor: script
    script: {mode: report_file, argv: [check, '{plugin}/scripts/check.txt'], timeout_s: 30}
    permissions: [workspace_read]
  - {name: helper, prompt: prompts/helper.md, permissions: [workspace_read]}
  - {name: reviewer, prompt: prompts/helper.md, permissions: [workspace_read, report_review]}
  - {name: writer, prompt: prompts/helper.md, permissions: [workspace_write]}
workflows:
  - name: check-flow
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: check, role: checker}
goals:
  - name: check
    input_schema: {type: object}
    nodes:
      - {id: run, workflow: check-flow}
";

const FILES: [(&str, &str); 2] = [
    ("tools/.ail/plugin.yaml", PLUGIN),
    ("tools/.ail/prompts/helper.md", "Help the session that called you."),
];

async fn bench(dir: &std::path::Path, instance: &str) -> Bench {
    Bench::open_with(dir, instance, &FILES).await
}

async fn user_parent(bench: &Bench, permissions: &[&str]) -> String {
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: "c2".to_string(),
                project: None,
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("open a free session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, "c2") else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let id = session_id.clone();
    bench
        .seed(format!("UPDATE sessions SET status = 'ready', process_alive = 1, cwd = '/home' WHERE id = '{id}'"))
        .await;
    id
}

async fn call(bench: &Bench, caller: &str, preset: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Session(caller.to_string()),
            Command::Sessions(SessionsCommand::Call {
                preset: preset.to_string(),
                request: "check src".to_string(),
                paths: vec!["src/lib.rs".to_string()],
            }),
        )
        .await
}

fn called(outcome: &Outcome) -> (String, String) {
    let Reply::Sessions(SessionsReply::Called { session_id, call_id, .. }) = &outcome.reply else {
        panic!("not a call: {:?}", outcome.reply);
    };
    (session_id.clone(), call_id.clone())
}

async fn open_child(bench: &Bench, child: &str) -> (String, TurnInput) {
    let opened = bench
        .apply(
            Actor::Client("c2".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: child.to_string(),
                opened: OpenedInfo {
                    external_session_id: "ext-child".to_string(),
                    cwd: "/home/child".to_string(),
                    interactive: true,
                    boot_duration_ms: 3,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the child opens");
    let (turn_id, input) = turn_effect(&opened, "c2");
    (turn_id.to_string(), input.clone())
}

async fn call_row(bench: &Bench, call_id: &str) -> Vec<Value> {
    bench
        .rows(
            "SELECT state, result, ended_at IS NOT NULL FROM sub_session_calls WHERE id = ?1",
            call_id,
        )
        .await
        .remove(0)
}

async fn queued(bench: &Bench, session_id: &str) -> Value {
    bench.rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", session_id).await[0][0].clone()
}

fn subcalls(notes: &[Note]) -> Vec<(String, String, String)> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::SubCall { call_id, from, to, .. } => Some((call_id.clone(), from.clone(), to.clone())),
            _ => None,
        })
        .collect()
}

const NONE: [(String, String, String); 0] = [];

fn moved(call_id: &str, to: &str) -> Vec<(String, String, String)> {
    vec![(call_id.to_string(), "pending".to_string(), to.to_string())]
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_3_the_call_returns_once_after_the_child_s_wake_and_background_job_are_done() {
    let dir = temp_dir();
    let bench = bench(dir.path(), "dev-e08-3-wait").await;
    let parent = user_parent(&bench, &["workspace_read", "assistant_call"]).await;
    let outcome = call(&bench, &parent, "tools/helper").await.expect("call the helper");
    let (child, call_id) = called(&outcome);
    let SessionsEffect::Open {
        session_id, permissions, ..
    } = only_effect(&outcome, "c2")
    else {
        panic!("the call opens the child on the caller's client: {:?}", outcome.effects);
    };
    assert_eq!((session_id, permissions), (&child, &vec!["workspace_read".to_string()]));
    let row = bench.session(&child).await;
    assert_eq!(
        [&row["owner"], &row["parent_session_id"], &row["role"], &row["schedulable"], &row["workflow_id"]],
        [&json!("session"), &json!(parent), &json!("tools/helper"), &json!(1), &Value::Null]
    );
    assert_eq!(call_row(&bench, &call_id).await, [json!("pending"), Value::Null, json!(0)]);

    let (t1, input) = open_child(&bench, &child).await;
    assert_eq!(
        input.blocks,
        [input_block(
            "event_envelope",
            "worker",
            "check src",
            json!({ "text": "check src", "paths": ["src/lib.rs"] })
        )],
        "the first turn carries the request and the paths"
    );
    bench
        .seed(format!(
            "INSERT INTO background_jobs (id, session_id, client, call_id, command, state, log_path, created_at, started_at) \
             VALUES ('job_1', '{child}', 'c2', 'tc_1', 'cargo build', 'running', 'jobs/job_1.log', 0, 0)"
        ))
        .await;
    let report = json!({ "state": "progress", "summary": "waiting on the build", "wake_after_s": 5 });
    let ended = bench.finish("c2", &child, &t1, input, "end_turn", Some(report)).await;
    assert_eq!(subcalls(&applied(&ended).1), NONE, "a pending wake holds the call");
    assert_eq!(call_row(&bench, &call_id).await, [json!("pending"), json!("sure"), json!(0)]);

    let woken = bench.advance_and_tick(5_000).await;
    let (t2, input) = turn_effect(&woken, "c2");
    let (t2, input) = (t2.to_string(), input.clone());
    let ended = bench.finish("c2", &child, &t2, input, "end_turn", None).await;
    assert_eq!(subcalls(&applied(&ended).1), NONE, "a running background job holds the call");
    assert_eq!(call_row(&bench, &call_id).await[0], json!("pending"));

    bench
        .seed("UPDATE background_jobs SET state = 'exited', exit_code = 0, ended_at = 1 WHERE id = 'job_1'".to_string())
        .await;
    let taken = bench
        .control(SessionsCommand::Takeover { session_id: child.clone() })
        .await
        .expect("take the child over");
    assert_eq!(subcalls(&applied(&taken).1), NONE, "a held child does not return");
    let handed = bench
        .control(SessionsCommand::Handback { session_id: child.clone() })
        .await
        .expect("hand the child back");
    assert_eq!(subcalls(&applied(&handed).1), moved(&call_id, "returned"));
    assert_eq!(call_row(&bench, &call_id).await, [json!("returned"), json!("sure"), json!(1)]);
    let (_, input) = turn_effect(&handed, "c2");
    assert_eq!(
        input.blocks,
        [input_block(
            "system_info",
            "engine",
            "sure",
            json!({
                "call_id": call_id,
                "session_id": child,
                "preset": "tools/helper",
                "state": "returned",
                "summary": "sure",
                "text": "sure",
            })
        )],
        "the parent wakes on the call_return"
    );

    let chat = bench.say(&child, "why did the build wait?").await;
    let (t3, input) = turn_effect(&chat, "c2");
    let (t3, input) = (t3.to_string(), input.clone());
    assert_eq!(bench.rows("SELECT is_postmortem FROM turns WHERE id = ?1", &t3).await, [[json!(1)]]);
    let ended = bench.finish("c2", &child, &t3, input, "end_turn", None).await;
    assert_eq!(subcalls(&applied(&ended).1), NONE, "a postmortem chat does not return again");
    assert!(ended.effects.is_empty(), "the parent is not woken: {:?}", ended.effects);
    assert_eq!(queued(&bench, &parent).await, json!(0));
    assert_eq!(call_row(&bench, &call_id).await, [json!("returned"), json!("sure"), json!(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_3_terminating_the_parent_cancels_the_call_and_stops_the_child() {
    let dir = temp_dir();
    let bench = bench(dir.path(), "dev-e08-3-cancel").await;
    let (_, parent) = bench.node("boss", "architect", &["workspace_read", "assistant_call"]).await;
    let outcome = call(&bench, &parent, "tools/helper").await.expect("call the helper");
    let (child, call_id) = called(&outcome);
    let row = bench.session(&child).await;
    assert_eq!(
        [&row["goal_id"], &row["project"], &row["workflow_id"]],
        [&json!("g_boss"), &json!("app"), &Value::Null],
        "the child books its time to the caller's goal and project"
    );
    let (t1, input) = open_child(&bench, &child).await;
    assert_eq!(input.blocks[0].origin_kind, "architect", "the request comes from the caller's role class");
    bench.say(&child, "hold on").await;

    let terminated = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Terminate {
                session_id: parent.clone(),
            }),
        )
        .await
        .expect("terminate the parent");
    let (_, notes) = applied(&terminated);
    assert_eq!(subcalls(&notes), moved(&call_id, "cancelled"));
    assert_eq!(inbox_ops(&notes), ops(&[("clear", 1)]), "the child's queued chat is dropped");
    let SessionsEffect::Cancel { session_id, turn_id } = only_effect(&terminated, "c2") else {
        panic!("terminating stops the child's turn: {:?}", terminated.effects);
    };
    assert_eq!((session_id, turn_id), (&child, &t1));
    assert_eq!(call_row(&bench, &call_id).await, [json!("cancelled"), Value::Null, json!(1)]);

    let ended = bench.finish("c2", &child, &t1, input, "cancelled", None).await;
    assert_eq!(subcalls(&applied(&ended).1), NONE);
    assert!(ended.effects.is_empty(), "nothing restarts: {:?}", ended.effects);
    assert_eq!(queued(&bench, &parent).await, json!(0), "a cancelled call returns nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_3_calls_that_overreach_are_refused_before_anything_is_created() {
    let dir = temp_dir();
    let bench = bench(dir.path(), "dev-e08-3-refused").await;
    let parent = user_parent(&bench, &["workspace_read", "assistant_call", "report_review"]).await;
    let plain = user_parent(&bench, &["workspace_read"]).await;
    let before = (bench.count("sessions").await, bench.count("sub_session_calls").await, bench.count("turns").await);

    for (preset, permission) in [("tools/reviewer", "report_review"), ("tools/writer", "workspace_write")] {
        let err = call(&bench, &parent, preset).await.expect_err("an overreaching preset is refused");
        assert_eq!(err.code, PERMISSION_FORBIDDEN, "{preset}: {err}");
        let details = err.details.unwrap_or_else(|| panic!("{preset}: the refusal names the column"));
        assert_eq!(
            [&details["owner"], &details["column"], &details["permission"]],
            [&json!("session"), &json!("session"), &json!(permission)],
            "{preset}"
        );
    }
    for (caller, preset, code) in [
        (plain.as_str(), "tools/helper", AUTHZ_DENIED),
        (parent.as_str(), "tools/nobody", UNKNOWN_ROLE),
        (parent.as_str(), "tools/checker", INVALID_ARGUMENT),
        (parent.as_str(), "a/b/c", INVALID_ARGUMENT),
    ] {
        let err = call(&bench, caller, preset).await.expect_err("refused");
        assert_eq!(err.code, code, "{caller} calling {preset}: {err}");
    }
    let err = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Call {
                preset: "tools/helper".to_string(),
                request: "check".to_string(),
                paths: Vec::new(),
            }),
        )
        .await
        .expect_err("only sessions call assistants");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");
    let after = (bench.count("sessions").await, bench.count("sub_session_calls").await, bench.count("turns").await);
    assert_eq!(after, before, "a refused call creates nothing");

    let outcome = call(&bench, &parent, "tools/helper").await.expect("a preset within bounds is called");
    let (child, _) = called(&outcome);
    let err = call(&bench, &child, "tools/helper").await.expect_err("a sub-session cannot call again");
    assert_eq!(err.code, AUTHZ_DENIED, "{err}");
}
