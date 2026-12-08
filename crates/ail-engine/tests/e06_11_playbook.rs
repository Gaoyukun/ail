mod support;

use ail_engine::zones::orchestration::INVALID_PLAYBOOK_INPUT;
use ail_engine::zones::sessions::{INVALID_REPORT, Note, OpenedInfo, SessionsCommand, SessionsEffect};
use ail_engine::{AUTHZ_DENIED, Actor, Command};
use ail_store::LogBatch;
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, applied, end_turn, goal_created, only_effect, opened, script_input, transitions, turn_effect};

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_playbook_input_must_match_the_schema() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-11-input").await;
    for inputs in [json!({ "target": 3 }), json!({}), json!({ "target": "src", "extra": true })] {
        let err = bench.create_goal(inputs.clone()).await.expect_err("inputs outside the schema");
        assert_eq!(err.code, INVALID_PLAYBOOK_INPUT, "{inputs}: {err}");
        assert_eq!(err.details, Some(json!({ "template": "tools/check" })), "{inputs}");
    }
    for table in ["goals", "workflows", "sessions"] {
        assert_eq!(bench.count(table).await, 0, "a refused goal leaves no {table} rows");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_single_node_playbook_expands_and_completes_by_report() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-11-flow").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (goal_id, workflow_id, session_id, notes) = goal_created(&created);

    assert!(notes.contains(&Note::GoalCreated {
        goal_id: goal_id.clone(),
        kind: "Playbook".to_string(),
        project: "app".to_string(),
        template: "tools/check".to_string(),
        input_valid: true,
    }));
    assert!(notes.iter().any(|note| matches!(note, Note::WorkflowCreated { workflow_id: w, role_class, graph, closing_mode, .. }
        if w == &workflow_id && role_class == "worker" && graph == "execute" && closing_mode == "none")));
    assert!(notes.contains(&Note::SessionCreated {
        session_id: session_id.clone(),
        owner: "workflow".to_string(),
        role_class: Some("worker".to_string()),
        graph: Some("execute".to_string()),
        permissions: vec!["workspace_read".to_string()],
        schedulable: true,
        task_state: Some("active".to_string()),
        harness: "script-engine".to_string(),
        client: "c2".to_string(),
    }));
    assert_eq!(transitions(&notes), ["workflow pending->running by created"]);

    let SessionsEffect::Open {
        session_id: opened_id,
        harness,
        project,
        permissions,
        plugin,
        ..
    } = only_effect(&created, "c2")
    else {
        panic!("creating the goal opens the node session: {:?}", created.effects);
    };
    assert_eq!(opened_id, &session_id);
    assert_eq!(
        harness,
        &json!({
            "kind": "script",
            "name": "script-engine",
            "spec": { "mode": "report_file", "argv": ["check", "{plugin}/scripts/check.txt"], "timeout_ms": 30000 },
        })
    );
    assert_eq!(project.as_deref(), Some("app"));
    assert_eq!(permissions, &["workspace_read".to_string()]);
    let plugin = plugin.as_ref().expect("a script role ships its plugin files");
    assert_eq!(plugin.plugin, "tools");
    assert_eq!(plugin.snapshot.len(), 16, "{}", plugin.snapshot);
    assert!(plugin.snapshot.chars().all(|c| c.is_ascii_hexdigit()), "{}", plugin.snapshot);
    assert_eq!(
        plugin.files.keys().cloned().collect::<Vec<_>>(),
        ["plugin.yaml".to_string(), "scripts/check.txt".to_string()]
    );
    assert_eq!(plugin.files["scripts/check.txt"], b"probe".to_vec());

    assert_eq!(
        bench.rows("SELECT kind, state, playbook_template, playbook_inputs FROM goals WHERE id = ?1", &goal_id).await,
        [[json!("Playbook"), json!("running"), json!("tools/check"), json!(r#"{"target":"src"}"#)]]
    );
    assert_eq!(
        bench
            .rows("SELECT goal_id, project, role_class, graph, intent, template, state FROM workflows WHERE id = ?1", &workflow_id)
            .await,
        [[json!(goal_id), json!("app"), json!("worker"), json!("execute"), json!("run"), json!("tools/check-flow"), json!("running")]]
    );
    assert_eq!(
        bench
            .rows("SELECT owner, workflow_id, node_id, harness, interactive, schedulable, status, task_state FROM sessions WHERE id = ?1", &session_id)
            .await,
        [[json!("workflow"), json!(workflow_id), json!("check"), json!("script-engine"), json!(0), json!(1), json!("running"), json!("active")]]
    );
    let journal: Vec<Value> = bench
        .rows("SELECT kind FROM journal WHERE goal_id = ?1 ORDER BY id", &goal_id)
        .await
        .into_iter()
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(
        journal,
        [json!("goal.created"), json!("workflow.created"), json!("session.created"), json!("workflow.transition")],
        "materialization and its journal rows commit together"
    );

    let foreign = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.clone(),
                opened: OpenedInfo {
                    external_session_id: String::new(),
                    cwd: "/elsewhere".to_string(),
                    interactive: false,
                    boot_duration_ms: 1,
                    configs: Vec::new(),
                    process_alive: false,
                },
            }),
        )
        .await
        .expect_err("only the session's client reports on it");
    assert_eq!(foreign.code, AUTHZ_DENIED, "{foreign}");

    let (turn_id, input) = opened(&bench, &session_id).await;
    assert_eq!(input["goal_id"], json!(goal_id));
    assert_eq!(input["workflow_id"], json!(workflow_id));
    assert_eq!(input["node_id"], json!("check"));
    assert_eq!(input["turn_seq"], json!(1));
    assert_eq!(input["workdir"], json!("/projects/app"));
    assert_eq!(input["inputs"], json!({ "target": "src" }));

    let ended = end_turn(&bench, &session_id, &turn_id, script_input(input), json!({ "state": "done", "summary": "checked" })).await;
    let (_, notes) = applied(&ended);
    assert!(notes.contains(&Note::SessionState {
        session_id: session_id.clone(),
        field: "task_state".to_string(),
        from: "active".to_string(),
        to: "done".to_string(),
        trigger: "TurnEnd(done)".to_string(),
    }));
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->done by report".to_string(),
            format!("goal running->completed by workflow {workflow_id} done"),
        ]
    );
    let [LogBatch::Transcripts(transcripts), LogBatch::Telemetry(telemetry)] = ended.appends.as_slice() else {
        panic!("the turn appends one transcripts and one telemetry batch: {:?}", ended.appends);
    };
    let kinds: Vec<&str> = transcripts.chat_blocks.iter().map(|b| b.kind.as_str()).collect();
    assert_eq!(kinds, ["context_injection", "assistant_message"]);
    assert_eq!(transcripts.turn_raw.len(), 1);
    assert_eq!(transcripts.turn_raw[0].raw, b"checked src\n".to_vec());
    let spans: Vec<&str> = telemetry.spans.iter().map(|s| s.kind.as_str()).collect();
    assert_eq!(spans, ["script_exec"]);

    assert_eq!(
        bench.rows("SELECT state, finished_at IS NOT NULL FROM goals WHERE id = ?1", &goal_id).await,
        [[json!("completed"), json!(1)]]
    );
    assert_eq!(
        bench.rows("SELECT state, closing_state, finished_at IS NOT NULL FROM workflows WHERE id = ?1", &workflow_id).await,
        [[json!("done"), json!("done"), json!(1)]]
    );
    assert_eq!(
        bench.rows("SELECT status, task_state FROM sessions WHERE id = ?1", &session_id).await,
        [[json!("ready"), json!("done")]]
    );
    assert_eq!(
        bench.rows("SELECT outcome, report FROM turns WHERE id = ?1", &turn_id).await,
        [[json!("completed"), json!(r#"{"state":"done","summary":"checked"}"#)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_11_rejected_report_fails_the_node_and_the_goal() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e06-11-reject").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (goal_id, workflow_id, session_id, _) = goal_created(&created);
    let (turn_id, input) = opened(&bench, &session_id).await;
    let half = json!({ "state": "progress", "summary": "half" });
    let ended = end_turn(&bench, &session_id, &turn_id, script_input(input), half.clone()).await;
    let (_, notes) = applied(&ended);
    assert!(notes.iter().any(|note| matches!(note, Note::ReportRejected { workflow_id: w, session_id: s, code, .. }
        if w == &workflow_id && s == &session_id && code == INVALID_REPORT)), "{notes:?}");
    assert!(transitions(&notes).is_empty(), "the first rejection bounces the report: {notes:?}");
    let (retry, input) = turn_effect(&ended, "c2");
    assert_eq!(input.blocks[0].content["code"], json!(INVALID_REPORT), "{:?}", input.blocks);
    let ended = end_turn(&bench, &session_id, retry, input.clone(), half).await;
    let (_, notes) = applied(&ended);
    assert!(notes.iter().any(|note| matches!(note, Note::ReportRejected { code, .. } if code == INVALID_REPORT)), "{notes:?}");
    assert_eq!(
        transitions(&notes),
        [
            "workflow running->failed by report_rejected".to_string(),
            format!("goal running->failed by workflow {workflow_id} failed"),
        ]
    );
    assert_eq!(
        bench.rows("SELECT status, task_state FROM sessions WHERE id = ?1", &session_id).await,
        [[json!("failed"), json!("active")]]
    );
    assert_eq!(bench.rows("SELECT state FROM goals WHERE id = ?1", &goal_id).await, [[json!("failed")]]);
}
