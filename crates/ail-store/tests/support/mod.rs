#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use ail_store::{
    ChatBlockRow, LogBatch, LogKind, LogShard, PointEventRow, SpanRow, Store, StoreConfig,
    StoreError, TelemetryBatch, TranscriptBatch,
};
use ail_testkit::contract_yaml;
use rusqlite::{Connection, OpenFlags, Params, Statement, params};
use serde_yaml::Value;

pub fn open_store(dir: &Path, instance: &str) -> Store {
    open_with(StoreConfig::new(dir, instance))
}

pub fn open_with(config: StoreConfig) -> Store {
    let dir = config.data_dir.clone();
    Store::open(config).unwrap_or_else(|e| panic!("open store in {}: {e}", dir.display()))
}

pub fn active_shard_path(dir: &Path, log: &str) -> PathBuf {
    let desk = Connection::open_with_flags(dir.join("desk.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open desk.db read-only");
    let relative: String = desk
        .query_row(
            "SELECT path FROM shards WHERE log = ?1 AND state = 'active'",
            [log],
            |row| row.get(0),
        )
        .unwrap_or_else(|e| panic!("active {log} shard is registered: {e}"));
    dir.join(relative)
}

pub fn remove_database(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = PathBuf::from(format!("{}{suffix}", path.display()));
        if file.exists() {
            fs::remove_file(&file).unwrap_or_else(|e| panic!("remove {}: {e}", file.display()));
        }
    }
}

pub fn slow_sql() -> &'static str {
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 500000000)
     SELECT count(*) FROM c, journal"
}

pub fn seed_journal(dir: &Path, rows: usize) {
    let desk = Connection::open(dir.join("desk.db")).expect("open desk.db");
    desk.busy_timeout(std::time::Duration::from_secs(5))
        .expect("set busy timeout");
    for index in 0..rows {
        desk.execute(
            "INSERT INTO journal (at, kind, summary) VALUES (?1, 'test.seed', 'seed')",
            [index as i64],
        )
        .expect("seed journal row");
    }
}

pub fn block_content(session: &str, seq: i64) -> Vec<u8> {
    format!("block {session} {seq}").into_bytes()
}

pub fn block(session: &str, seq: i64, turn: &str) -> ChatBlockRow {
    ChatBlockRow {
        session_id: session.to_string(),
        seq,
        turn_id: turn.to_string(),
        context_epoch: 0,
        kind: "assistant_message".to_string(),
        origin_kind: None,
        summary: format!("block {seq}"),
        content: block_content(session, seq),
        at: 1_000 * seq,
    }
}

pub fn span_name(session: &str, seq: i64) -> String {
    format!("span {session} {seq}")
}

pub fn span(session: &str, seq: i64, goal: Option<&str>) -> SpanRow {
    SpanRow {
        session_id: session.to_string(),
        seq,
        goal_id: goal.map(str::to_string),
        kind: "tool_call".to_string(),
        name: Some(span_name(session, seq)),
        precision: "exact".to_string(),
        started_at_ms: 1_000 * seq,
        duration_ms: 5,
        ended_at_ms: 1_000 * seq + 5,
        outcome: "ok".to_string(),
        ..SpanRow::default()
    }
}

pub fn point(at_ms: i64, goal: Option<&str>) -> PointEventRow {
    PointEventRow {
        at_ms,
        kind: "restart".to_string(),
        goal_id: goal.map(str::to_string),
        workflow_id: None,
        session_id: None,
        detail: None,
    }
}

pub fn rows_batch(kind: LogKind, session: &str, seqs: std::ops::RangeInclusive<i64>) -> LogBatch {
    match kind {
        LogKind::Transcripts => LogBatch::Transcripts(TranscriptBatch {
            chat_blocks: seqs.map(|seq| block(session, seq, "t_1")).collect(),
            ..TranscriptBatch::default()
        }),
        LogKind::Telemetry => LogBatch::Telemetry(TelemetryBatch {
            spans: seqs.map(|seq| span(session, seq, Some("g_1"))).collect(),
            points: Vec::new(),
        }),
    }
}

pub fn rotation_case(section: &str, id: &str) -> Value {
    let doc = contract_yaml("storage/rotation.yaml");
    doc[section]
        .as_sequence()
        .unwrap_or_else(|| panic!("rotation.yaml has no {section} list"))
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("rotation.yaml {section} has no case {id}"))
        .clone()
}

pub fn rotation_case_ids(section: &str) -> Vec<String> {
    let doc = contract_yaml("storage/rotation.yaml");
    doc[section]
        .as_sequence()
        .unwrap_or_else(|| panic!("rotation.yaml has no {section} list"))
        .iter()
        .map(|case| case["id"].as_str().expect("case id").to_string())
        .collect()
}

const ALL_BLOCKS: &str = "SELECT c.session_id, c.seq, c.content_hash, b.codec, b.data
       FROM chat_blocks c JOIN blobs b ON b.hash = c.content_hash
      ORDER BY c.session_id, c.seq";
