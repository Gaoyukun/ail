#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use ail_engine::{Clock, SystemClock};
use ail_store::{HotDb, LogKind, PointEventRow, ShardScope, SpanRow, Store, StoreConfig, StoreError};
use ail_telemetry::{Now, window_stages};

pub fn open_store(root: &Path, instance: &str) -> Store {
    Store::open(StoreConfig::new(root.join("data"), instance)).expect("open the store")
}

pub fn system_now() -> Now {
    Arc::new(|| SystemClock.now_ms())
}

pub fn now_of(clock: Arc<dyn Clock>) -> Now {
    Arc::new(move || clock.now_ms())
}

pub async fn seed_sessions(store: &Store, sessions: &[&str]) {
    let sessions: Vec<String> = sessions.iter().map(|id| id.to_string()).collect();
    store
        .write(HotDb::Desk, move |tx| {
            tx.execute(
                "INSERT OR IGNORE INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
                 VALUES ('c1', 'fp-c1', 0, 'online', 'linux', 'x86_64', 'test', '[]', 0, 0)",
                [],
            )?;
            for id in &sessions {
                tx.execute(
                    "INSERT INTO sessions (id, owner, role, permissions, harness, client, machine_set, interactive, cwd, \
                     status, schedulable, process_alive, created_at) \
                     VALUES (?1, 'user', 'user', '[]', 'claude', 'c1', '[]', 1, '.', 'ready', 0, 0, 0)",
                    [id.as_str()],
                )?;
            }
            Ok::<_, StoreError>(())
        })
        .await
        .expect("seed the sessions");
}

pub async fn seed_goal(store: &Store, goal: &str, workflows: &[&str]) {
    let goal = goal.to_string();
    let workflows: Vec<String> = workflows.iter().map(|id| id.to_string()).collect();
    store
        .write(HotDb::Desk, move |tx| {
            tx.execute(
                "INSERT INTO goals (id, kind, title, state, created_at) VALUES (?1, 'Epic', ?1, 'running', 0)",
                [goal.as_str()],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO projects (name, kind, client, default_branch, registered_at) \
                 VALUES ('p1', 'repo', 'c1', 'main', 0)",
                [],
            )?;
            for workflow in &workflows {
                tx.execute(
                    "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, \
                     budget_exempt, title, request, state, created_at) \
                     VALUES (?1, ?2, 'p1', 'worker', 'execute', 'execute', 'execute', 'none', 1, ?1, ?1, 'running', 0)",
                    [workflow.as_str(), goal.as_str()],
                )?;
            }
            Ok::<_, StoreError>(())
        })
        .await
        .expect("seed the goal and its workflows");
}

pub async fn raw_rows(store: &Store, from_ms: i64, to_ms: i64) -> Vec<(i64, SpanRow)> {
    store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms, to_ms }, |shards| {
            let mut rows = Vec::new();
            for shard in shards {
                let mut statement = shard.conn.prepare(
                    "SELECT session_id, seq, goal_id, workflow_id, turn_id, turn_seq, batch_id, call_id, kind, name,
                            precision, started_at_ms, duration_ms, ended_at_ms, outcome, is_postmortem,
                            input_tokens, cache_read_tokens, cache_write_tokens, output_tokens, reasoning_tokens,
                            ttft_ms, cost_microusd
                     FROM spans ORDER BY session_id, seq",
                )?;
                let found = statement.query_map([], |row| {
                    Ok(SpanRow {
                        session_id: row.get(0)?,
                        seq: row.get(1)?,
                        goal_id: row.get(2)?,
                        workflow_id: row.get(3)?,
                        turn_id: row.get(4)?,
                        turn_seq: row.get(5)?,
                        batch_id: row.get(6)?,
                        call_id: row.get(7)?,
                        kind: row.get(8)?,
                        name: row.get(9)?,
                        precision: row.get(10)?,
                        started_at_ms: row.get(11)?,
                        duration_ms: row.get(12)?,
                        ended_at_ms: row.get(13)?,
                        outcome: row.get(14)?,
                        is_postmortem: row.get(15)?,
                        input_tokens: row.get(16)?,
                        cache_read_tokens: row.get(17)?,
                        cache_write_tokens: row.get(18)?,
                        output_tokens: row.get(19)?,
                        reasoning_tokens: row.get(20)?,
                        ttft_ms: row.get(21)?,
                        cost_microusd: row.get(22)?,
                    })
                })?;
                for row in found {
                    rows.push((shard.seq, row?));
                }
            }
            Ok::<_, StoreError>(rows)
        })
        .await
        .expect("read the raw telemetry rows")
}

pub async fn points(store: &Store, from_ms: i64, to_ms: i64) -> Vec<PointEventRow> {
    store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms, to_ms }, |shards| {
            let mut points = Vec::new();
            for shard in shards {
                let mut statement = shard
                    .conn
                    .prepare("SELECT at_ms, kind, goal_id, workflow_id, session_id, detail FROM point_events ORDER BY id")?;
                let found = statement.query_map([], |row| {
                    Ok(PointEventRow {
                        at_ms: row.get(0)?,
                        kind: row.get(1)?,
                        goal_id: row.get(2)?,
                        workflow_id: row.get(3)?,
                        session_id: row.get(4)?,
                        detail: row.get(5)?,
                    })
                })?;
                for point in found {
                    points.push(point?);
                }
            }
            Ok::<_, StoreError>(points)
        })
        .await
        .expect("read the point events")
}

pub async fn stages(store: &Store, from_ms: i64, to_ms: i64) -> Vec<SpanRow> {
    store
        .read_log(LogKind::Telemetry, ShardScope::Window { from_ms, to_ms }, move |shards| {
            let mut stages = Vec::new();
            for shard in shards {
                stages.extend(window_stages(shard.conn, from_ms, to_ms)?);
            }
            Ok::<_, StoreError>(stages)
        })
        .await
        .expect("read the logical stages")
}
