mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ail_testkit::{git, temp_dir};
use serde_json::{Value, json};

use support::world::{World, result_text, script_plugin, slashed};

const DEADLINE: Duration = Duration::from_secs(240);
const WORKER: [&str; 3] = ["workspace_read", "workspace_write", "worktree_manage"];
const GOALS: usize = 2;
const TURNS: usize = 3;
const CHILD_SLEEP_MS: u64 = 300;

struct Side {
    instance: &'static str,
    marker: &'static str,
    main: &'static str,
    app: &'static str,
}

static SIDES: [Side; 2] = [
    Side {
        instance: "dev-g3-a",
        marker: "g3-marker-alpha",
        main: "a1",
        app: "a2",
    },
    Side {
        instance: "dev-g3-b",
        marker: "g3-marker-bravo",
        main: "b1",
        app: "b2",
    },
];

struct Ran {
    world: World,
    sessions: BTreeSet<String>,
    marked: Vec<String>,
    landed: String,
    worktree: PathBuf,
}

async fn goals(world: &World) -> Vec<String> {
    let mut sessions = Vec::new();
    for _ in 0..GOALS {
        let created = world.goal("tools/check", json!({})).await;
        let goal = world
            .settled_goal(created["goal_id"].as_str().expect("goal id"), "completed")
            .await;
        assert_eq!(goal["state"], json!("completed"), "{goal}");
        for id in created["session_ids"].as_array().expect("goal sessions") {
            sessions.push(id.as_str().expect("session id").to_string());
        }
    }
    sessions
}

async fn chat(world: &World, side: &Side) -> String {
    let id = world.chat(side.main, &["workspace_read"]).await;
    for turn in 0..TURNS {
        let text = format!("{} turn {turn}", side.marker);
        let sent = world
            .say(&id, json!([{ "agent_message_chunk": text, "after_ms": 100 }, { "end": "end_turn" }]))
            .await;
        let ended = world.turn_ended(&id, &sent).await;
        assert_eq!(ended["outcome"], json!("completed"), "{ended}");
    }
    id
}

async fn land(world: &World, side: &Side) -> (String, String, PathBuf) {
    let id = world.chat(side.app, &WORKER).await;
    let started = world
        .call(&id, "worktree", json!({ "action": "start", "project": "app", "name": "g3" }))
        .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let path = PathBuf::from(result_text(&started));
    let wrote = world
        .call(&id, "write", json!({ "path": slashed(&path.join("g3.txt")), "content": side.marker }))
        .await;
    assert_eq!(wrote["isError"], json!(false), "{wrote}");
    git(&path, &["add", "--all"]);
    git(&path, &["commit", "--quiet", "-m", side.marker]);
    let finished = world
        .call(&id, "worktree", json!({ "action": "finish", "name": "g3", "message": format!("Land {}", side.marker) }))
        .await;
    assert_eq!(finished["isError"], json!(false), "{finished}");
    (id, result_text(&finished).to_string(), path)
}

async fn run(root: PathBuf, side: &'static Side) -> Ran {
    let world = World::open(&root, side.instance, &[side.main, side.app]).await;
    world.configure(side.main, side.app, &script_plugin(side.marker, CHILD_SLEEP_MS)).await;
    let (goal_sessions, chatted, (lander, landed, worktree)) =
        tokio::join!(goals(&world), chat(&world, side), land(&world, side));
    let mut marked = goal_sessions.clone();
    marked.push(chatted.clone());
    let mut sessions: BTreeSet<String> = marked.iter().cloned().collect();
    sessions.insert(lander);
    Ran {
        world,
        sessions,
        marked,
        landed,
        worktree,
    }
}

async fn listed(world: &World, path: &str, key: &str) -> BTreeSet<String> {
    let (status, body) = world.get(path).await;
    assert_eq!(status, 200, "{body}");
    body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item[key].as_str().expect("a listed key").to_string())
        .collect()
}

fn wire_log(root: &Path, client: &str) -> String {
    let path = root.join(format!("agents-{client}")).join("mock-agent.wire.jsonl");
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[tokio::test(flavor = "multi_thread")]
async fn g3_two_desks_with_two_daemons_each_run_concurrently_without_crosstalk() {
    let roots = [temp_dir(), temp_dir()];
    let tasks: Vec<_> = SIDES
        .iter()
        .zip(&roots)
        .map(|(side, root)| tokio::spawn(run(root.path().to_path_buf(), side)))
        .collect();
    let ran: Vec<Ran> = tokio::time::timeout(DEADLINE, futures_util::future::try_join_all(tasks))
        .await
        .unwrap_or_else(|_| panic!("two concurrent instances did not finish within {DEADLINE:?}: a deadlock"))
        .expect("an instance task");

    for (index, (side, mine)) in SIDES.iter().zip(&ran).enumerate() {
        let other = &SIDES[1 - index];
        let theirs = &ran[1 - index];
        let world = &mine.world;
        assert_eq!(
            listed(world, "/api/clients", "name").await,
            BTreeSet::from([side.main.to_string(), side.app.to_string()]),
            "{}",
            side.instance
        );
        assert_eq!(listed(world, "/api/sessions", "id").await, mine.sessions, "{}", side.instance);
        for session in &mine.sessions {
            let blocks = Value::Array(world.blocks(session).await).to_string();
            assert!(!blocks.contains(other.marker), "{session} of {} shows {}: {blocks}", side.instance, other.marker);
            let foreign = theirs.world.root.file_name().expect("temp dir name").to_string_lossy().into_owned();
            assert!(!blocks.contains(&foreign), "{session} of {} shows {foreign}: {blocks}", side.instance);
            if mine.marked.contains(session) {
                assert!(blocks.contains(side.marker), "{session} of {} lacks {}: {blocks}", side.instance, side.marker);
            }
        }

        let app = world.projects(side.app).join("app");
        assert_eq!(git(&app, &["rev-parse", "HEAD"]), mine.landed);
        assert_eq!(git(&app, &["log", "-1", "--format=%s"]), format!("Land {}", side.marker));
        assert_eq!(fs::read_to_string(app.join("g3.txt")).expect("g3.txt"), side.marker);
        assert!(!mine.worktree.exists(), "{} removed its worktree", side.instance);
        assert!(!git(&app, &["log", "--format=%s"]).contains(other.marker), "{} history", side.instance);
        let wire = wire_log(&world.root, side.main);
        assert!(wire.contains(side.marker) && !wire.contains(other.marker), "{} agent wire", side.instance);
    }
    for ran in ran {
        ran.world.close().await;
    }
}
