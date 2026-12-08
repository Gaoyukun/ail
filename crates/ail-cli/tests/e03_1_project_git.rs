mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ail_proto::{Checkout, Msg, ProtoError, WorktreeAdd, WorktreeLand};
use ail_testkit::{FaultGit, LogCapture, assert_event_contract, capture, commit_files, init_repo, temp_dir};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;

use support::{StandIn, WAIT, stand_in};

const CLIENT: &str = "c1";
const APP: &str = "app";
const OTHER: &str = "other";
const STALL: Duration = Duration::from_millis(500);

type Record = Map<String, Value>;

struct Stage {
    stand: StandIn,
    fault: Arc<FaultGit>,
    logs: LogCapture,
    instance: &'static str,
}

impl Stage {
    async fn open(root: &Path, instance: &'static str) -> Stage {
        let logs = capture();
        let fault = Arc::new(FaultGit::hold("land"));
        let injected = fault.clone();
        let stand = stand_in(root, instance, CLIENT, move |config| config.git = injected).await;
        for project in [APP, OTHER] {
            let dir = stand.projects_dir.join(project);
            init_repo(&dir);
            commit_files(&dir, &[("README.md", "hello\n")], "init");
        }
        Stage {
            stand,
            fault,
            logs,
            instance,
        }
    }

    fn send(&self, t: &str, body: impl Serialize) -> JoinHandle<Result<Msg, ProtoError>> {
        let msg = Msg::new("project", t, body).unwrap_or_else(|e| panic!("encode project.{t}: {e}"));
        let link = self.stand.link.clone();
        tokio::spawn(async move { link.request(msg).await })
    }

    fn app_steps(&self) -> Vec<String> {
        self.fault
            .steps()
            .into_iter()
            .filter(|step| step.ends_with(&format!(" {APP}")) || step.contains(&format!(" {APP}/")))
            .collect()
    }

