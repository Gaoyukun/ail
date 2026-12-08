mod support;

use ail_testkit::{LogCapture, assert_event_contract, capture, temp_dir};
use serde_json::{Value, json};

use support::world::World;

const INSTANCE: &str = "dev-e06-2-escalation-desk";
const CLIENT: &str = "c1";
const NEXT: &str = "rotate the old logs as well";

fn plugin_yaml() -> String {
    format!(
        "version: 1
roles:
  - name: teller
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{{\"state\":\"done\",\"summary\":\"logs tidy\",\"next\":\"{NEXT}\"}}']
      timeout_s: 60
    permissions: [workspace_read]
  - name: planner
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--write-report', '{{\"state\":\"progress\",\"summary\":\"watching my workers\"}}']
      timeout_s: 60
    permissions: [workspace_read, workflow_dispatch]
workflows:
  - {{name: tell-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{{node: tell, role: teller}}]}}
  - {{name: plan-flow, role_class: architect, graph: execute, closing_mode: none, chain: [{{node: plan, role: planner}}]}}
"
    )
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}")).to_string()
}

async fn create(world: &World, kind: &str, title: &str, template: &str) -> (String, String, String) {
    let (status, created) = world
        .post("/api/goals", json!({ "kind": kind, "project": "app", "title": title, "template": template }))
        .await;
    assert_eq!(status, 200, "{created}");
    (
        text(&created["goal_id"]),
        text(&created["workflow_ids"][0]),
        text(&created["session_ids"][0]),
    )
}

fn workflow<'g>(goal: &'g Value, id: &str) -> &'g Value {
    goal["workflows"]
        .as_array()
        .and_then(|workflows| workflows.iter().find(|w| w["id"] == json!(id)))
        .unwrap_or_else(|| panic!("goal lists workflow {id}: {goal}"))
}

async fn retry(world: &World, workflow_id: &str) -> (u16, Value) {
    world.post(&format!("/api/workflows/{workflow_id}/retry-handoff"), json!({})).await
}

fn router_queue(world: &World) -> Vec<(i64, String)> {
    let db = world.desk_db();
    let mut statement = db
        .prepare("SELECT id, kind FROM events WHERE target_workflow_id IS NULL AND state = 'pending' ORDER BY id")
        .expect("prepare the Router queue query");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("read the Router queue")
        .collect::<Result<Vec<_>, _>>()
        .expect("read the Router queue")
}

fn faults(logs: &LogCapture, workflow_id: &str) -> Vec<(String, String)> {
    logs.named(INSTANCE, "workflow.fault")
        .iter()
        .filter(|record| record["workflow_id"] == json!(workflow_id))
        .map(|record| {
            assert_event_contract(record, "workflow.fault");
            (text(&record["kind"]), text(&record["action"]))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e06_2_desk_lost_handoff_is_retried_through_the_control_plane() {
    let logs: LogCapture = capture();
    let root = temp_dir();
    let world = World::open(root.path(), INSTANCE, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &plugin_yaml()).await;

    let (story, teller, _) = create(&world, "Story", "tidy logs", "tools/tell-flow").await;
    let failed = world.settled_goal(&story, "failed").await;
    let told = workflow(&failed, &teller);
    assert_eq!((&told["state"], &told["fault"]["kind"]), (&json!("failed"), &json!("handoff_failed")), "{failed}");
    assert_eq!(failed["pending_handoffs"], json!(0), "{failed}");
    let (status, refused) = retry(&world, &teller).await;
    assert_eq!((status, &refused["code"]), (409, &json!("TASK_STATE_CONFLICT")), "{refused}");
    let (status, missing) = retry(&world, "w_missing").await;
    assert_eq!((status, &missing["code"]), (404, &json!("NOT_FOUND")), "{missing}");

    let (epic, architect, architect_session) = create(&world, "Epic", "rebuild billing", "tools/plan-flow").await;
    let lost = world.settled_goal(&epic, "failed").await;
    assert_eq!(workflow(&lost, &architect)["fault"]["kind"], json!("driver_lost"), "{lost}");
    let (status, wrong) = retry(&world, &architect).await;
    assert_eq!((status, &wrong["code"]), (400, &json!("INVALID_ARGUMENT")), "{wrong}");

    let queued = router_queue(&world);
    assert_eq!(
        queued.iter().map(|(_, kind)| kind.as_str()).collect::<Vec<_>>(),
        ["workflow.failed", "workflow.failed"],
        "both failures wait for a Router"
    );
    for (id, _) in &queued {
        let (status, body) = world
            .post(&format!("/api/events/{id}/drop"), json!({ "reason": "seen on the board" }))
            .await;
        assert_eq!(status, 200, "{body}");
    }
    let router = world.router(CLIENT).await;
    world
        .wait_get(&format!("/api/sessions/{router}"), "the Router opens", |status, body| {
            status == 200 && body["status"] == json!("ready")
        })
        .await;
    let (status, body) = world.post(&format!("/api/sessions/{router}/takeover"), json!({})).await;
    assert_eq!(status, 200, "{body}");

    let (status, retried) = retry(&world, &teller).await;
    assert_eq!((status, &retried), (200, &json!({ "workflow_id": teller })), "{retried}");
    let (status, goal) = world.get(&format!("/api/goals/{story}")).await;
    assert_eq!(status, 200, "{goal}");
    assert_eq!((&goal["state"], &goal["pending_handoffs"]), (&json!("running"), &json!(1)), "{goal}");
    let told = workflow(&goal, &teller);
    assert_eq!((&told["state"], &told["fault"]), (&json!("done"), &Value::Null), "{goal}");
    let queued = router_queue(&world);
    assert_eq!(queued.iter().map(|(_, kind)| kind.as_str()).collect::<Vec<_>>(), ["handoff"], "the handoff waits for the Router");
    world.close().await;

    let orphaned = logs.named(INSTANCE, "workflow.orphan_failed");
    let [record] = orphaned.as_slice() else {
        panic!("one lost handoff is logged: {orphaned:?}");
    };
    assert_event_contract(record, "workflow.orphan_failed");
    assert_eq!((&record["workflow_id"], &record["kind"]), (&json!(teller), &json!("handoff_failed")));
    assert!(text(&record["reason"]).contains("reached nobody"), "{record:?}");

    let driverless = logs.named(INSTANCE, "workflow.driver_lost");
    let [record] = driverless.as_slice() else {
        panic!("one driver loss is logged: {driverless:?}");
    };
    assert_event_contract(record, "workflow.driver_lost");
    assert_eq!(record["workflow_id"], json!(architect));
    let snapshot: Value = serde_json::from_str(&text(&record["snapshot"])).expect("the snapshot is JSON");
    assert_eq!(
        snapshot,
        json!({
            "live": [{ "session_id": architect_session, "status": "ready", "task_state": "active", "schedulable": true }],
            "children": {},
            "pending_events": 0,
        })
    );

    assert_eq!(
        faults(&logs, &teller),
        [
            ("handoff_failed".to_string(), "set".to_string()),
            ("handoff_failed".to_string(), "cleared".to_string())
        ]
    );
    assert_eq!(faults(&logs, &architect), [("driver_lost".to_string(), "set".to_string())]);
}
