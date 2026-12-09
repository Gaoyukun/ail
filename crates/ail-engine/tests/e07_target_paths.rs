mod support;

use std::collections::BTreeMap;
use std::path::Path;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::orchestration::{Dispatch, OrchestrationCommand};
use ail_engine::{Actor, Command, INVALID_ARGUMENT, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, Daemon, dispatched, goal_created, opened};

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: builder, executor: script, script: {mode: report_file, argv: [build], timeout_s: 30}, permissions: [workspace_read]}
  - {name: planner, executor: script, script: {mode: report_file, argv: [plan], timeout_s: 30}, permissions: [workspace_read, workflow_dispatch]}
workflows:
  - {name: build, role_class: worker, graph: execute, closing_mode: none, chain: [{node: build, role: builder}]}
  - {name: plan, role_class: architect, graph: execute, closing_mode: none, chain: [{node: plan, role: planner}]}
";

async fn setup(dir: &Path, instance: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef88".to_string()),
                ]),
                files: BTreeMap::from([
                    ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
                    ("tools/.ail/plugin.yaml".to_string(), PLUGIN_YAML.as_bytes().to_vec()),
                ]),
            }),
        )
        .await
        .expect("push config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));
    bench
}

fn dispatch_card(goal_id: Option<&str>, title: &str, paths: &[&str]) -> OrchestrationCommand {
    OrchestrationCommand::WorkflowDispatch(Dispatch {
        project: "app".to_string(),
        template: "tools/build".to_string(),
        title: title.to_string(),
        request: format!("implement {title}"),
        goal_id: goal_id.map(str::to_string),
        task_id: None,
        depends_on: Vec::new(),
        basis: Vec::new(),
        target_paths: paths.iter().map(|p| p.to_string()).collect(),
        replaces: None,
        idempotency_key: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn target_paths_serializes_overlapping_hot_files_while_allowing_disjoint_files_in_parallel_and_across_goals() {
    let dir = temp_dir();
    let bench = setup(dir.path(), "dev-e07-target-paths").await;
    let epic = bench.create("Epic", Some("tools/plan"), "shared driver batch").await.expect("create Epic");
    let (_, _, plan, _) = goal_created(&epic);
    opened(&bench, &plan).await;

    // Invalid path traversal is rejected cleanly
    let bad = bench
        .orchestrate(Actor::Session(plan.clone()), dispatch_card(None, "bad", &["../outside.c"]))
        .await
        .expect_err("reject .. in target_paths");
    assert_eq!(bad.code, INVALID_ARGUMENT);

    // Card 1 touches hot file `src/driver/shared.c` -> starts immediately!
    let c1 = bench
        .orchestrate(Actor::Session(plan.clone()), dispatch_card(None, "worker-1", &["src/driver/shared.c"]))
        .await
        .expect("dispatch worker-1");
    let (w1, s1_state, s1_sess) = dispatched(&c1);
    assert!(s1_sess.is_some(), "first holder starts immediately: {s1_state}");

    // Card 2 touches overlapping directory `src/driver` -> queued in `pending` without opening a session!
    let c2 = bench
        .orchestrate(Actor::Session(plan.clone()), dispatch_card(None, "worker-2", &["src/driver"]))
        .await
        .expect("dispatch worker-2");
    let (w2, w2_state, w2_sess) = dispatched(&c2);
    assert_eq!((w2_state.as_str(), w2_sess), ("pending", None), "overlapping path waits in pending");

    // Card 3 touches disjoint file `src/can/can_tp.c` -> runs in parallel immediately!
    let c3 = bench
        .orchestrate(Actor::Session(plan.clone()), dispatch_card(None, "can-1", &["src/can/can_tp.c"]))
        .await
        .expect("dispatch can-1");
    let (w3, _, w3_sess) = dispatched(&c3);
    assert!(w3_sess.is_some(), "disjoint target_paths runs in parallel");

    // Cross-Goal Story also targeting `src/driver/shared.c`: stays `running` (not deadlocked!) while w1/w2 hold it
    let story = bench.create("Story", Some("tools/build"), "seed").await.expect("seed story");
    let (story_goal, story_seed, _, _) = goal_created(&story);
    let daemon_seed = Daemon::new();
    daemon_seed.report("build", json!({ "state": "done", "summary": "seed done" }));
    bench.drive(&daemon_seed, &story).await;
    assert_eq!(bench.workflow(&story_seed).await["state"], json!("done"));

    let router = bench.router().await;
    let fw = bench
        .orchestrate_unapproved(
            Actor::Session(router),
            dispatch_card(Some(&story_goal), "shared-task-3", &["src/driver/shared.c"]),
        )
        .await
        .expect("router dispatches cross-goal story card");
    let (w4, w4_state, w4_sess) = dispatched(&fw);
    assert_eq!((w4_state.as_str(), w4_sess), ("pending", None));
    assert_eq!(
        bench.goal(&story_goal).await["state"],
        json!("running"),
        "cross-goal path-queued workflow keeps its Story running without false deadlock"
    );

    // Finish disjoint w3 -> w2 is still waiting on w1
    let d3 = Daemon::new();
    d3.report("build", json!({ "state": "done", "summary": "can-1 done" }));
    bench.drive(&d3, &c3).await;
    assert_eq!(bench.workflow(&w3).await["state"], json!("done"));
    assert_eq!(bench.workflow(&w2).await["state"], json!("pending"));

    // Finish w1 -> FIFO wakes w2 immediately (while w4 stays pending behind w2), then w2 finishes -> wakes w4 -> all done!
    let chain_daemon = Daemon::new();
    chain_daemon
        .report("build", json!({ "state": "done", "summary": "worker-1 done" }))
        .report("build", json!({ "state": "done", "summary": "worker-2 done" }))
        .report("build", json!({ "state": "done", "summary": "shared-task-3 done" }));
    bench.drive(&chain_daemon, &c1).await;

    assert_eq!(bench.workflow(&w1).await["state"], json!("done"));
    assert_eq!(bench.workflow(&w2).await["state"], json!("done"));
    assert_eq!(bench.workflow(&w4).await["state"], json!("done"));
    assert_eq!(bench.goal(&story_goal).await["state"], json!("completed"));
}
