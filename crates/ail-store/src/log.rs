use std::borrow::Cow;
use std::fmt::Write as _;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::read::ReadConn;

const COMPRESS_MIN_BYTES: usize = 256;
const ZSTD_LEVEL: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Transcripts,
    Telemetry,
}

impl LogKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Transcripts => "transcripts",
            Self::Telemetry => "telemetry",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ShardScope {
    Session(String),
    Goal(String),
    Window { from_ms: i64, to_ms: i64 },
}

pub struct LogShard<'a> {
    pub seq: i64,
    pub conn: &'a ReadConn<'a>,
}

#[derive(Debug, Clone)]
pub enum LogBatch {
    Transcripts(TranscriptBatch),
    Telemetry(TelemetryBatch),
}

impl LogBatch {
    pub fn kind(&self) -> LogKind {
        match self {
            Self::Transcripts(_) => LogKind::Transcripts,
            Self::Telemetry(_) => LogKind::Telemetry,
        }
    }

    pub(crate) fn bounds(&self) -> Option<(i64, i64)> {
        let spans: Vec<(i64, i64)> = match self {
            Self::Transcripts(batch) => batch
                .chat_blocks
                .iter()
                .map(|row| row.at)
                .chain(batch.turn_raw.iter().map(|row| row.at))
                .chain(batch.epoch_snapshots.iter().map(|row| row.at))
                .map(|at| (at, at))
                .collect(),
            Self::Telemetry(batch) => batch
                .spans
                .iter()
                .map(|span| (span.started_at_ms, span.ended_at_ms))
                .chain(batch.points.iter().map(|point| (point.at_ms, point.at_ms)))
                .collect(),
        };
        let first = spans.iter().map(|(first, _)| *first).min()?;
        let last = spans.iter().map(|(_, last)| *last).max()?;
        Some((first, last))
    }

