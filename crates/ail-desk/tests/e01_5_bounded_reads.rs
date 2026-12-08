mod support;

use std::collections::BTreeSet;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ail_desk::Plane;
use ail_testkit::{assert_event_contract, capture, http_get, temp_dir};
use serde_json::{Value, json};

use support::{config, data_dir, four_planes_toml, hot_transcripts, seed_session, start};

const LOG_LINES: usize = 5000;
const JOBS: usize = 230;
const TURNS: i64 = 1000;

fn insert_job(db: &rusqlite::Connection, id: &str, session: &str, command: &str, created_at: i64, log_bytes: i64) {
    db.execute(
        "INSERT INTO background_jobs (id, session_id, client, call_id, command, resource, state, exit_code, log_path, \
         log_bytes, created_at, started_at, ended_at) \
         VALUES (?1, ?2, 'c1', ?1, ?3, 'plugin:tools:rust-test', 'exited', 0, 'job-logs/' || ?1 || '.log', ?4, ?5, ?5, ?5)",
        rusqlite::params![id, session, command, log_bytes, created_at],
    )
    .unwrap_or_else(|e| panic!("insert job {id}: {e}"));
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock is after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds since 1970 fit in i64")
}

fn desk_db(data: &Path) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch("PRAGMA foreign_keys = OFF;").expect("foreign keys off");
    db
}

async fn get(addr: SocketAddr, path: &str) -> Value {
    let response = http_get(addr, path).await;
    assert_eq!(response.status, 200, "GET {path}: {}", response.body);
    response.json()
}

