mod support;

use std::fs;
use std::path::Path;

use ail_testkit::{LogCapture, assert_event_contract, capture, commit_files, temp_dir};
use serde_json::{Map, Value, json};

use support::world::{World, script_plugin};

const CLIENT: &str = "c1";
const PROJECT: &str = "app";
const READ: [&str; 1] = ["workspace_read"];
const OFFICIAL_GLOSSARY: &str = "official/docs/glossary.md";
const GLOSSARY: &str = ".ail/spec/glossary.md";
const REVIEW: &str = "REVIEW.md";
const SPEC_REVIEW: &str = ".ail/spec/review.md";
const HOSTS: &str = "HOSTS.md";
const SPEC_HOSTS: &str = ".ail/spec/hosts.md";
const MAIN_HOSTS: &str = "main/.ail/hosts.md";
const README: &str = "README.md";
const INDEX: &str = ".ail/spec/index.md";
const FILE_LIMIT: usize = 16 * 1024;
const TOTAL_LIMIT: usize = 48 * 1024;
const INPUT_FENCE: &str = "```ail-input";

async fn project_world(root: &Path, instance: &str, files: &[(&str, &str)]) -> World {
    let world = World::open(root, instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin(instance, 0)).await;
    if !files.is_empty() {
        commit_files(&world.projects(CLIENT).join(PROJECT), files, "conventional files");
    }
    world
}

async fn talk(world: &World, session: &str, reply: &str) -> Vec<Value> {
    let turn = world
        .say(session, json!([{ "agent_message_chunk": reply }, { "end": "end_turn" }]))
        .await;
    let ended = world.turn_ended(session, &turn).await;
    assert_eq!(ended["outcome"], json!("completed"), "{ended}");
    world.turn_blocks(session, &turn).await
}

fn kinds(blocks: &[Value]) -> Vec<&str> {
    blocks.iter().map(|block| block["kind"].as_str().expect("block kind")).collect()
}

fn injected(blocks: &[Value]) -> &Value {
    let first = &blocks[0];
    assert_eq!(
        (&first["kind"], &first["origin_kind"]),
        (&json!("context_injection"), &json!("engine")),
        "the injection is the first block of the turn: {blocks:?}"
    );
    first
}

fn files(injection: &Value) -> &Vec<Value> {
    injection["content"]["files"].as_array().expect("injected files")
}

fn paths(injection: &Value) -> Vec<&str> {
    files(injection)
        .iter()
        .map(|file| file["path"].as_str().expect("file path"))
        .collect()
}

fn entry<'a>(injection: &'a Value, path: &str) -> &'a Value {
    files(injection)
        .iter()
        .find(|file| file["path"] == json!(path))
        .unwrap_or_else(|| panic!("{path} is not in the injection: {injection}"))
}

fn text<'a>(injection: &'a Value, path: &str) -> &'a str {
    entry(injection, path)["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{path} is not injected in full: {injection}"))
}

