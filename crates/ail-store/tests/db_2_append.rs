mod support;

use std::collections::BTreeMap;

use ail_store::{
    ChatBlockRow, LogBatch, LogKind, PointEventRow, ShardScope, SpanRow, Store, StoreError,
    TelemetryBatch, TranscriptBatch, TurnRawRow, content_hash, read_blob,
};
use ail_testkit::temp_dir;
use rusqlite::params;

use support::{expected_text, open_shard_file, open_store, shard_rows};

fn block(seq: i64, content: &[u8]) -> ChatBlockRow {
    ChatBlockRow {
        session_id: "s_1".to_string(),
        seq,
        turn_id: "t_1".to_string(),
        context_epoch: 0,
        kind: "assistant_message".to_string(),
        origin_kind: None,
        summary: format!("block {seq}"),
        content: content.to_vec(),
        at: 1_000 + seq,
    }
}

const TURNS: i64 = 5;
const TURN_BLOCKS: i64 = 4;
const TOTAL_BLOCKS: i64 = TURNS * TURN_BLOCKS;
const PAGE: i64 = 3;
const SESSIONS: [&str; 2] = ["s_1", "s_2"];
const FORWARD: &str = "SELECT c.seq, b.data FROM chat_blocks c JOIN blobs b ON b.hash = c.content_hash
      WHERE c.session_id = ?1 AND c.seq > ?2 ORDER BY c.seq LIMIT ?3";
const BACKWARD: &str = "SELECT c.seq, b.data FROM chat_blocks c JOIN blobs b ON b.hash = c.content_hash
      WHERE c.session_id = ?1 AND c.seq < ?2 ORDER BY c.seq DESC LIMIT ?3";

#[derive(Debug, Clone, Copy)]
enum Cursor {
    After(i64),
    Before(i64),
}

fn turn(session: &str, index: i64) -> LogBatch {
    let first = index * TURN_BLOCKS + 1;
    LogBatch::Transcripts(TranscriptBatch {
        chat_blocks: (first..first + TURN_BLOCKS)
            .map(|seq| support::block(session, seq, &format!("t_{index}")))
            .collect(),
        ..TranscriptBatch::default()
    })
}

async fn page(store: &Store, session: &str, cursor: Cursor, limit: i64) -> Vec<(i64, String)> {
    let wanted = session.to_string();
    store
        .read_log(
            LogKind::Transcripts,
            ShardScope::Session(wanted.clone()),
            move |shards| -> Result<Vec<(i64, String)>, StoreError> {
                let session = wanted;
                let (sql, bound) = match cursor {
                    Cursor::After(seq) => (FORWARD, seq),
                    Cursor::Before(seq) => (BACKWARD, seq),
                };
                let mut rows: Vec<(i64, String)> = Vec::new();
                for shard in shards {
                    let mut stmt = shard.conn.prepare(sql)?;
                    let found = stmt.query_map(params![session, bound, limit], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            String::from_utf8(row.get::<_, Vec<u8>>(1)?)
                                .expect("block content is UTF-8"),
                        ))
                    })?;
                    rows.extend(found.collect::<Result<Vec<_>, _>>()?);
                }
                rows.sort_by_key(|(seq, _)| *seq);
                if matches!(cursor, Cursor::Before(_)) {
                    rows.reverse();
                }
                rows.truncate(usize::try_from(limit).expect("a page limit"));
                Ok(rows)
            },
        )
        .await
        .unwrap_or_else(|e| panic!("page {session} from {cursor:?}: {e}"))
}

