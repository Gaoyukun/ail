use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ail_harness::{
    CONFIG_KNOB_UNAVAILABLE, ConfigChoice, ConfigKnob, ConfigOption, HarnessAdapter, HarnessError,
    HarnessSession, INVALID_CONFIG_VALUE, InputBlock, McpLaunch, NON_INTERACTIVE_SESSION,
    OpenSessionRequest, RESUME_UNSUPPORTED, SESSION_CLOSED, SessionConfig, TURN_ALREADY_ACTIVE,
    TurnEventKind, TurnEvents, TurnInput, TurnOutcome,
};
use ail_proto::fam::session::StopReason;
use ail_testkit::{FakeHarness, FakeTurn};
use tokio::task::JoinHandle;

fn request(session_id: &str) -> OpenSessionRequest {
    OpenSessionRequest {
        session_id: session_id.to_string(),
        cwd: PathBuf::from("."),
        draft_dir: PathBuf::from("."),
        config: SessionConfig::default(),
        resume: None,
        mcp: McpLaunch {
            program: PathBuf::from("ail"),
            env: BTreeMap::new(),
        },
    }
}

fn input(turn_id: &str, human: bool) -> TurnInput {
    TurnInput {
        turn_id: turn_id.to_string(),
        human,
        blocks: vec![InputBlock::Text {
            text: "hello".to_string(),
        }],
        script_input: None,
    }
}

fn ignore() -> TurnEvents {
    Box::new(|_| {})
}

async fn open(harness: &FakeHarness, session_id: &str) -> Arc<dyn HarnessSession> {
    Arc::from(
        harness
            .open_session(request(session_id))
            .await
            .expect("the fake harness opens a session"),
    )
}

async fn start_turn(
    harness: &FakeHarness,
    session: &Arc<dyn HarnessSession>,
    turn_id: &str,
    human: bool,
) -> JoinHandle<Result<TurnOutcome, HarnessError>> {
    let started = harness.inputs().len() + 1;
    let running = session.clone();
    let turn = input(turn_id, human);
    let handle = tokio::spawn(async move { running.run_turn(turn, ignore()).await });
    while harness.inputs().len() < started {
        tokio::task::yield_now().await;
    }
    handle
}

#[tokio::test]
async fn m1_2_fake_harness_plays_scripted_events_and_outcome() {
    let harness = FakeHarness::new("fake", true);
    harness.push_turn(FakeTurn::outcome(
        vec![TurnEventKind::TextDelta {
            text: "hi".to_string(),
        }],
        TurnOutcome::stopped(StopReason::EndTurn),
    ));
    let session = open(&harness, "s1").await;
    assert_eq!(session.external_session_id(), "fake-s1");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let events: TurnEvents = Box::new(move |event| sink.lock().unwrap().push(event.event));
    let outcome = session.run_turn(input("t1", true), events).await.unwrap();
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![TurnEventKind::TextDelta {
            text: "hi".to_string()
        }]
    );
    assert_eq!(harness.opened()[0].session_id, "s1");
    assert_eq!(harness.inputs()[0].turn_id, "t1");
}

#[tokio::test]
async fn m1_2_fake_harness_allows_one_turn_and_concurrent_cancel() {
    let harness = FakeHarness::new("fake", true);
    harness.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let session = open(&harness, "s1").await;
    let running = start_turn(&harness, &session, "t1", true).await;
    let second = session.run_turn(input("t2", true), ignore()).await;
    assert_eq!(second.unwrap_err().code(), TURN_ALREADY_ACTIVE);
    session.cancel_turn().await.unwrap();
    let outcome = running.await.unwrap().unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert!(session.process_alive());
}

#[tokio::test]
async fn m1_2_fake_harness_close_ends_the_turn_and_every_later_call() {
    let harness = FakeHarness::new("fake", true);
    harness.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let session = open(&harness, "s1").await;
    let running = start_turn(&harness, &session, "t1", true).await;
    let report = session.close().await.unwrap();
    assert!(report.killed_pids.is_empty());
    assert_eq!(running.await.unwrap().unwrap_err().code(), SESSION_CLOSED);
    let turn = session.run_turn(input("t2", true), ignore()).await;
    assert_eq!(turn.unwrap_err().code(), SESSION_CLOSED);
    let config = session.set_config(ConfigKnob::Mode, "plan".to_string()).await;
    assert_eq!(config.unwrap_err().code(), SESSION_CLOSED);
    assert_eq!(session.cancel_turn().await.unwrap_err().code(), SESSION_CLOSED);
    assert_eq!(session.close().await.unwrap_err().code(), SESSION_CLOSED);
    assert!(!session.process_alive());
}

#[tokio::test]
async fn m1_2_fake_harness_keeps_process_alive_until_the_tree_is_empty() {
    let harness = FakeHarness::new("fake", true);
    harness.fail_next_close(vec![4242]);
    let session = open(&harness, "s1").await;
    assert!(session.process_alive());
    let failed = session.close().await.unwrap_err();
    assert_eq!(
        failed,
        HarnessError::CloseFailed {
            surviving_pids: vec![4242]
        }
    );
    assert!(session.process_alive());
    assert_eq!(session.process_tree_pids(), vec![4242]);
    session.close().await.unwrap();
    assert!(!session.process_alive());
    assert!(session.process_tree_pids().is_empty());
}

#[tokio::test]
async fn m1_2_fake_harness_non_interactive_is_alive_only_during_a_turn() {
    let harness = FakeHarness::new("script", false);
    harness.push_turn(FakeTurn::until_cancelled(Vec::new()));
    let session = open(&harness, "s1").await;
    assert!(!session.process_alive());
    let human = session.run_turn(input("t0", true), ignore()).await;
    assert_eq!(human.unwrap_err().code(), NON_INTERACTIVE_SESSION);
    let running = start_turn(&harness, &session, "t1", false).await;
    assert!(session.process_alive());
    session.cancel_turn().await.unwrap();
    running.await.unwrap().unwrap();
    assert!(!session.process_alive());
    let mut resume = request("s2");
    resume.resume = Some("ext-1".to_string());
    let reopened = harness.open_session(resume).await;
    assert_eq!(reopened.err().unwrap().code(), RESUME_UNSUPPORTED);
}

#[tokio::test]
async fn m1_2_fake_harness_applies_config_knobs() {
    let options = vec![ConfigOption {
        id: "mode".to_string(),
        name: "Mode".to_string(),
        knob: Some(ConfigKnob::Mode),
        current: "default".to_string(),
        choices: vec![
            ConfigChoice {
                id: "default".to_string(),
                name: "Default".to_string(),
            },
            ConfigChoice {
                id: "plan".to_string(),
                name: "Plan".to_string(),
            },
        ],
    }];
    let harness = FakeHarness::new("fake", true).with_config(options);
    let mut opening = request("s1");
    opening.config.mode = Some("plan".to_string());
    let session: Arc<dyn HarnessSession> =
        Arc::from(harness.open_session(opening).await.unwrap());
    assert_eq!(session.current_config()[0].current, "plan");
    let invalid = session.set_config(ConfigKnob::Mode, "yolo".to_string()).await;
    assert_eq!(invalid.unwrap_err().code(), INVALID_CONFIG_VALUE);
    let missing = session.set_config(ConfigKnob::Model, "m".to_string()).await;
    assert_eq!(missing.unwrap_err().code(), CONFIG_KNOB_UNAVAILABLE);
    let updated = session
        .set_config(ConfigKnob::Mode, "default".to_string())
        .await
        .unwrap();
    assert_eq!(updated[0].current, "default");
}