fn prompts(world: &World) -> Vec<String> {
    let log = world.root.join(format!("agents-{CLIENT}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("read {}: {e}", log.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("wire line {line}: {e}")))
        .filter(|frame| frame["method"] == json!("session/prompt"))
        .map(|frame| {
            frame["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("a prompt starts with text: {frame}"))
                .to_string()
        })
        .collect()
}

fn injected_logs(logs: &LogCapture, instance: &str, session: &str) -> Vec<Map<String, Value>> {
    logs.named(instance, "context.injected")
        .into_iter()
        .filter(|record| record["session_id"] == json!(session))
        .collect()
}

fn listed(record: &Map<String, Value>, field: &str) -> Value {
    let text = record[field].as_str().unwrap_or_else(|| panic!("{field} is logged as JSON text: {record:?}"));
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{field} is not JSON ({e}): {text}"))
}

fn byte_len(text: &str) -> u64 {
    u64::try_from(text.len()).expect("a text length fits in u64")
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_present_files_are_injected_up_front_without_a_view_call() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e04-6-present";
    let glossary = "Widget: the unit the app ships\n";
    let review = "Review: every change keeps the tests green\n";
    let world = project_world(root.path(), instance, &[(GLOSSARY, glossary), (REVIEW, review)]).await;
    let id = world.project_chat(CLIENT, PROJECT, &READ).await;

    let blocks = talk(&world, &id, "noted").await;
    assert_eq!(kinds(&blocks), ["context_injection", "user_message", "assistant_message"]);
    let injection = injected(&blocks);
    assert_eq!(paths(injection), [OFFICIAL_GLOSSARY, GLOSSARY, REVIEW, README]);
    let official = text(injection, OFFICIAL_GLOSSARY);
    for term in ["Deep Module", "Interface", "Seam", "Adapter", "Deletion Test", "Leverage", "Locality", "Fidelity", "Fog of War", "Frontier"] {
        assert!(official.contains(term), "the official glossary names {term}: {official}");
    }
    assert_eq!(
        (text(injection, GLOSSARY), text(injection, REVIEW), text(injection, README)),
        (glossary, review, "app\n")
    );
    let bytes = byte_len(official) + byte_len(glossary) + byte_len(review) + byte_len("app\n");
    assert_eq!(injection["content"]["bytes"], json!(bytes));
    assert_eq!(
        injection["summary"],
        json!(format!("context: {OFFICIAL_GLOSSARY}, {GLOSSARY}, {REVIEW}, {README}; {bytes} bytes"))
    );

    let sent = prompts(&world);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with(INPUT_FENCE), "the injection leads the model input: {}", sent[0]);
    for wanted in ["Widget: the unit the app ships", "Review: every change keeps the tests green", "Deep Module"] {
        assert!(sent[0].contains(wanted), "the model reads {wanted:?} without a view call: {}", sent[0]);
    }

    let records = injected_logs(&logs, instance, &id);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_event_contract(&records[0], "context.injected");
    assert_eq!(listed(&records[0], "hits"), json!([OFFICIAL_GLOSSARY, GLOSSARY, REVIEW, README]));
    assert_eq!(listed(&records[0], "skipped"), json!([SPEC_REVIEW, HOSTS, SPEC_HOSTS, INDEX]));
    assert_eq!(listed(&records[0], "over_budget"), json!([]));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_missing_glossary_and_review_are_skipped_silently() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e04-6-missing";
    let world = project_world(root.path(), instance, &[]).await;
    let id = world.project_chat(CLIENT, PROJECT, &READ).await;

    let blocks = talk(&world, &id, "noted").await;
    assert_eq!(kinds(&blocks), ["context_injection", "user_message", "assistant_message"]);
    let injection = injected(&blocks);
    assert_eq!(paths(injection), [OFFICIAL_GLOSSARY, README], "missing files leave no entry");
    assert_eq!(text(injection, README), "app\n");
    assert_eq!(
        injection["summary"],
        json!(format!(
            "context: {OFFICIAL_GLOSSARY}, {README}; {} bytes",
            injection["content"]["bytes"]
        ))
    );

    let records = injected_logs(&logs, instance, &id);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_event_contract(&records[0], "context.injected");
    assert_eq!(listed(&records[0], "hits"), json!([OFFICIAL_GLOSSARY, README]));
    assert_eq!(listed(&records[0], "skipped"), json!([GLOSSARY, REVIEW, SPEC_REVIEW, HOSTS, SPEC_HOSTS, INDEX]));
    let loud: Vec<_> = logs
        .events(instance)
        .into_iter()
        .filter(|record| record.get("session_id") == Some(&json!(id)))
        .filter(|record| matches!(record["level"].as_str(), Some("warn" | "error")))
        .collect();
    assert!(loud.is_empty(), "skipping a missing file is silent: {loud:?}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_main_hosts_committed_in_the_main_repo_reaches_every_new_session_and_project_hosts_come_from_the_checkout() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e04-6-hosts";
    let cluster = "# Hosts\n- linux-builder: builds and runs the tests\n- workstation: runs the harnesses\n";
    let hosts = "Build the app on linux-builder\n";
    let spec_hosts = "Run the app tests on workstation\n";
    let world = project_world(root.path(), instance, &[(HOSTS, hosts), (SPEC_HOSTS, spec_hosts)]).await;
    let head = commit_files(&world.projects(CLIENT).join("main"), &[(".ail/hosts.md", cluster)], "cluster hosts");
    let main_repo = world
        .wait_get("/api/main-repo", "the main client pushes the cluster hosts", |status, body| {
            status == 200 && body["snapshot"]["commits"]["main"] == json!(head)
        })
        .await;
    assert!(main_repo["rejected"].is_null(), "a configuration with .ail/hosts.md is accepted: {main_repo}");

    let in_app = world.project_chat(CLIENT, PROJECT, &READ).await;
    let blocks = talk(&world, &in_app, "noted").await;
    let injection = injected(&blocks);
    assert_eq!(paths(injection), [OFFICIAL_GLOSSARY, MAIN_HOSTS, HOSTS, SPEC_HOSTS, README]);
    assert_eq!(
        (text(injection, MAIN_HOSTS), text(injection, HOSTS), text(injection, SPEC_HOSTS)),
        (cluster, hosts, spec_hosts)
    );
    let records = injected_logs(&logs, instance, &in_app);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(listed(&records[0], "hits"), json!([OFFICIAL_GLOSSARY, MAIN_HOSTS, HOSTS, SPEC_HOSTS, README]));

    let free = world.chat(CLIENT, &READ).await;
    let blocks = talk(&world, &free, "noted").await;
    let injection = injected(&blocks);
    assert_eq!(paths(injection), [OFFICIAL_GLOSSARY, MAIN_HOSTS], "a session without a project gets the cluster hosts too");
    assert_eq!(text(injection, MAIN_HOSTS), cluster);

    let sent = prompts(&world);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent.iter().all(|prompt| prompt.contains("linux-builder: builds and runs the tests")),
        "every model reads the cluster hosts without a view call: {sent:?}"
    );
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_oversized_files_get_over_budget_pointers_and_warnings() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e04-6-over";
    let glossary = "g".repeat(FILE_LIMIT);
    let review = "v".repeat(FILE_LIMIT);
    let spec_review = "r".repeat(FILE_LIMIT + 1024);
    let readme = "m".repeat(FILE_LIMIT);
    let index = "index\n";
    let world = project_world(
        root.path(),
        instance,
        &[
            (GLOSSARY, glossary.as_str()),
            (REVIEW, review.as_str()),
            (SPEC_REVIEW, spec_review.as_str()),
            (README, readme.as_str()),
            (INDEX, index),
        ],
    )
    .await;
    let id = world.project_chat(CLIENT, PROJECT, &READ).await;

    let blocks = talk(&world, &id, "noted").await;
    let injection = injected(&blocks);
    assert_eq!(paths(injection), [OFFICIAL_GLOSSARY, GLOSSARY, REVIEW, SPEC_REVIEW, README, INDEX]);
    assert_eq!((text(injection, GLOSSARY), text(injection, REVIEW)), (glossary.as_str(), review.as_str()));
    let file_pointer = json!({ "path": SPEC_REVIEW, "bytes": FILE_LIMIT + 1024, "limit": FILE_LIMIT, "budget": "file" });
    let total_pointer = json!({ "path": README, "bytes": FILE_LIMIT, "limit": TOTAL_LIMIT, "budget": "total" });
    assert_eq!(entry(injection, SPEC_REVIEW), &json!({ "path": SPEC_REVIEW, "OVER_BUDGET": file_pointer }));
    assert_eq!(entry(injection, README), &json!({ "path": README, "OVER_BUDGET": total_pointer }));
    assert_eq!(text(injection, INDEX), index, "later files still fit the remaining total");
    let official = byte_len(text(injection, OFFICIAL_GLOSSARY));
    let bytes = official + byte_len(&glossary) + byte_len(&review) + byte_len(index);
    assert_eq!(injection["content"]["bytes"], json!(bytes));
    assert_eq!(
        injection["summary"],
        json!(format!(
            "context: {OFFICIAL_GLOSSARY}, {GLOSSARY}, {REVIEW}, {SPEC_REVIEW} (OVER_BUDGET), {README} (OVER_BUDGET), {INDEX}; {bytes} bytes"
        ))
    );

    let sent = prompts(&world);
    assert!(!sent[0].contains(&"r".repeat(64)), "an oversized file is never sent in part");
    assert!(!sent[0].contains(&"m".repeat(64)), "a file over the total is never sent in part");

    let warned: Vec<(Value, Value, Value, Value)> = logs
        .named(instance, "context.over_budget")
        .into_iter()
        .filter(|record| record["session_id"] == json!(id))
        .map(|record| {
            assert_eq!(record["level"], json!("warn"), "{record:?}");
            (record["path"].clone(), record["bytes"].clone(), record["limit"].clone(), record["budget"].clone())
        })
        .collect();
    assert_eq!(
        warned,
        [
            (json!(SPEC_REVIEW), json!(FILE_LIMIT + 1024), json!(FILE_LIMIT), json!("file")),
            (json!(README), json!(FILE_LIMIT), json!(TOTAL_LIMIT), json!("total")),
        ]
    );
    let records = injected_logs(&logs, instance, &id);
    assert_event_contract(&records[0], "context.injected");
    assert_eq!(listed(&records[0], "over_budget"), json!([file_pointer, total_pointer]));
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_running_sessions_keep_their_snapshot_and_new_sessions_get_the_new_mainline() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e04-6-snapshot";
    let world = project_world(root.path(), instance, &[(GLOSSARY, "Widget: v1 meaning\n")]).await;
    let early = world.project_chat(CLIENT, PROJECT, &READ).await;
    let first = talk(&world, &early, "noted").await;
    assert_eq!(text(injected(&first), GLOSSARY), "Widget: v1 meaning\n");

    commit_files(&world.projects(CLIENT).join(PROJECT), &[(GLOSSARY, "Widget: v2 meaning\n")], "glossary v2");
    let again = talk(&world, &early, "still noted").await;
    assert_eq!(kinds(&again), ["user_message", "assistant_message"], "a running session is not re-injected");
    let snapshot: Vec<Value> = world
        .blocks(&early)
        .await
        .into_iter()
        .filter(|block| block["kind"] == json!("context_injection"))
        .collect();
    assert_eq!(snapshot.len(), 1, "{snapshot:?}");
    assert_eq!(text(&snapshot[0], GLOSSARY), "Widget: v1 meaning\n", "the running session keeps v1");
    assert_eq!(injected_logs(&logs, instance, &early).len(), 1);

    let late = world.project_chat(CLIENT, PROJECT, &READ).await;
    let fresh = talk(&world, &late, "noted").await;
    assert_eq!(text(injected(&fresh), GLOSSARY), "Widget: v2 meaning\n", "a new session reads the new mainline");

    let sent = prompts(&world);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent[0].starts_with(INPUT_FENCE) && sent[0].contains("Widget: v1 meaning"), "{}", sent[0]);
    assert!(!sent[1].starts_with(INPUT_FENCE), "the second turn carries only the message: {}", sent[1]);
    assert!(sent[2].starts_with(INPUT_FENCE) && sent[2].contains("Widget: v2 meaning"), "{}", sent[2]);
    world.close().await;
}