    async fn wait_step(&self, step: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.fault.steps().iter().any(|seen| seen == step) {
            assert!(
                Instant::now() < deadline,
                "git step {step:?} not seen within {WAIT:?}: {:?}",
                self.fault.steps()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn records(&self, event: &str, effect_id: &str) -> Vec<Record> {
        self.logs
            .named(self.instance, event)
            .into_iter()
            .filter(|record| record.get("effect_id") == Some(&json!(effect_id)))
            .collect()
    }

    async fn wait_record(&self, event: &str, effect_id: &str) -> Record {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(record) = self.records(event, effect_id).into_iter().next() {
                return record;
            }
            assert!(
                Instant::now() < deadline,
                "no {event} for {effect_id} within {WAIT:?}: {:?}",
                self.logs.named(self.instance, event)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn close(self) {
        self.stand.daemon.shutdown().await.expect("shut down the daemon");
    }
}

async fn answered(handle: JoinHandle<Result<Msg, ProtoError>>) -> Result<Msg, ProtoError> {
    tokio::time::timeout(WAIT, handle)
        .await
        .unwrap_or_else(|_| panic!("no answer within {WAIT:?}"))
        .expect("the request task")
}

fn add(effect_id: &str, project: &str, name: &str) -> WorktreeAdd {
    WorktreeAdd {
        effect_id: effect_id.to_string(),
        project: project.to_string(),
        name: name.to_string(),
        base: "main".to_string(),
    }
}

fn land(effect_id: &str) -> WorktreeLand {
    WorktreeLand {
        effect_id: effect_id.to_string(),
        project: APP.to_string(),
        name: "w0".to_string(),
        worktree_id: "w_w0".to_string(),
        target: "main".to_string(),
        expected_head: "0".repeat(40),
        message: "Land w0".to_string(),
    }
}

fn checkout(effect_id: &str, project: &str) -> Checkout {
    Checkout {
        effect_id: effect_id.to_string(),
        project: project.to_string(),
        kind: "repo".to_string(),
        branch: None,
        remote: None,
    }
}

fn position(record: &Record) -> Option<&Value> {
    record.get("position")
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_project_git_serializes_writes_per_project_in_arrival_order() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e03-1-project-git").await;

    let landing = stage.send("land", land("fx_land"));
    stage.wait_step("begin land app/w0").await;
    let first = stage.send("worktree_add", add("fx_w1", APP, "w1"));
    assert_eq!(position(&stage.wait_record("resource.queued", "fx_w1").await), Some(&json!(1)));
    let checked = stage.send("checkout", checkout("fx_checkout", APP));
    assert_eq!(position(&stage.wait_record("resource.queued", "fx_checkout").await), Some(&json!(2)));
    let second = stage.send("worktree_add", add("fx_w2", APP, "w2"));
    assert_eq!(position(&stage.wait_record("resource.queued", "fx_w2").await), Some(&json!(3)));
    let resent = stage.send("land", land("fx_land"));

    let other = answered(stage.send("worktree_add", add("fx_other", OTHER, "o1")))
        .await
        .expect("another project's worktree_add runs while app is held");
    assert_eq!((other.fam(), other.t()), ("project", "worktree"));
    assert_eq!(stage.app_steps(), ["begin land app/w0"], "nothing else touches app while the landing is held");
    assert!(stage.records("resource.queued", "fx_other").is_empty(), "other never waits for app");

    stage.fault.release();
    let failed = answered(landing).await.expect_err("landing an unknown worktree fails");
    let replayed = answered(resent).await.expect_err("the resent landing answers with the same failure");
    assert_eq!((&replayed.code, &replayed.message), (&failed.code, &failed.message));
    for (handle, name) in [(first, "w1"), (second, "w2")] {
        let added = answered(handle)
            .await
            .unwrap_or_else(|e| panic!("worktree_add {name} runs after the failed landing: {e}"));
        assert_eq!((added.fam(), added.t()), ("project", "worktree"));
    }
    let ok = answered(checked).await.expect("the queued checkout runs");
    assert_eq!((ok.fam(), ok.t()), ("project", "ok"));
    assert_eq!(
        stage.app_steps(),
        [
            "begin land app/w0",
            "end land app/w0",
            "begin worktree_add app/w1",
            "end worktree_add app/w1",
            "begin ensure_clone app",
            "end ensure_clone app",
            "begin worktree_add app/w2",
            "end worktree_add app/w2",
        ],
        "app's writes run one at a time in arrival order"
    );

    assert_eq!(stage.records("resource.hit", "fx_land").len(), 1, "the resent landing does not queue again");
    assert_eq!(stage.records("resource.granted", "fx_land").len(), 1);
    assert!(stage.records("resource.queued", "fx_land").is_empty());
    for effect_id in ["fx_land", "fx_w1", "fx_checkout", "fx_w2", "fx_other"] {
        assert_eq!(
            stage.records("resource.released", effect_id).len(),
            1,
            "{effect_id} releases its slot once, failed or not"
        );
    }
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_1_project_git_a_waiter_stalled_after_its_hit_keeps_its_place() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-e03-1-project-git-stall").await;
    let landing = stage.send("land", land("fx_land"));
    stage.wait_step("begin land app/w0").await;

    stage
        .logs
        .stall_once(stage.instance, "resource.queued", ("effect_id", "fx_slow"), STALL);
    let slow = stage.send("worktree_add", add("fx_slow", APP, "slow"));
    stage.wait_record("resource.queued", "fx_slow").await;
    let fast = stage.send("worktree_add", add("fx_fast", APP, "fast"));
    stage.wait_record("resource.queued", "fx_fast").await;
    stage.fault.release();
    answered(landing).await.expect_err("landing an unknown worktree fails");
    for (handle, name) in [(slow, "slow"), (fast, "fast")] {
        answered(handle)
            .await
            .unwrap_or_else(|e| panic!("worktree_add {name} runs: {e}"));
    }

    let hits: Vec<Value> = stage
        .logs
        .named(stage.instance, "resource.hit")
        .into_iter()
        .filter_map(|mut record| record.remove("effect_id"))
        .collect();
    assert_eq!(hits, [json!("fx_land"), json!("fx_slow"), json!("fx_fast")]);
    assert_eq!(position(&stage.records("resource.queued", "fx_slow")[0]), Some(&json!(1)));
    assert_eq!(position(&stage.records("resource.queued", "fx_fast")[0]), Some(&json!(2)));
    assert_eq!(
        stage.app_steps(),
        [
            "begin land app/w0",
            "end land app/w0",
            "begin worktree_add app/slow",
            "end worktree_add app/slow",
            "begin worktree_add app/fast",
            "end worktree_add app/fast",
        ],
        "a request that stalls right after it queued still runs before the one that hit later"
    );
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_2_project_git_resource_events_carry_the_project_key() {
    let root = temp_dir();
    let stage = Stage::open(root.path(), "dev-x2-project-git").await;
    let key = format!("core:project-git:{APP}");

    let landing = stage.send("land", land("fx_land"));
    stage.wait_step("begin land app/w0").await;
    let adding = stage.send("worktree_add", add("fx_add", APP, "w1"));
    stage.wait_record("resource.queued", "fx_add").await;
    stage.fault.release();
    answered(landing).await.expect_err("landing an unknown worktree fails");
    answered(adding).await.expect("the queued worktree_add runs");

    for (effect_id, source) in [("fx_land", "project.land"), ("fx_add", "project.worktree_add")] {
        let hits = stage.records("resource.hit", effect_id);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_event_contract(&hits[0], "resource.hit");
        let keys: Value = serde_json::from_str(hits[0]["keys"].as_str().expect("keys is JSON text")).expect("keys parse");
        assert_eq!(keys, json!([key]));
        assert_eq!(hits[0]["source"], json!(source));
        assert_eq!(hits[0]["session_id"], json!(""));
    }
    for (event, effect_id) in [
        ("resource.queued", "fx_add"),
        ("resource.granted", "fx_land"),
        ("resource.granted", "fx_add"),
        ("resource.released", "fx_land"),
        ("resource.released", "fx_add"),
    ] {
        let records = stage.records(event, effect_id);
        assert_eq!(records.len(), 1, "{event} for {effect_id}: {records:?}");
        assert_event_contract(&records[0], event);
        assert_eq!(records[0]["key"], json!(key));
        assert_eq!(records[0]["client"], json!(CLIENT));
    }
    assert_eq!(stage.records("resource.released", "fx_land")[0]["next"], json!(1));
    assert_eq!(stage.records("resource.released", "fx_add")[0]["next"], json!(0));
    stage.close().await;
}
