mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use ail_store::SpanRow;
use ail_telemetry::{Panel, PanelQuery, ShardSink, SpanKind, Telemetry, Tokens, WaterfallBar, Window};
use ail_testkit::{ManualClock, temp_dir};

use support::{now_of, open_store, seed_sessions};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const BUCKET: i64 = 30 * MINUTE;
const A: i64 = 1_767_225_600_000;
const GOAL: &str = "g_postmortem";
const WORKFLOW: &str = "w_postmortem";
const SESSION: &str = "s_postmortem";

fn turn_spans(seq: i64, postmortem: bool, start_ms: i64) -> Vec<SpanRow> {
    let stage = |kind: &str, call: Option<String>, from: i64, to: i64| SpanRow {
        session_id: SESSION.to_string(),
        goal_id: Some(GOAL.to_string()),
        workflow_id: Some(WORKFLOW.to_string()),
        turn_id: Some(format!("t_{SESSION}-{seq}")),
        turn_seq: Some(seq),
        name: Some(call.as_ref().map_or("claude".to_string(), |id| format!("tool-{id}"))),
        call_id: call,
        kind: kind.to_string(),
        precision: "acp_event".to_string(),
        started_at_ms: start_ms + from * MINUTE,
        duration_ms: (to - from) * MINUTE,
        ended_at_ms: start_ms + to * MINUTE,
        outcome: "ok".to_string(),
        is_postmortem: postmortem,
        ..SpanRow::default()
    };
    vec![
        SpanRow {
            input_tokens: Some(1_000 * seq),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            output_tokens: Some(100 * seq),
            cost_microusd: Some(10 * seq),
            ..stage("llm_call", None, 0, 5)
        },
        stage("tool_call", Some(format!("call-{seq}-1")), 5, 10),
        stage("llm_call", None, 10, 15),
        stage("tool_call", Some(format!("call-{seq}-2")), 15, 25),
        stage("llm_call", None, 25, 30),
    ]
}

async fn panel(telemetry: &Telemetry, goal: Option<&str>, postmortem: bool) -> Panel {
    let window = Window::new(A, A + 2 * HOUR).expect("a window");
    let query = PanelQuery::new(window, BUCKET, goal.map(str::to_string), postmortem).expect("a panel query");
    telemetry.reader().panel(query).await.expect("the panel")
}

fn kinds(panel: &Panel) -> Vec<BTreeMap<SpanKind, i64>> {
    panel.buckets.iter().map(|bucket| bucket.effort.kinds.clone()).collect()
}

fn tokens(panel: &Panel) -> Vec<Tokens> {
    panel.buckets.iter().map(|bucket| bucket.tokens.clone()).collect()
}

fn bar(kind: SpanKind, from: i64, to: i64) -> WaterfallBar {
    WaterfallBar {
        kind,
        started_at_ms: A + from * MINUTE,
        ended_at_ms: A + to * MINUTE,
        inflight: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_3_landed_postmortem_turn_stays_out_of_the_default_panel_and_the_goal_waterfall() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-postmortem-spans");
    seed_sessions(&store, &[SESSION]).await;
    let clock = Arc::new(ManualClock::new(A + 2 * HOUR));
    let telemetry = Telemetry::new(Arc::new(ShardSink::new(store.clone())), store.readonly(), now_of(clock));
    telemetry
        .record(turn_spans(1, false, A), Vec::new())
        .await
        .expect("record the work turn");
    telemetry
        .record(turn_spans(2, true, A + HOUR), Vec::new())
        .await
        .expect("record the postmortem turn of the same session");

    let turn = BTreeMap::from([(SpanKind::LlmCall, 15 * MINUTE), (SpanKind::ToolCall, 15 * MINUTE)]);
    let none = BTreeMap::new();
    let work = Tokens {
        input: 1_000,
        cache_read: 0,
        cache_write: 0,
        output: 100,
        reasoning: None,
        cost_microusd: Some(10),
    };
    let chat = Tokens {
        input: 2_000,
        output: 200,
        cost_microusd: Some(20),
        ..work.clone()
    };
    for goal in [Some(GOAL), None] {
        let default = panel(&telemetry, goal, false).await;
        assert!(!default.include_postmortem);
        assert_eq!(
            kinds(&default),
            [turn.clone(), none.clone(), none.clone(), none.clone()],
            "goal {goal:?}: the panel leaves the postmortem turn out by default"
        );
        assert_eq!(tokens(&default), [work.clone(), Tokens::default(), Tokens::default(), Tokens::default()]);

        let with_postmortem = panel(&telemetry, goal, true).await;
        assert!(with_postmortem.include_postmortem);
        assert_eq!(
            kinds(&with_postmortem),
            [turn.clone(), none.clone(), turn.clone(), none.clone()],
            "goal {goal:?}: include_postmortem counts it"
        );
        assert_eq!(tokens(&with_postmortem), [work.clone(), Tokens::default(), chat.clone(), Tokens::default()]);
    }

    let shown = telemetry.reader().goal_waterfall(GOAL).await.expect("the goal waterfall");
    let [lane] = shown.sessions.as_slice() else {
        panic!("one lane for the one session: {shown:?}");
    };
    assert_eq!(lane.session_id, SESSION);
    assert_eq!(lane.effort.kinds, turn, "the lane's effort is the work turn alone");
    assert_eq!(
        lane.bars,
        [
            bar(SpanKind::LlmCall, 0, 5),
            bar(SpanKind::ToolCall, 5, 10),
            bar(SpanKind::LlmCall, 10, 15),
            bar(SpanKind::ToolCall, 15, 25),
            bar(SpanKind::LlmCall, 25, 30),
        ],
        "the goal waterfall shows no bar of the postmortem turn"
    );
}
