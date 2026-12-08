mod support;

use std::sync::Arc;
use std::time::Instant;

use ail_store::{LogKind, PointEventRow, ReadConn, ShardScope, SpanRow, StoreError, TelemetryBatch};
use ail_telemetry::{
    BUCKET_DEFAULT_MS, BUCKET_MIN_MS, BUCKETS_MAX, GOAL_PANEL_SQL, INVALID_ARGUMENT, PANEL_SQL, Panel, PanelQuery,
    PointKind, SEGMENT_MAX_MS, ShardSink, SpanClass, SpanKind, SpanSink, Telemetry, WATERFALL_BARS_MAX, Window,
};
use ail_testkit::temp_dir;
use rusqlite::params;

use support::{open_store, seed_sessions, system_now};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const T0: i64 = 1_767_225_600_000;
const ROTATE_AT: i64 = T0 + 15 * DAY;
const END: i64 = T0 + 30 * DAY;
const SPANS: usize = 1_000_000;
const SESSIONS: u64 = 600;
const BATCH: usize = 5_000;
const POINTS_PER_BATCH: usize = 50;
const RUNS: i64 = 40;
const P99_MAX_MS: f64 = 1_000.0;
const BIG_GOAL: &str = "g_00";

struct Case {
    name: &'static str,
    first_ms: i64,
    shift_ms: i64,
    bucket_ms: i64,
    whole: bool,
}

