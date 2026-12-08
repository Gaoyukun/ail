mod support;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use ail_desk::{DeskHandle, Plane};
use ail_testkit::{HttpResponse, assert_event_contract, capture, http_put, http_send, temp_dir};
use ail_tools::{MachineDir, MachineSet, ToolCtx, ToolError};
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use support::{config, data_dir, four_planes_toml, seed_session, start};

const WAIT: Duration = Duration::from_secs(10);
const SESSION: &str = "s_x2_report";

fn ctx() -> ToolCtx {
    let home = MachineDir {
        name: "c1".to_string(),
        cwd: ".".to_string(),
    };
    ToolCtx {
        session_id: SESSION.to_string(),
        machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
        permissions: BTreeSet::from(["report_review".to_string(), "report_present".to_string()]),
    }
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().expect("tool arguments are an object").clone()
}

fn question(title: &str) -> Value {
    json!({ "title": title, "ask": "Pick the export format.", "question": "Which format?" })
}

async fn review(handle: &DeskHandle, value: Value) -> Result<Value, ToolError> {
    let out = handle.call_tool(&ctx(), "report_review", args(value)).await?;
    let out = serde_json::to_value(out).expect("tool output is JSON");
    let text = out["content"][0]["text"].as_str().expect("text content");
    Ok(serde_json::from_str(text).expect("the tool answers JSON"))
}

async fn post(addr: SocketAddr, path: &str, body: &Value) -> HttpResponse {
    let stream = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let headers = [("Content-Type", "application/json")];
    http_send(stream, &addr.to_string(), "POST", path, &headers, body.to_string().as_bytes()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_report_push_withdraw_reject_answer_and_share_are_logged() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-report-events";
    let toml = four_planes_toml(&[]);
    start(config(root.path(), instance, &toml)).await.shutdown().await.expect("shutdown");
    seed_session(&data_dir(root.path()), SESSION);
    let handle = start(config(root.path(), instance, &toml)).await;
    let control = handle.addrs(Plane::Control)[0];

    let first = review(&handle, json!({ "question": question("export format") })).await.expect("push a question");
    let report_id = first["report_id"].as_str().expect("report_id").to_string();
    assert_eq!((&first["version"], &first["dedup_hit"]), (&json!(1), &json!(false)));
    let pushed = logs.wait_for(instance, "report.pushed", WAIT);
    assert_event_contract(&pushed, "report.pushed");
    assert_eq!(
        (&pushed["report_id"], &pushed["session_id"], &pushed["kind"], &pushed["version"], &pushed["dedup_hit"]),
        (&json!(report_id), &json!(SESSION), &json!("R"), &json!(1), &json!(false))
    );

    let withdrawn = review(&handle, json!({ "action": "withdraw" })).await.expect("withdraw");
    assert_eq!(withdrawn, json!({ "report_id": report_id, "version": 1, "state": "withdrawn" }));
    let record = logs.wait_for(instance, "report.withdrawn", WAIT);
    assert_event_contract(&record, "report.withdrawn");
    assert_eq!((&record["report_id"], &record["reason"]), (&json!(report_id), &json!("withdrawn_by_session")));

    let refused = review(&handle, json!({ "question": question("both"), "path": "page" })).await.expect_err("path and question together");
    assert_eq!(refused.code, "INVALID_ARGUMENT", "{}", refused.message);
    let record = logs.wait_for(instance, "report.rejected", WAIT);
    assert_event_contract(&record, "report.rejected");
    assert_eq!((&record["session_id"], &record["code"]), (&json!(SESSION), &json!("INVALID_ARGUMENT")));

    let second = review(&handle, json!({ "question": question("export format again") })).await.expect("push again");
    assert_eq!((&second["report_id"], &second["version"]), (&json!(report_id), &json!(2)));
    let answered = post(control, &format!("/api/reports/{report_id}/answer"), &json!({ "version": 2, "answer": "CSV" })).await;
    assert_eq!(answered.status, 200, "{}", answered.body);
    let record = logs.wait_for(instance, "report.answered", WAIT);
    assert_event_contract(&record, "report.answered");
    assert_eq!((&record["report_id"], &record["action"]), (&json!(report_id), &json!("answered")));

    let shared = http_put(control, &format!("/api/reports/{report_id}/versions/2/share"), &json!({ "shared": true })).await;
    assert_eq!(shared.status, 200, "{}", shared.body);
    let token = shared.json()["path"].as_str().expect("a share path").trim_start_matches("/s/").to_string();
    let record = logs.wait_for(instance, "report.share", WAIT);
    assert_event_contract(&record, "report.share");
    assert_eq!((&record["report_id"], &record["version"], &record["action"]), (&json!(report_id), &json!(2), &json!("share")));
    assert!(!format!("{:?}", logs.events(instance)).contains(&token), "the share token stays out of the log");

    handle.shutdown().await.expect("shutdown");
}
