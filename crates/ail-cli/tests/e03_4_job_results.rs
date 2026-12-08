mod support;

use ail_engine::zones::tools::jobs::JOB_WAKE_MAX_BYTES;
use ail_testkit::{contract_yaml, temp_dir};
use serde_json::{Value, json};

use support::jobs::{
    PERMISSIONS, RUST_TEST, agent_said, field, gated, go, inbox, job_row, resource_plugin, run, running, session_cwd,
    tool, wait_job, wait_started, wake_input, wakes,
};
use support::world::World;

const CLIENT: &str = "m1";

fn exclusive(text: &str) {
    let note = field(text, "note: ");
    assert!(
        note.contains(RUST_TEST) && note.contains("capacity 1") && note.contains("one multi-line run command or in a script"),
        "{text}"
    );
}

fn woke_with(input: &Value, job: &str, exit_code: i64, tail: &str) {
    let content = &input["content"];
    assert_eq!(
        (&content["job_id"], &content["resource"], &content["state"], &content["exit_code"]),
        (&json!(job), &json!(RUST_TEST), &json!("exited"), &json!(exit_code)),
        "{input}"
    );
    assert_eq!(content["log_path"], json!(format!("job-logs/{job}.log")), "{input}");
    assert!(content["log_tail"].as_str().is_some_and(|text| text.ends_with(tail)), "{input}");
    assert!(content["command"].as_str().is_some_and(|text| text.contains("cargo test")), "{input}");
    assert!(
        input["summary"].as_str().is_some_and(|text| text.contains(job) && text.contains(&format!("exit code {exit_code}"))),
        "{input}"
    );
}

#[test]
fn e03_4_a_wake_is_capped_like_the_output_of_run() {
    let tools = contract_yaml("mcp/tools.yaml");
    let run = tools["tools"]
        .as_sequence()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"].as_str() == Some("run"))
        .expect("the run tool");
    assert_eq!(run["output"]["max_bytes"].as_u64(), Some(JOB_WAKE_MAX_BYTES as u64));
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_4_results_name_the_slot_and_a_finished_job_comes_back_as_a_turn_after_the_busy_one() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e03-4-results", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let j1 = running(&world, &session, &gated("cargo test --lib", "j1", 3)).await;
    let granted = tool(&world, &session, "job", json!({ "id": j1 })).await;
    assert_eq!(
        (field(&granted, "status: "), field(&granted, "resource: "), field(&granted, "resource_slot: ")),
        ("running", RUST_TEST, "granted"),
        "{granted}"
    );
    exclusive(&granted);

    let waiting = run(&world, &session, &gated("cargo test --doc", "j2", 0), 1).await;
    assert_eq!(
        (field(&waiting, "status: "), field(&waiting, "resource: "), field(&waiting, "queue_position: ")),
        ("queued", RUST_TEST, "1"),
        "{waiting}"
    );
    exclusive(&waiting);
    let j2 = field(&waiting, "job_id: ").to_string();

    go(&cwd, "j1");
    let [first] = wakes(&world, &session, 1).await.try_into().expect("one wake turn");
    assert_eq!(first["outcome"], json!("completed"), "{first}");
    woke_with(&wake_input(&world, &session, &first).await, &j1, 3, "done j1");
    wait_job(&world, &j2, "j2 runs once j1 gave the slot back", |row| row.state == "running").await;
    wait_started(&cwd, "j2").await;

    let busy = world
        .say(
            &session,
            json!([{ "mcp_call": { "name": "run", "arguments": { "command": gated("plain", "busy", 0), "wait_s": 45 } } }, { "end": "end_turn" }]),
        )
        .await;
    wait_started(&cwd, "busy").await;
    go(&cwd, "j2");
    wait_job(&world, &j2, "j2 exits", |row| row.state == "exited").await;
    assert_eq!(inbox(&world, &session), [("wake".to_string(), "engine".to_string())], "the result waits behind the busy turn");
    go(&cwd, "busy");
    world.turn_ended(&session, &busy).await;
    let woken = wakes(&world, &session, 2).await;
    assert_eq!(woken.len(), 2, "{woken:?}");
    woke_with(&wake_input(&world, &session, &woken[1]).await, &j2, 0, "done j2");
    assert!(inbox(&world, &session).is_empty());
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_4_stopping_the_turn_leaves_a_background_job_running_and_its_end_still_comes_back() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-e03-4-stop", &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    let turn = world
        .say(
            &session,
            json!([
                { "mcp_call": { "name": "run", "arguments": { "command": gated("cargo test", "j", 5), "wait_s": 1 } } },
                { "agent_message_chunk": "went-to-background" },
                { "on_cancel": { "end": "cancelled" } }
            ]),
        )
        .await;
    agent_said(&world, CLIENT, "went-to-background").await;
    let (status, stopped) = world.post(&format!("/api/sessions/{session}/cancel"), json!({})).await;
    assert_eq!(status, 200, "{stopped}");
    let ended = world.turn_ended(&session, &turn).await;
    assert_eq!(ended["outcome"], json!("cancelled"), "{ended}");

    let ids: Vec<String> = world
        .desk_db()
        .prepare("SELECT id FROM background_jobs WHERE session_id = ?1")
        .expect("prepare")
        .query_map([&session], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("job ids");
    let [job] = ids.as_slice() else {
        panic!("the turn started one job: {ids:?}");
    };
    wait_started(&cwd, "j").await;
    let row = job_row(&world, job).expect("the job row");
    assert_eq!((row.state.as_str(), row.ended_at), ("running", None), "stopping the turn does not touch the job: {row:?}");

    go(&cwd, "j");
    wait_job(&world, job, "the job exits", |row| row.state == "exited").await;
    let [woken] = wakes(&world, &session, 1).await.try_into().expect("one wake turn");
    woke_with(&wake_input(&world, &session, &woken).await, job, 5, "done j");
    world.close().await;
}
