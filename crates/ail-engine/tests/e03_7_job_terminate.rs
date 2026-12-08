mod support;

use ail_engine::zones::orchestration::OrchestrationCommand;
use ail_engine::zones::sessions::{Note, Owner, SessionsCommand, StartBy};
use ail_engine::zones::tools::jobs::{JobState, JobsCommand, JobsEffect};
use ail_engine::zones::tools::resources::{ResourcesCommand, ResourcesReply};
use ail_engine::zones::tools::seats::SeatNote;
use ail_engine::zones::tools::{ToolsCommand, ToolsEffect, ToolsReply};
use ail_engine::{Actor, Command, EffectAction, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, notes};

const A: &str = "c2";
const CLAUDE: &str = "core:harness:claude";
const RUST_TEST: &str = "plugin:tools:rust-test";

async fn client(bench: &Bench, command: ToolsCommand) -> Outcome {
    bench
        .apply(Actor::Client(A.to_string()), Command::Tools(command))
        .await
        .unwrap_or_else(|e| panic!("the client reports {e}"))
}

async fn job(bench: &Bench, session: &str, job_id: &str) -> bool {
    client(
        bench,
        ToolsCommand::Jobs(JobsCommand::Started {
            job_id: job_id.to_string(),
            session_id: session.to_string(),
            call_id: format!("call-{job_id}"),
            command: "cargo test --workspace".to_string(),
            resource: Some(RUST_TEST.to_string()),
            state: JobState::Queued,
            created_at: bench.now(),
        }),
    )
    .await;
    let acquired = client(
        bench,
        ToolsCommand::Resources(ResourcesCommand::Acquire {
            job_id: job_id.to_string(),
            session_id: session.to_string(),
            resource: RUST_TEST.to_string(),
        }),
    )
    .await;
    let Reply::Tools(ToolsReply::Resources(ResourcesReply::Acquired { granted, .. })) = acquired.reply else {
        panic!("not an acquire reply: {:?}", acquired.reply);
    };
    granted
}

async fn state(bench: &Bench, job_id: &str) -> (Value, Value) {
    let rows = bench
        .rows("SELECT state, started_at FROM background_jobs WHERE id = ?1", job_id)
        .await;
    (rows[0][0].clone(), rows[0][1].clone())
}

fn seats(notes: &[Note]) -> Vec<SeatNote> {
    notes
        .iter()
        .filter_map(|note| match note {
            Note::Seat(seat) => Some(seat.clone()),
            _ => None,
        })
        .collect()
}

fn kills(outcome: &Outcome) -> Vec<String> {
    outcome
        .effects
        .iter()
        .filter_map(|effect| match &effect.action {
            EffectAction::Tools(ToolsEffect::Jobs(JobsEffect::Kill { job_id, .. })) => {
                assert_eq!(effect.client, A, "a kill goes to the job's machine");
                Some(job_id.clone())
            }
            _ => None,
        })
        .collect()
}

fn cancelled(key: &str, session: &str, reason: &str) -> SeatNote {
    SeatNote::Cancelled {
        key: key.to_string(),
        client: A.to_string(),
        session_id: session.to_string(),
        reason: reason.to_string(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_7_workflow_terminate_dequeues_queued_jobs_kills_running_ones_and_leaves_the_seat_queue() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e03-7-terminate").await;
    bench.set_capacities(&[(CLAUDE, A, 1), (RUST_TEST, A, 1)]);
    let (workflow, node) = bench.chat_node("terminate").await;
    let chat = bench.live_session(Owner::User, A).await;

    assert!(job(&bench, &node, "j1").await, "the first job takes the only rust-test slot");
    assert!(!job(&bench, &node, "j2").await, "the second job waits for the slot");
    assert_eq!(state(&bench, "j2").await.0, json!("queued"));

    bench.say(&chat, "hold the only claude seat").await;
    let waiting = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: node.clone(),
                by: StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "go on" }),
            }),
        )
        .await
        .expect("the instruction is posted");
    assert!(
        seats(&notes(&waiting)).iter().any(|seat| matches!(seat, SeatNote::Queued { session_id, .. } if *session_id == node)),
        "the node waits for a seat: {:?}",
        notes(&waiting)
    );
    assert_eq!(bench.session(&node).await["status"], json!("queued"));

    let terminated = bench
        .orchestrate(
            Actor::Human,
            OrchestrationCommand::WorkflowTerminate {
                workflow_id: Some(workflow.clone()),
                goal_id: None,
                reason: "not needed any more".to_string(),
            },
        )
        .await
        .expect("a person terminates the workflow");
    let seats = seats(&notes(&terminated));
    assert!(seats.contains(&cancelled(RUST_TEST, &node, "terminate")), "j2 leaves the rust-test queue: {seats:?}");
    assert!(seats.contains(&cancelled(CLAUDE, &node, "terminate")), "the node leaves the claude seat queue: {seats:?}");
    assert!(
        !seats.iter().any(|seat| matches!(seat, SeatNote::Granted { .. })),
        "nothing is admitted while j1 still holds the slot: {seats:?}"
    );
    assert_eq!(kills(&terminated), ["j1", "j2"], "the running job is killed on its machine, the queued one never starts");
    assert_eq!(state(&bench, "j1").await.0, json!("running"), "j1 ends when its machine reports it");
    assert_eq!(state(&bench, "j2").await, (json!("killed"), Value::Null), "j2 never started");
    assert_ne!(bench.session(&node).await["status"], json!("queued"));
    let wakes = bench
        .rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", &node)
        .await;
    assert_eq!(wakes[0][0], json!(0), "a terminated session is not woken by its jobs");

    let ended = client(
        &bench,
        ToolsCommand::Jobs(JobsCommand::Ended {
            job_id: "j1".to_string(),
            state: JobState::Killed,
            exit_code: None,
            ended_at: bench.now(),
            notify: true,
            log_tail: "killed".to_string(),
        }),
    )
    .await;
    assert!(ended.effects.is_empty(), "no wake turn and nothing left to admit: {:?}", ended.effects);
    assert_eq!(state(&bench, "j1").await.0, json!("killed"));
    let wakes = bench
        .rows("SELECT COUNT(*) FROM session_inbox WHERE session_id = ?1", &node)
        .await;
    assert_eq!(wakes[0][0], json!(0), "the terminated session is still not woken");
}