const PAGE_BLOCKS: &str = "SELECT c.session_id, c.seq, c.content_hash, b.codec, b.data
       FROM chat_blocks c JOIN blobs b ON b.hash = c.content_hash
      WHERE c.session_id = ?1 AND c.seq > ?2 ORDER BY c.seq LIMIT ?3";
const ALL_SPANS: &str = "SELECT session_id, seq, name FROM spans ORDER BY session_id, seq";
const PAGE_SPANS: &str =
    "SELECT session_id, seq, name FROM spans WHERE session_id = ?1 AND seq > ?2
      ORDER BY seq LIMIT ?3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub session: String,
    pub seq: i64,
    pub codec: String,
    pub hash: String,
    pub text: String,
}

pub fn expected_text(kind: LogKind, session: &str, seq: i64) -> String {
    match kind {
        LogKind::Transcripts => {
            String::from_utf8(block_content(session, seq)).expect("block content is UTF-8")
        }
        LogKind::Telemetry => span_name(session, seq),
    }
}

fn block_rows(mut stmt: Statement<'_>, params: impl Params) -> Result<Vec<Row>, StoreError> {
    let rows = stmt.query_map(params, |row| {
        Ok(Row {
            session: row.get(0)?,
            seq: row.get(1)?,
            hash: row.get(2)?,
            codec: row.get(3)?,
            text: String::from_utf8(row.get::<_, Vec<u8>>(4)?).expect("block content is UTF-8"),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn span_rows(mut stmt: Statement<'_>, params: impl Params) -> Result<Vec<Row>, StoreError> {
    let rows = stmt.query_map(params, |row| {
        Ok(Row {
            session: row.get(0)?,
            seq: row.get(1)?,
            hash: String::new(),
            codec: String::new(),
            text: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn shard_contents(conn: &Connection, kind: LogKind) -> Vec<Row> {
    let rows = match kind {
        LogKind::Transcripts => block_rows(conn.prepare(ALL_BLOCKS).expect("prepare"), []),
        LogKind::Telemetry => span_rows(conn.prepare(ALL_SPANS).expect("prepare"), []),
    };
    rows.expect("read shard contents")
}

pub fn page_shards(
    shards: &[LogShard<'_>],
    kind: LogKind,
    session: &str,
    after: i64,
    limit: i64,
) -> Result<Vec<Row>, StoreError> {
    let mut page = Vec::new();
    for shard in shards {
        let found = match kind {
            LogKind::Transcripts => block_rows(
                shard.conn.prepare(PAGE_BLOCKS)?,
                params![session, after, limit],
            )?,
            LogKind::Telemetry => span_rows(
                shard.conn.prepare(PAGE_SPANS)?,
                params![session, after, limit],
            )?,
        };
        page.extend(found);
    }
    page.sort_by_key(|row| row.seq);
    page.truncate(usize::try_from(limit).expect("page limit fits in usize"));
    Ok(page)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardRow {
    pub log: String,
    pub seq: i64,
    pub state: String,
    pub path: String,
}

pub fn shard_rows(dir: &Path) -> Vec<ShardRow> {
    let desk = Connection::open_with_flags(dir.join("desk.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open desk.db read-only");
    let mut stmt = desk
        .prepare("SELECT log, seq, state, path FROM shards ORDER BY log, seq")
        .expect("prepare shard listing");
    stmt.query_map([], |row| {
        Ok(ShardRow {
            log: row.get(0)?,
            seq: row.get(1)?,
            state: row.get(2)?,
            path: row.get(3)?,
        })
    })
    .expect("list shards")
    .collect::<Result<_, _>>()
    .expect("read shard rows")
}

pub fn open_shard_file(path: &Path) -> Connection {
    if path.parent().and_then(Path::file_name) != Some("archive".as_ref()) {
        return Connection::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let absolute = std::path::absolute(path).expect("absolute shard path");
    let slashed = absolute.to_str().expect("UTF-8 path").replace('\\', "/");
    let prefix = if slashed.starts_with('/') {
        "file://"
    } else {
        "file:///"
    };
    let uri = format!("{prefix}{slashed}?mode=ro&immutable=1");
    Connection::open_with_flags(&uri, flags).unwrap_or_else(|e| panic!("open {uri}: {e}"))
}

pub fn archive_files(dir: &Path, log: &str) -> Vec<PathBuf> {
    let archive = dir.join("archive");
    let mut found: Vec<PathBuf> = fs::read_dir(&archive)
        .unwrap_or_else(|e| panic!("list {}: {e}", archive.display()))
        .map(|entry| entry.expect("archive entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(log) && name.ends_with(".db"))
        })
        .collect();
    found.sort();
    found
}

pub fn assert_archived_file(path: &Path) {
    let meta = fs::metadata(path).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
    assert!(
        meta.permissions().readonly(),
        "{} is read-only",
        path.display()
    );
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert_eq!(
        &bytes[18..20],
        &[1, 1],
        "{} is a single rollback-journal file",
        path.display()
    );
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
        assert!(!sidecar.exists(), "{} is gone", sidecar.display());
    }
}