const CASES: [Case; 4] = [
    Case {
        name: "early, 1 min buckets",
        first_ms: T0 + DAY,
        shift_ms: MINUTE,
        bucket_ms: MINUTE,
        whole: false,
    },
    Case {
        name: "across the rotation, 1 min buckets",
        first_ms: ROTATE_AT - 16 * HOUR,
        shift_ms: MINUTE,
        bucket_ms: MINUTE,
        whole: false,
    },
    Case {
        name: "5 min buckets",
        first_ms: T0 + 3 * DAY,
        shift_ms: 5 * MINUTE,
        bucket_ms: 5 * MINUTE,
        whole: false,
    },
    Case {
        name: "whole month, 22 min buckets",
        first_ms: T0 - 13 * HOUR,
        shift_ms: 10 * MINUTE,
        bucket_ms: 22 * MINUTE,
        whole: true,
    },
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn between(&mut self, low: i64, high: i64) -> i64 {
        low + self.below((high - low) as u64) as i64
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

#[derive(Default)]
struct Tally {
    spans: usize,
    kinds: [usize; 13],
    zero_ms: usize,
    multi_day: usize,
    effort_ms: i64,
    tokens: [i64; 4],
}

impl Tally {
    fn add(&mut self, row: &SpanRow) {
        let kind = SpanKind::parse(&row.kind).expect("a generated kind");
        self.spans += 1;
        self.kinds[kind as usize] += 1;
        self.zero_ms += usize::from(row.duration_ms == 0);
        self.multi_day += usize::from(row.duration_ms > DAY);
        if row.is_postmortem {
            return;
        }
        self.effort_ms += row.duration_ms;
        let usage = [row.input_tokens, row.cache_read_tokens, row.cache_write_tokens, row.output_tokens];
        for (sum, value) in self.tokens.iter_mut().zip(usage) {
            *sum += value.unwrap_or(0);
        }
    }

    fn check(&self, panel: &Panel, what: &str) {
        let effort: i64 = panel.buckets.iter().flat_map(|bucket| bucket.effort.kinds.values()).sum();
        assert_eq!(effort, self.effort_ms, "{what}: every non-postmortem stage falls in the whole-month window");
        let tokens = panel.buckets.iter().fold([0_i64; 4], |mut sum, bucket| {
            let usage = [bucket.tokens.input, bucket.tokens.cache_read, bucket.tokens.cache_write, bucket.tokens.output];
            for (total, value) in sum.iter_mut().zip(usage) {
                *total += value;
            }
            sum
        });
        assert_eq!(tokens, self.tokens, "{what}: the whole-month tokens add up");
    }
}

fn long_wait(rng: &mut Rng, short_percent: u64, shortest: i64, days: i64) -> i64 {
    if rng.chance(short_percent) {
        rng.between(shortest, 30 * MINUTE)
    } else if rng.chance(short_percent) {
        rng.between(30 * MINUTE, 12 * HOUR)
    } else {
        rng.between(DAY, days * DAY)
    }
}

fn shape(rng: &mut Rng) -> (SpanKind, i64) {
    match rng.below(1_000) {
        0..410 => {
            let duration = match rng.below(100) {
                0 => 0,
                1..96 => rng.between(5, 8_000),
                _ => rng.between(8_000, MINUTE),
            };
            (SpanKind::ToolCall, duration)
        }
        410..660 => {
            let duration = match rng.below(200) {
                0 => 0,
                1..198 => rng.between(400, 90_000),
                _ => rng.between(90_000, 75 * MINUTE),
            };
            (SpanKind::LlmCall, duration)
        }
        660..760 => {
            let duration = match rng.below(200) {
                0 => 0,
                1..199 => rng.between(10, 45_000),
                _ => rng.between(10 * MINUTE, 90 * MINUTE),
            };
            (SpanKind::ScriptExec, duration)
        }
        760..810 if rng.chance(95) => (SpanKind::ResourceQueue, rng.between(50, 3 * MINUTE)),
        760..810 => (SpanKind::ResourceQueue, rng.between(3 * MINUTE, 25 * MINUTE)),
        810..840 => {
            let duration = match rng.below(100) {
                0..92 => rng.between(30_000, 25 * MINUTE),
                92..98 => rng.between(25 * MINUTE, 2 * HOUR),
                _ => rng.between(2 * HOUR, 12 * HOUR),
            };
            (SpanKind::BackgroundJob, duration)
        }
        840..880 => (SpanKind::EventDebounce, rng.between(200, 30_000)),
        880..900 => (SpanKind::HarnessBoot, rng.between(150, 18_000)),
        900..915 => (SpanKind::Closing, rng.between(100, MINUTE)),
        915..940 if rng.chance(88) => (SpanKind::WakeWait, rng.between(MINUTE, 30 * MINUTE)),
        915..940 => (SpanKind::WakeWait, rng.between(HOUR, 6 * HOUR)),
        940..960 if rng.chance(92) => (SpanKind::SubSessionWait, rng.between(10_000, 20 * MINUTE)),
        940..960 => (SpanKind::SubSessionWait, rng.between(20 * MINUTE, 3 * HOUR)),
        960..975 => (SpanKind::ChildWorkflowWait, long_wait(rng, 85, 2 * MINUTE, 5)),
        975..990 => (SpanKind::HumanWait, long_wait(rng, 80, 2 * MINUTE, 7)),
        _ => (SpanKind::BlockedWait, long_wait(rng, 82, 5 * MINUTE, 4)),
    }
}

fn goal(rng: &mut Rng, at_ms: i64) -> Option<u64> {
    let day = ((at_ms - T0) / DAY).clamp(0, 29) as u64;
    match rng.below(1_000) {
        0..50 => None,
        50..150 => Some(0),
        150..400 => Some(1 + rng.below(9)),
        400..800 => Some(10 + day),
        _ => Some(40 + (day * 2 + rng.below(2)) % 20),
    }
}

fn span(rng: &mut Rng, index: usize, ended_at_ms: i64) -> SpanRow {
    let (kind, duration) = shape(rng);
    let started_at_ms = (ended_at_ms - duration).max(T0);
    let goal = goal(rng, ended_at_ms);
    let session = match goal {
        Some(0) => 60 + rng.below(60),
        Some(_) => 120 + rng.below(SESSIONS - 120),
        None => rng.below(60),
    };
    let active = kind.class() == SpanClass::ActiveCompute;
    let llm = kind == SpanKind::LlmCall;
    let precision = if matches!(kind, SpanKind::ToolCall | SpanKind::LlmCall) && rng.chance(50) {
        "acp_event"
    } else {
        "exact"
    };
    let mut row = SpanRow {
        session_id: format!("s_{session:03}"),
        goal_id: goal.map(|goal| format!("g_{goal:02}")),
        workflow_id: goal.map(|goal| format!("w_{goal:02}_{}", session % 4)),
        turn_id: active.then(|| format!("t_{session:03}-{}", index % 400)),
        turn_seq: active.then_some((index % 400) as i64 + 1),
        call_id: matches!(kind, SpanKind::ToolCall | SpanKind::BackgroundJob | SpanKind::ResourceQueue)
            .then(|| format!("c_{index:07}")),
        kind: kind.name().to_string(),
        name: Some(format!("{}_{}", kind.name(), index % 16)),
        precision: precision.to_string(),
        started_at_ms,
        duration_ms: ended_at_ms - started_at_ms,
        ended_at_ms,
        outcome: if rng.chance(95) { "ok" } else { "error" }.to_string(),
        is_postmortem: llm && rng.chance(5),
        ..SpanRow::default()
    };
    if llm {
        let output = rng.between(10, 4_000);
        row.input_tokens = Some(rng.between(100, 12_000));
        row.cache_read_tokens = Some(rng.between(0, 60_000));
        row.cache_write_tokens = Some(rng.between(0, 8_000));
        row.output_tokens = Some(output);
        row.reasoning_tokens = rng.chance(40).then(|| rng.between(0, output + 1));
        row.ttft_ms = Some(rng.between(0, row.duration_ms.min(5_000) + 1));
        row.cost_microusd = Some(rng.between(100, 40_000));
    }
    row
}

fn point(rng: &mut Rng, index: usize, from_ms: i64, to_ms: i64) -> PointEventRow {
    let at_ms = rng.between(from_ms, to_ms + 1);
    let goal = goal(rng, at_ms);
    PointEventRow {
        at_ms,
        kind: PointKind::ALL[index % PointKind::ALL.len()].name().to_string(),
        goal_id: goal.map(|goal| format!("g_{goal:02}")),
        workflow_id: None,
        session_id: Some(format!("s_{:03}", rng.below(SESSIONS))),
        detail: None,
    }
}

async fn write_sample(store: &ail_store::Store, sink: &ShardSink) -> (Tally, Tally) {
    let mut rng = Rng(0x2612_0513_3301_B7F3);
    let mut all = Tally::default();
    let mut big = Tally::default();
    let half = SPANS / 2;
    let mut index = 0;
    for (low, high) in [(T0, ROTATE_AT), (ROTATE_AT, END)] {
        if low == ROTATE_AT {
            store.rotate(LogKind::Telemetry).await.expect("rotate on day 15");
        }
        let step = (high - low) / half as i64;
        for first in (0..half).step_by(BATCH) {
            let mut spans = Vec::with_capacity(BATCH);
            for offset in first..first + BATCH {
                let ended_at_ms = low + offset as i64 * step + rng.between(0, step);
                let row = span(&mut rng, index, ended_at_ms);
                index += 1;
                all.add(&row);
                if row.goal_id.as_deref() == Some(BIG_GOAL) {
                    big.add(&row);
                }
                spans.push(row);
            }
            let (from_ms, to_ms) = (spans[0].ended_at_ms, spans[BATCH - 1].ended_at_ms);
            let points = (0..POINTS_PER_BATCH).map(|n| point(&mut rng, n, from_ms, to_ms)).collect();
            sink.write(TelemetryBatch { spans, points }).await.expect("write a batch of the sample");
        }
    }
    (all, big)
}

fn explain<P: rusqlite::Params>(conn: &ReadConn<'_>, sql: &str, params: P) -> Result<Vec<String>, StoreError> {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let details = statement.query_map(params, |row| row.get::<_, String>(3))?;
    Ok(details.collect::<Result<Vec<_>, _>>()?)
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    sorted[rank.max(1) - 1]
}

#[tokio::test(flavor = "multi_thread")]
async fn db_4_two_thousand_bucket_panels_over_a_month_of_two_shards_stay_under_a_second() {
    let root = temp_dir();
    let store = open_store(root.path(), "dev-tel-slice-scale");
    let sessions: Vec<String> = (0..SESSIONS).map(|session| format!("s_{session:03}")).collect();
    seed_sessions(&store, &sessions.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let sink = Arc::new(ShardSink::new(store.clone()));
    let telemetry = Telemetry::new(sink.clone(), store.readonly(), system_now());
    let reader = telemetry.reader();

    let written = Instant::now();
    let (all, big) = write_sample(&store, &sink).await;
    let sample_s = written.elapsed().as_secs_f64();

    let archive: Vec<String> = std::fs::read_dir(store.data_dir().join("archive"))
        .expect("the archive directory")
        .map(|entry| entry.expect("an archive entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("telemetry-") && name.ends_with(".db"))
        .collect();
    assert_eq!(archive.len(), 1, "the first shard is sealed in archive/: {archive:?}");
    let shard_rows = store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms: T0 - DAY, to_ms: END + DAY }, |shards| {
            let mut rows = Vec::new();
            for shard in shards {
                rows.push(shard.conn.query_row("SELECT count(*) FROM spans", [], |row| row.get::<_, i64>(0))?);
            }
            Ok::<_, StoreError>(rows)
        })
        .await
        .expect("count the rows of both shards");
    assert_eq!(shard_rows.len(), 2, "one sealed and one active shard");
    assert_eq!(all.spans, SPANS);
    assert!(all.kinds.iter().all(|count| *count > 0), "all 13 kinds: {:?}", all.kinds);
    assert!(all.zero_ms > 0 && all.multi_day > 0, "0 ms calls and multi-day waits");
    assert!((90_000..=110_000).contains(&big.spans), "the biggest goal has about 100,000 stages, not {}", big.spans);
    println!(
        "db_4 sample: {} logical spans, {} rows ({:?} per shard), {} sessions, 60 goals ({BIG_GOAL}: {} spans), \
         {} zero-ms, {} longer than a day; written in {sample_s:.1} s",
        all.spans,
        shard_rows.iter().sum::<i64>(),
        shard_rows,
        SESSIONS,
        big.spans,
        all.zero_ms,
        all.multi_day,
    );

    let mut report = Vec::new();
    for goal in [None, Some(BIG_GOAL)] {
        let scope = goal.unwrap_or("global");
        let tally = if goal.is_some() { &big } else { &all };
        for case in &CASES {
            let mut millis = Vec::new();
            let mut failures = Vec::new();
            for run in 0..RUNS {
                let from_ms = case.first_ms + run * case.shift_ms;
                let window = Window::new(from_ms, from_ms + BUCKETS_MAX as i64 * case.bucket_ms).expect("a window");
                let query = PanelQuery::new(window, case.bucket_ms, goal.map(str::to_string), false).expect("a query");
                let started = Instant::now();
                let result = reader.panel(query).await;
                let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
                match result {
                    Ok(panel) => {
                        millis.push(elapsed_ms);
                        assert_eq!(panel.buckets.len() as u64, BUCKETS_MAX);
                        if case.whole {
                            tally.check(&panel, &format!("{scope}, {}", case.name));
                        }
                    }
                    Err(err) => failures.push(format!("run {run}: {err}")),
                }
            }
            millis.sort_by(f64::total_cmp);
            let (p50, p99) = if millis.is_empty() {
                (f64::NAN, f64::NAN)
            } else {
                (percentile(&millis, 0.50), percentile(&millis, 0.99))
            };
            println!(
                "db_4 {scope:>6} | {:<36} | p50 {p50:>7.1} ms | p99 {p99:>7.1} ms | {} runs | {} failed",
                case.name,
                millis.len(),
                failures.len()
            );
            report.push((scope, case.name, p99, failures));
        }
    }

    let waterfall_started = Instant::now();
    let waterfall = reader.goal_waterfall(BIG_GOAL).await.expect("the biggest goal's waterfall");
    let waterfall_ms = waterfall_started.elapsed().as_secs_f64() * 1_000.0;
    let bars: usize = waterfall.sessions.iter().map(|session| session.bars.len()).sum();
    println!("db_4 waterfall of {BIG_GOAL}: {} sessions, {bars} bars, truncated {}, {waterfall_ms:.1} ms", waterfall.sessions.len(), waterfall.truncated);
    assert_eq!((bars, waterfall.truncated), (WATERFALL_BARS_MAX, true));

    let upper = END + DAY + SEGMENT_MAX_MS;
    let plans = store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms: T0 - DAY, to_ms: END + DAY }, move |shards| {
            let mut plans = Vec::new();
            for shard in shards {
                let global = explain(shard.conn, PANEL_SQL, params![T0 - DAY, upper, END + DAY, 0])?;
                let goal = explain(shard.conn, GOAL_PANEL_SQL, params![T0 - DAY, upper, END + DAY, 0, BIG_GOAL])?;
                plans.push((shard.seq, global, goal));
            }
            Ok::<_, StoreError>(plans)
        })
        .await
        .expect("explain the panel queries on both shards");
    assert_eq!(plans.len(), 2);
    for (shard, global, goal) in &plans {
        println!("db_4 plan, shard {shard}: global {global:?}; goal {goal:?}");
        assert_eq!(global, &["SEARCH spans USING COVERING INDEX spans_window (ended_at_ms>? AND ended_at_ms<?)"]);
        assert_eq!(goal, &["SEARCH spans USING INDEX spans_goal_window (goal_id=? AND ended_at_ms>? AND ended_at_ms<?)"]);
    }

    for (scope, name, p99, failures) in &report {
        assert!(failures.is_empty(), "{scope}, {name}: {failures:?}");
        assert!(*p99 <= P99_MAX_MS, "{scope}, {name}: p99 {p99:.1} ms is over {P99_MAX_MS} ms");
    }
}

#[test]
fn db_4_panel_refuses_more_than_2000_buckets_or_buckets_under_a_minute() {
    let window = |len_ms: i64| Window::new(T0, T0 + len_ms).expect("a window");
    let widest = PanelQuery::new(window(BUCKETS_MAX as i64 * BUCKET_MIN_MS), BUCKET_MIN_MS, None, false)
        .expect("2,000 one-minute buckets");
    assert_eq!(widest.buckets(), BUCKETS_MAX);
    let refused = [
        ("2,001 one-minute buckets", BUCKETS_MAX as i64 * BUCKET_MIN_MS + 1, BUCKET_MIN_MS),
        ("2,001 default buckets", BUCKETS_MAX as i64 * BUCKET_DEFAULT_MS + 1, BUCKET_DEFAULT_MS),
        ("a bucket under a minute", 10 * BUCKET_MIN_MS, BUCKET_MIN_MS - 1),
    ];
    for (what, len_ms, bucket_ms) in refused {
        let err = PanelQuery::new(window(len_ms), bucket_ms, None, false).expect_err(what);
        assert_eq!(err.code(), INVALID_ARGUMENT, "{what}: {err}");
    }
}