async fn refused(addr: SocketAddr, path: &str, status: u16, code: &str) -> Value {
    let response = http_get(addr, path).await;
    assert_eq!(response.status, status, "GET {path}: {}", response.body);
    let body = response.json();
    assert_eq!(body["code"], json!(code), "GET {path}: {body}");
    body
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {page}"))
        .iter()
        .map(|item| item["id"].as_str().expect("an id").to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_5_a_5000_line_job_log_reads_as_a_bounded_tail_and_continues_without_gaps() {
    let root = temp_dir();
    let desk = start(config(root.path(), "dev-e01-5-log", &four_planes_toml(&[]))).await;
    let data = data_dir(root.path());
    seed_session(&data, "s_log");
    let text: String = (1..=LOG_LINES).map(|i| format!("line {i:04} of the long job log\n")).collect();
    fs::create_dir_all(data.join("job-logs")).expect("create job-logs");
    fs::write(data.join("job-logs/j-log.log"), &text).expect("write the job log");
    let db = desk_db(&data);
    let now = now_ms();
    insert_job(&db, "j-log", "s_log", "cargo test --workspace", now, text.len() as i64);
    insert_job(&db, "j-gone", "s_log", "cargo test", now + 1, 4096);
    drop(db);

    for plane in [Plane::Control, Plane::Readonly] {
        let addr = desk.addrs(plane)[0];
        let tail = get(addr, "/api/jobs/j-log/log").await;
        let shown = tail["text"].as_str().expect("text");
        assert_eq!(shown.lines().count(), 50, "the default tail is 50 lines: {shown}");
        assert!(shown.starts_with("line 4951 ") && shown.ends_with("line 5000 of the long job log\n"), "{shown}");
        assert_eq!(
            (&tail["next_offset"], &tail["has_more"], &tail["log_bytes"], &tail["state"]),
            (&json!(text.len()), &json!(false), &json!(text.len()), &json!("exited")),
            "{tail}"
        );
        let wide = get(addr, "/api/jobs/j-log/log?limit=200").await;
        assert_eq!(wide["text"].as_str().expect("text").lines().count(), 200, "{wide}");
        refused(addr, "/api/jobs/j-log/log?limit=201", 400, "PAGE_LIMIT_EXCEEDED").await;

        let mut read = String::new();
        let mut offset = 0;
        let mut pages = 0;
        loop {
            let page = get(addr, &format!("/api/jobs/j-log/log?offset={offset}&limit=200")).await;
            assert_eq!(page["offset"], json!(offset), "{page}");
            let chunk = page["text"].as_str().expect("text");
            assert!(chunk.lines().count() <= 200 && chunk.len() <= 64 * 1024, "one page is bounded: {} bytes", chunk.len());
            read.push_str(chunk);
            offset = page["next_offset"].as_u64().expect("next_offset");
            pages += 1;
            if page["has_more"] == json!(false) {
                break;
            }
        }
        assert_eq!(pages, LOG_LINES / 200, "200 lines per page");
        assert_eq!(read, text, "the pages put the whole log back together, nothing twice and nothing missing");
        refused(addr, &format!("/api/jobs/j-log/log?offset={}", text.len() + 1), 400, "INVALID_ARGUMENT").await;

        let gone = refused(addr, "/api/jobs/j-gone/log", 404, "NOT_FOUND").await;
        assert!(gone["message"].as_str().is_some_and(|m| m.contains("does not exist") && m.contains("job-logs/j-gone.log")), "{gone}");
    }
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_5_the_job_list_pages_newest_first_by_before_and_filters_by_session() {
    let logs = capture();
    let instance = "dev-e01-5-jobs";
    let root = temp_dir();
    let desk = start(config(root.path(), instance, &four_planes_toml(&[]))).await;
    let data = data_dir(root.path());
    seed_session(&data, "s_a");
    seed_session(&data, "s_b");
    let db = desk_db(&data);
    let long = format!("cargo test {}", "x".repeat(300));
    let now = now_ms();
    for i in 0..JOBS {
        let session = if i % 2 == 0 { "s_a" } else { "s_b" };
        let command = if i == 0 { long.as_str() } else { "cargo test" };
        insert_job(&db, &format!("j-{i:04}"), session, command, now + (i / 2) as i64, 0);
    }
    drop(db);
    let newest_first: Vec<String> = (0..JOBS).rev().map(|i| format!("j-{i:04}")).collect();

    for plane in [Plane::Control, Plane::Readonly] {
        let addr = desk.addrs(plane)[0];
        let first = get(addr, "/api/jobs").await;
        assert_eq!(ids(&first), newest_first[..50], "50 by default, newest first");
        let item = first["items"][0].as_object().expect("an item");
        let keys: BTreeSet<&str> = item.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "id", "session_id", "client", "command", "resource", "state", "exit_code", "log_bytes", "created_at",
                "started_at", "ended_at"
            ]),
            "{item:?}"
        );
        refused(addr, "/api/jobs?limit=201", 400, "PAGE_LIMIT_EXCEEDED").await;

        let mut seen = Vec::new();
        let mut path = "/api/jobs?limit=200".to_string();
        loop {
            let page = get(addr, &path).await;
            let found = ids(&page);
            assert!(!found.is_empty() && found.len() <= 200);
            let last = found.last().cloned().expect("a job");
            seen.extend(found);
            if page["has_more"] == json!(false) {
                break;
            }
            path = format!("/api/jobs?limit=200&before={last}");
        }
        assert_eq!(seen, newest_first, "before pages through every job once");

        let only_a = ids(&get(addr, "/api/jobs?session_id=s_a&limit=200").await);
        let expected: Vec<String> = newest_first.iter().filter(|id| id[2..].parse::<usize>().unwrap() % 2 == 0).cloned().collect();
        assert_eq!(only_a, expected);
        let older = ids(&get(addr, &format!("/api/jobs?session_id=s_b&before={}", newest_first[0])).await);
        assert_eq!(older[0], newest_first[2], "before and session_id combine");
        refused(addr, "/api/jobs?before=j-none", 404, "NOT_FOUND").await;
        refused(addr, "/api/jobs?session=s_a", 400, "INVALID_ARGUMENT").await;

        let listed = get(addr, "/api/jobs?session_id=s_a&before=j-0002").await;
        assert_eq!(listed["items"][0]["command"].as_str().map(|c| c.chars().count()), Some(200), "{listed}");
        let detail = get(addr, "/api/jobs/j-0000").await;
        assert_eq!(detail["command"], json!(long));
        assert_eq!((&detail["call_id"], &detail["log_path"]), (&json!("j-0000"), &json!("job-logs/j-0000.log")));
    }
    let rejected = logs.named(instance, "http.page_limit_rejected");
    let record = rejected
        .iter()
        .find(|record| record["route"] == json!("/api/jobs"))
        .unwrap_or_else(|| panic!("the over-limit list is logged: {rejected:?}"));
    assert_event_contract(record, "http.page_limit_rejected");
    assert_eq!((&record["requested"], &record["limit"]), (&json!(201), &json!(200)), "{record:?}");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_5_the_blocks_of_1000_turns_read_page_by_page_without_gaps() {
    let root = temp_dir();
    let desk = start(config(root.path(), "dev-e01-5-blocks", &four_planes_toml(&[]))).await;
    let data = data_dir(root.path());
    seed_session(&data, "s_long");
    let mut db = rusqlite::Connection::open(hot_transcripts(&data)).expect("open the hot transcripts shard");
    let tx = db.transaction().expect("begin");
    for seq in 1..=TURNS * 2 {
        let content = json!(format!("block {seq}")).to_string();
        let hash = ail_store::content_hash(content.as_bytes());
        tx.execute(
            "INSERT OR IGNORE INTO blobs (hash, codec, size, data) VALUES (?1, 'raw', ?2, ?3)",
            rusqlite::params![hash, content.len() as i64, content.as_bytes()],
        )
        .expect("insert a blob");
        let (kind, origin) = if seq % 2 == 1 { ("user_message", Some("human")) } else { ("assistant_message", None) };
        tx.execute(
            "INSERT INTO chat_blocks (session_id, seq, turn_id, context_epoch, kind, origin_kind, summary, content_hash, at) \
             VALUES ('s_long', ?1, ?2, 0, ?3, ?4, ?5, ?6, ?1)",
            rusqlite::params![seq, format!("t{}", (seq + 1) / 2), kind, origin, format!("b{seq}"), hash],
        )
        .expect("insert a chat block");
    }
    tx.commit().expect("commit the blocks");

    for plane in [Plane::Control, Plane::Readonly] {
        let addr = desk.addrs(plane)[0];
        let first = get(addr, "/api/sessions/s_long/blocks").await;
        assert_eq!(first["items"].as_array().map(Vec::len), Some(50), "50 by default");
        refused(addr, "/api/sessions/s_long/blocks?limit=201", 400, "PAGE_LIMIT_EXCEEDED").await;
        let mut seqs = Vec::new();
        let mut turns = BTreeSet::new();
        let mut after = 0;
        loop {
            let page = get(addr, &format!("/api/sessions/s_long/blocks?after_seq={after}&limit=200")).await;
            let items = page["items"].as_array().expect("items");
            assert!(!items.is_empty() && items.len() <= 200);
            for item in items {
                seqs.push(item["seq"].as_i64().expect("seq"));
                turns.insert(item["turn_id"].as_str().expect("turn").to_string());
                assert_eq!(item["content"], json!(format!("block {}", item["seq"])), "{item}");
            }
            after = *seqs.last().expect("a block");
            if page["has_more"] == json!(false) {
                break;
            }
        }
        assert_eq!(seqs, (1..=TURNS * 2).collect::<Vec<_>>(), "every block once, in order");
        assert_eq!(turns.len(), TURNS as usize);
    }
    desk.shutdown().await.expect("shut down the desk");
}