fn checked(session: &str, rows: &[(i64, String)], wanted: Vec<i64>) {
    let seqs: Vec<i64> = rows.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(seqs, wanted, "{session} pages without gaps or repeats");
    for (seq, text) in rows {
        assert_eq!(
            text,
            &expected_text(LogKind::Transcripts, session, *seq),
            "content of {session} block {seq}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_2_turns_page_by_session_across_rotations() {
    let root = temp_dir();
    let data = root.path().join("data");
    let store = open_store(&data, "dev-db2-paging");
    for index in 0..TURNS {
        for session in SESSIONS {
            store
                .append(LogKind::Transcripts, turn(session, index))
                .await
                .unwrap_or_else(|e| panic!("append turn {index} of {session}: {e}"));
        }
        if index == 1 || index == 3 {
            store
                .rotate(LogKind::Transcripts)
                .await
                .unwrap_or_else(|e| panic!("rotate after turn {index}: {e}"));
        }
    }

    let shards = shard_rows(&data);
    let transcripts: Vec<_> = shards.iter().filter(|row| row.log == "transcripts").collect();
    assert_eq!(
        transcripts.len(),
        3,
        "two rotations left two sealed shards and one active: {transcripts:?}"
    );
    let mut turns: BTreeMap<(String, String), (String, i64)> = BTreeMap::new();
    for shard in &transcripts {
        let conn = open_shard_file(&data.join(&shard.path));
        let mut stmt = conn
            .prepare("SELECT session_id, turn_id, count(*) FROM chat_blocks GROUP BY session_id, turn_id")
            .expect("group the blocks by turn");
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .expect("read the turn groups");
        for row in rows {
            let (session, turn_id, blocks) = row.expect("a turn group");
            let seen = turns.insert((session.clone(), turn_id.clone()), (shard.path.clone(), blocks));
            assert_eq!(
                seen, None,
                "turn {turn_id} of {session} lives in one shard, not also in {seen:?}"
            );
            assert_eq!(
                blocks, TURN_BLOCKS,
                "turn {turn_id} of {session} kept all its blocks in {}",
                shard.path
            );
        }
    }
    assert_eq!(
        turns.len(),
        usize::try_from(TURNS).expect("turn count") * SESSIONS.len(),
        "every turn is accounted for: {turns:?}"
    );

    for session in SESSIONS {
        let mut forward: Vec<(i64, String)> = Vec::new();
        loop {
            let cursor = Cursor::After(forward.last().map_or(0, |(seq, _)| *seq));
            let next = page(&store, session, cursor, PAGE).await;
            if next.is_empty() {
                break;
            }
            assert!(
                i64::try_from(next.len()).expect("page size") <= PAGE,
                "a page never exceeds the limit"
            );
            forward.extend(next);
        }
        checked(session, &forward, (1..=TOTAL_BLOCKS).collect());

        let mut backward: Vec<(i64, String)> = Vec::new();
        loop {
            let cursor = Cursor::Before(
                backward
                    .last()
                    .map_or(TOTAL_BLOCKS + 1, |(seq, _)| *seq),
            );
            let next = page(&store, session, cursor, PAGE).await;
            if next.is_empty() {
                break;
            }
            backward.extend(next);
        }
        backward.reverse();
        checked(session, &backward, (1..=TOTAL_BLOCKS).collect());

        let mixed = page(&store, session, Cursor::After(TURN_BLOCKS), PAGE).await;
        checked(
            session,
            &mixed,
            (TURN_BLOCKS + 1..=TURN_BLOCKS + PAGE).collect(),
        );
        let back = page(&store, session, Cursor::Before(TURN_BLOCKS + 1), PAGE).await;
        let mut back_seqs: Vec<(i64, String)> = back;
        back_seqs.reverse();
        checked(
            session,
            &back_seqs,
            (TURN_BLOCKS + 1 - PAGE..=TURN_BLOCKS).collect(),
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn db_2_turn_appends_in_one_batch_with_content_addressed_blobs() {
    let root = temp_dir();
    let store = open_store(&root.path().join("data"), "dev-db2-append");
    let small = b"hello".to_vec();
    let large = "the quick brown fox jumps over the lazy dog. "
        .repeat(400)
        .into_bytes();
    let turn = TranscriptBatch {
        chat_blocks: vec![block(1, &small), block(2, &small), block(3, &large)],
        turn_raw: vec![TurnRawRow {
            session_id: "s_1".to_string(),
            turn_id: "t_1".to_string(),
            raw: large.clone(),
            at: 1_010,
        }],
        epoch_snapshots: Vec::new(),
    };
    store
        .append(LogKind::Transcripts, LogBatch::Transcripts(turn))
        .await
        .expect("append one turn");

    let rejected = store
        .append(
            LogKind::Transcripts,
            LogBatch::Transcripts(TranscriptBatch {
                chat_blocks: vec![block(4, b"fresh"), block(3, b"duplicate seq")],
                ..TranscriptBatch::default()
            }),
        )
        .await
        .expect_err("a batch with a duplicate block is rejected whole");
    assert_eq!(rejected.code(), "CONSTRAINT", "{rejected}");
    assert!(
        !store.telemetry_degraded(),
        "constraint rejections are not I/O degradation"
    );

    let (small_hash, large_hash) = (content_hash(&small), content_hash(&large));
    let (blocks, blobs, large_codec, small_back, large_back) = store
        .read_log(
            LogKind::Transcripts,
            ShardScope::Session("s_1".to_string()),
            move |shards| -> Result<_, StoreError> {
                assert_eq!(shards.len(), 1, "only the first active shard exists");
                let conn = shards[0].conn;
                let blocks: i64 = conn.query_row(
                    "SELECT count(*) FROM chat_blocks WHERE session_id = 's_1'",
                    [],
                    |row| row.get(0),
                )?;
                let blobs: i64 =
                    conn.query_row("SELECT count(*) FROM blobs", [], |row| row.get(0))?;
                let large_codec: String = conn.query_row(
                    "SELECT codec FROM blobs WHERE hash = ?1",
                    [&large_hash],
                    |row| row.get(0),
                )?;
                Ok((
                    blocks,
                    blobs,
                    large_codec,
                    read_blob(conn, &small_hash)?,
                    read_blob(conn, &large_hash)?,
                ))
            },
        )
        .await
        .expect("read the turn back");
    assert_eq!(blocks, 3, "the rejected batch left no rows");
    assert_eq!(blobs, 2, "identical contents share one blob");
    assert_eq!(large_codec, "zstd");
    assert_eq!(small_back.as_deref(), Some(small.as_slice()));
    assert_eq!(large_back.as_deref(), Some(large.as_slice()));

    let span = SpanRow {
        session_id: "s_1".to_string(),
        seq: 1,
        kind: "llm_call".to_string(),
        precision: "acp_event".to_string(),
        started_at_ms: 1_000,
        duration_ms: 25,
        ended_at_ms: 1_025,
        outcome: "ok".to_string(),
        input_tokens: Some(10),
        output_tokens: Some(4),
        reasoning_tokens: Some(2),
        ..SpanRow::default()
    };
    store
        .append(
            LogKind::Telemetry,
            LogBatch::Telemetry(TelemetryBatch {
                spans: vec![span],
                points: vec![PointEventRow {
                    at_ms: 1_030,
                    kind: "restart".to_string(),
                    goal_id: None,
                    workflow_id: None,
                    session_id: Some("s_1".to_string()),
                    detail: None,
                }],
            }),
        )
        .await
        .expect("append telemetry");
    let counts = store
        .read_log(
            LogKind::Telemetry,
            ShardScope::Window {
                from_ms: 0,
                to_ms: 2_000,
            },
            |shards| -> Result<(i64, i64), StoreError> {
                let conn = shards[0].conn;
                Ok((
                    conn.query_row("SELECT count(*) FROM spans", [], |row| row.get(0))?,
                    conn.query_row("SELECT count(*) FROM point_events", [], |row| row.get(0))?,
                ))
            },
        )
        .await
        .expect("read telemetry back");
    assert_eq!(counts, (1, 1));

    let mismatch = store
        .append(
            LogKind::Telemetry,
            LogBatch::Transcripts(TranscriptBatch::default()),
        )
        .await
        .expect_err("a transcripts batch is not appended to telemetry");
    assert_eq!(mismatch.code(), "INVALID_ARGUMENT", "{mismatch}");
}