    pub(crate) fn session_seqs(&self) -> Vec<(&str, i64)> {
        match self {
            Self::Transcripts(batch) => batch
                .chat_blocks
                .iter()
                .map(|row| (row.session_id.as_str(), row.seq))
                .collect(),
            Self::Telemetry(batch) => batch
                .spans
                .iter()
                .map(|span| (span.session_id.as_str(), span.seq))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptBatch {
    pub chat_blocks: Vec<ChatBlockRow>,
    pub turn_raw: Vec<TurnRawRow>,
    pub epoch_snapshots: Vec<EpochSnapshotRow>,
}

#[derive(Debug, Clone)]
pub struct ChatBlockRow {
    pub session_id: String,
    pub seq: i64,
    pub turn_id: String,
    pub context_epoch: i64,
    pub kind: String,
    pub origin_kind: Option<String>,
    pub summary: String,
    pub content: Vec<u8>,
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct TurnRawRow {
    pub session_id: String,
    pub turn_id: String,
    pub raw: Vec<u8>,
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct EpochSnapshotRow {
    pub session_id: String,
    pub epoch: i64,
    pub content: Vec<u8>,
    pub at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryBatch {
    pub spans: Vec<SpanRow>,
    pub points: Vec<PointEventRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpanRow {
    pub session_id: String,
    pub seq: i64,
    pub goal_id: Option<String>,
    pub workflow_id: Option<String>,
    pub turn_id: Option<String>,
    pub turn_seq: Option<i64>,
    pub batch_id: Option<String>,
    pub call_id: Option<String>,
    pub kind: String,
    pub name: Option<String>,
    pub precision: String,
    pub started_at_ms: i64,
    pub duration_ms: i64,
    pub ended_at_ms: i64,
    pub outcome: String,
    pub is_postmortem: bool,
    pub input_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub ttft_ms: Option<i64>,
    pub cost_microusd: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointEventRow {
    pub at_ms: i64,
    pub kind: String,
    pub goal_id: Option<String>,
    pub workflow_id: Option<String>,
    pub session_id: Option<String>,
    pub detail: Option<String>,
}

pub(crate) fn append_batch(conn: &mut Connection, batch: &LogBatch) -> Result<u64, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match batch {
        LogBatch::Transcripts(batch) => append_transcripts(&tx, batch)?,
        LogBatch::Telemetry(batch) => append_telemetry(&tx, batch)?,
    }
    let bytes = database_bytes(&tx)?;
    tx.commit()?;
    Ok(bytes)
}

pub(crate) fn database_bytes(conn: &Connection) -> Result<u64, StoreError> {
    let pages: i64 = conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |row| row.get(0))?;
    u64::try_from(pages * page_size).map_err(|e| {
        StoreError::io(
            "measure shard size",
            format!("{pages} pages of {page_size} bytes: {e}"),
        )
    })
}

fn append_transcripts(tx: &Transaction<'_>, batch: &TranscriptBatch) -> Result<(), StoreError> {
    for block in &batch.chat_blocks {
        let hash = put_blob(tx, &block.content)?;
        tx.prepare_cached(
            "INSERT INTO chat_blocks (session_id, seq, turn_id, context_epoch, kind, origin_kind, summary, content_hash, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            block.session_id,
            block.seq,
            block.turn_id,
            block.context_epoch,
            block.kind,
            block.origin_kind,
            block.summary,
            hash,
            block.at,
        ])?;
    }
    for raw in &batch.turn_raw {
        let hash = put_blob(tx, &raw.raw)?;
        tx.prepare_cached(
            "INSERT INTO turn_raw (session_id, turn_id, raw_hash, at) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![raw.session_id, raw.turn_id, hash, raw.at])?;
    }
    for snapshot in &batch.epoch_snapshots {
        let hash = put_blob(tx, &snapshot.content)?;
        tx.prepare_cached(
            "INSERT INTO epoch_snapshots (session_id, epoch, content_hash, at) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![snapshot.session_id, snapshot.epoch, hash, snapshot.at])?;
    }
    Ok(())
}

fn append_telemetry(tx: &Transaction<'_>, batch: &TelemetryBatch) -> Result<(), StoreError> {
    for span in &batch.spans {
        tx.prepare_cached(
            "INSERT INTO spans (session_id, seq, goal_id, workflow_id, turn_id, turn_seq, batch_id, call_id, kind, name,
                                precision, started_at_ms, duration_ms, ended_at_ms, outcome, is_postmortem,
                                input_tokens, cache_read_tokens, cache_write_tokens, output_tokens, reasoning_tokens,
                                ttft_ms, cost_microusd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        )?
        .execute(params![
            span.session_id,
            span.seq,
            span.goal_id,
            span.workflow_id,
            span.turn_id,
            span.turn_seq,
            span.batch_id,
            span.call_id,
            span.kind,
            span.name,
            span.precision,
            span.started_at_ms,
            span.duration_ms,
            span.ended_at_ms,
            span.outcome,
            span.is_postmortem,
            span.input_tokens,
            span.cache_read_tokens,
            span.cache_write_tokens,
            span.output_tokens,
            span.reasoning_tokens,
            span.ttft_ms,
            span.cost_microusd,
        ])?;
    }
    for point in &batch.points {
        tx.prepare_cached(
            "INSERT INTO point_events (at_ms, kind, goal_id, workflow_id, session_id, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![
            point.at_ms,
            point.kind,
            point.goal_id,
            point.workflow_id,
            point.session_id,
            point.detail,
        ])?;
    }
    Ok(())
}

fn put_blob(tx: &Transaction<'_>, content: &[u8]) -> Result<String, StoreError> {
    let hash = content_hash(content);
    let stored: bool = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM blobs WHERE hash = ?1)")?
        .query_row([&hash], |row| row.get(0))?;
    if !stored {
        let (codec, data) = encode(content)?;
        tx.prepare_cached("INSERT INTO blobs (hash, codec, size, data) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![hash, codec, content.len() as i64, data.as_ref()])?;
    }
    Ok(hash)
}

fn encode(content: &[u8]) -> Result<(&'static str, Cow<'_, [u8]>), StoreError> {
    if content.len() < COMPRESS_MIN_BYTES {
        return Ok(("raw", Cow::Borrowed(content)));
    }
    let packed = zstd::bulk::compress(content, ZSTD_LEVEL)
        .map_err(|e| StoreError::io("zstd compress blob", e))?;
    if packed.len() < content.len() {
        Ok(("zstd", Cow::Owned(packed)))
    } else {
        Ok(("raw", Cow::Borrowed(content)))
    }
}

pub fn content_hash(content: &[u8]) -> String {
    let digest = Sha256::digest(content);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

pub fn read_blob(conn: &ReadConn<'_>, hash: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let row: Option<(String, i64, Vec<u8>)> = conn
        .query_row(
            "SELECT codec, size, data FROM blobs WHERE hash = ?1",
            [hash],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((codec, size, data)) = row else {
        return Ok(None);
    };
    match codec.as_str() {
        "raw" => Ok(Some(data)),
        "zstd" => {
            let capacity = usize::try_from(size)
                .map_err(|e| StoreError::io(format!("blob {hash} size {size}"), e))?;
            zstd::bulk::decompress(&data, capacity)
                .map(Some)
                .map_err(|e| StoreError::io(format!("zstd decompress blob {hash}"), e))
        }
        other => Err(StoreError::io(
            format!("decode blob {hash}"),
            format!("unknown codec {other:?}"),
        )),
    }
}
