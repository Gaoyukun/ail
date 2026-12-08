mod support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ail_proto::{Empty, Link, Msg};
use ail_testkit::{http_get, temp_dir};
use serde_json::json;

use support::mcp::link_as;
use support::world::{World, script_plugin};
use support::{issue_code, join};

const INSTANCE: &str = "dev-g4-isolation";
const CLIENT: &str = "c1";
const PROBE: &str = "probe";
const ROWS: usize = 1_000_000;
const SLOW_LOOPS: usize = 2;
const SLOW_FLOOR: Duration = Duration::from_millis(250);
const GOALS: usize = 3;
const CHILD_SLEEP_MS: u64 = 6_000;
const SAMPLES: usize = 120;
const PAUSE: Duration = Duration::from_millis(15);
const P99_LIMIT: Duration = Duration::from_millis(200);

fn fill_sessions(desk_dir: &Path) {
    let mut db = rusqlite::Connection::open(desk_dir.join("desk.db")).expect("open desk.db");
    db.busy_timeout(Duration::from_secs(30)).expect("busy_timeout");
    let tx = db.transaction().expect("begin the bulk insert");
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, \
                 status, schedulable, process_alive, created_at) \
                 VALUES (?1, 'user', 'user', '[]', 'claude', ?2, ?3, 1, '.', 'ready', 0, 0, ?4)",
            )
            .expect("prepare the bulk insert");
        let machines = json!([]).to_string();
        for n in 0..ROWS {
            insert
                .execute(rusqlite::params![format!("g4-bulk-{n}"), PROBE, machines, n as i64])
                .expect("insert a bulk session");
        }
    }
    tx.commit().expect("commit the bulk insert");
}

async fn probe_link(world: &World) -> Link {
    let code = issue_code(&world.desk).await;
    let state_dir = join(&world.desk, &code, PROBE, &world.root, &world.instance)
        .await
        .expect("join the probe client");
    link_as(&world.desk, &state_dir, PROBE, &world.instance).await
}

fn p99(samples: &mut [Duration]) -> Duration {
    samples.sort_unstable();
    samples[(samples.len() * 99).div_ceil(100) - 1]
}

async fn timed_get(addr: std::net::SocketAddr, path: &str) -> Duration {
    let started = Instant::now();
    let response = http_get(addr, path).await;
    let took = started.elapsed();
    assert_eq!(response.status, 200, "GET {path}: {}", response.body);
    took
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn g4_slow_queries_and_blocking_children_keep_heartbeat_health_and_reads_under_200ms() {
    let root = temp_dir();
    let world = World::open(root.path(), INSTANCE, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &script_plugin("g4", CHILD_SLEEP_MS)).await;
    let chat = world.chat(CLIENT, &["workspace_read"]).await;
    let turn = world
        .say(&chat, json!([{ "agent_message_chunk": "g4 reads this" }, { "end": "end_turn" }]))
        .await;
    world.turn_ended(&chat, &turn).await;
    let probe = probe_link(&world).await;
    let desk_dir = world.root.join("desk");
    let filling = Instant::now();
    tokio::task::spawn_blocking(move || fill_sessions(&desk_dir))
        .await
        .expect("fill the sessions table");
    eprintln!("g4: filled {ROWS} sessions in {:?}", filling.elapsed());

    let control = world.control();
    let readonly = world.readonly();
    let stop = Arc::new(AtomicBool::new(false));
    let slow: Vec<_> = (0..SLOW_LOOPS)
        .map(|_| {
            let stop = stop.clone();
            tokio::spawn(async move {
                let mut took = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    took.push(timed_get(control, "/api/sessions").await);
                }
                took
            })
        })
        .collect();
    let mut goals = Vec::new();
    for _ in 0..GOALS {
        goals.push(world.goal("tools/check", json!({})).await);
    }
    let first = goals[0]["session_ids"][0].as_str().expect("the first goal's session").to_string();
    world
        .wait_get(&format!("/api/sessions/{first}"), "the first script child runs", |status, body| {
            status == 200 && body["open_turn"].is_string()
        })
        .await;

    let mut heartbeat = Vec::new();
    let mut health = Vec::new();
    let mut reads = Vec::new();
    let blocks = format!("/api/sessions/{chat}/blocks?after_seq=0");
    for _ in 0..SAMPLES {
        let started = Instant::now();
        let pong = probe
            .request(Msg::new("link", "ping", Empty {}).expect("a ping"))
            .await
            .expect("the desk answers the ping");
        heartbeat.push(started.elapsed());
        assert_eq!((pong.fam(), pong.t()), ("link", "pong"));
        health.push(timed_get(control, "/api/health").await);
        reads.push(timed_get(readonly, &blocks).await);
        tokio::time::sleep(PAUSE).await;
    }
    let (status, still) = world
        .get(&format!("/api/goals/{}", goals[0]["goal_id"].as_str().expect("goal id")))
        .await;
    assert_eq!(status, 200, "{still}");
    assert_ne!(still["state"], json!("completed"), "the first child kept sleeping through the samples: {still}");

    stop.store(true, Ordering::SeqCst);
    let mut slow_took = Vec::new();
    for task in slow {
        slow_took.extend(task.await.expect("a slow query loop"));
    }
    slow_took.sort_unstable();
    let median = slow_took[slow_took.len() / 2];
    assert!(
        median >= SLOW_FLOOR,
        "the big-table listing is really slow: median {median:?} over {} runs",
        slow_took.len()
    );
    for goal in &goals {
        world.settled_goal(goal["goal_id"].as_str().expect("goal id"), "completed").await;
    }

    let report = [
        ("link.ping round trip", p99(&mut heartbeat)),
        ("GET /api/health", p99(&mut health)),
        ("readonly GET blocks", p99(&mut reads)),
    ];
    eprintln!("g4: slow listing median {median:?} over {} runs; p99 {report:?}", slow_took.len());
    for (what, p99) in report {
        assert!(p99 < P99_LIMIT, "{what}: p99 {p99:?} is not under {P99_LIMIT:?}");
    }
    probe.close("g4 done").await;
    world.close().await;
}
