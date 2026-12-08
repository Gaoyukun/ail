use ail_store::{HotDb, LogKind, ReadConn, ReadonlyStore, ShardScope, StoreError, read_blob};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::api::SeqCursor;

pub(crate) const BATCH_ROWS: usize = 200;
pub(crate) const BATCH_BYTES: usize = 1024 * 1024;
const ENVELOPE_BYTES: usize = r#"{"items":[],"has_more":false}"#.len();

pub(crate) async fn session_exists(store: &ReadonlyStore, session: &str) -> Result<bool, StoreError> {
    let session = session.to_string();
    store
        .read(HotDb::Desk, move |conn| {
            conn.query_row("SELECT 1 FROM sessions WHERE id = ?1", params![session], |_| Ok(()))
                .optional()
                .map(|found| found.is_some())
                .map_err(StoreError::from)
        })
        .await
}

pub(crate) async fn last_seq(store: &ReadonlyStore, session: &str) -> Result<i64, StoreError> {
    let id = session.to_string();
    store
        .read_log(LogKind::Transcripts, ShardScope::Session(session.to_string()), move |shards| {
            let mut last = 0;
            for shard in shards {
                let seq: Option<i64> = shard.conn.query_row(
                    "SELECT MAX(seq) FROM chat_blocks WHERE session_id = ?1",
                    params![id],
                    |row| row.get(0),
                )?;
                last = last.max(seq.unwrap_or(0));
            }
            Ok::<_, StoreError>(last)
        })
        .await
}

fn shard_rows(
    conn: &ReadConn<'_>,
    session: &str,
    (after, before, descending): (i64, i64, bool),
    rows: usize,
) -> Result<Vec<(i64, Value)>, StoreError> {
    let order = if descending { "DESC" } else { "ASC" };
    let mut statement = conn.prepare(&format!(
        "SELECT seq, turn_id, context_epoch, kind, origin_kind, summary, content_hash, at \
         FROM chat_blocks WHERE session_id = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq {order} LIMIT ?4"
    ))?;
    let found = statement.query_map(params![session, after, before, rows as i64], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    let mut items = Vec::new();
    for row in found {
        let (seq, turn_id, context_epoch, kind, origin_kind, summary, hash, at) = row?;
        let blob = read_blob(conn, &hash)?.ok_or_else(|| StoreError::Io {
            context: format!("chat block {session} #{seq}"),
            message: format!("blob {hash} is missing from its shard"),
        })?;
        let content: Value = serde_json::from_slice(&blob).map_err(|e| StoreError::Io {
            context: format!("chat block {session} #{seq}"),
            message: format!("content is not JSON: {e}"),
        })?;
        items.push((
            seq,
            json!({
                "seq": seq,
                "turn_id": turn_id,
                "context_epoch": context_epoch,
                "kind": kind,
                "origin_kind": origin_kind,
                "summary": summary,
                "content": content,
                "at": at,
            }),
        ));
    }
    Ok(items)
}

async fn window(
    store: &ReadonlyStore,
    session: &str,
    bounds: (i64, i64, bool),
    limit: usize,
) -> Result<(Vec<(i64, Value)>, bool), StoreError> {
    let id = session.to_string();
    let descending = bounds.2;
    store
        .read_log(LogKind::Transcripts, ShardScope::Session(session.to_string()), move |shards| {
            let mut rows = Vec::new();
            for shard in shards {
                rows.extend(shard_rows(shard.conn, &id, bounds, limit + 1)?);
            }
            rows.sort_by_key(|(seq, _)| *seq);
            if descending {
                rows.reverse();
            }
            let mut has_more = rows.len() > limit;
            let mut taken = Vec::new();
            let mut used = ENVELOPE_BYTES;
            for (seq, item) in rows.into_iter().take(limit) {
                let size = item.to_string().len() + 1;
                if !taken.is_empty() && used + size > BATCH_BYTES {
                    has_more = true;
                    break;
                }
                used += size;
                taken.push((seq, item));
            }
            if descending {
                taken.reverse();
            }
            Ok::<_, StoreError>((taken, has_more))
        })
        .await
}

pub(crate) async fn batch(
    store: &ReadonlyStore,
    session: &str,
    after_seq: i64,
    upto: i64,
) -> Result<Vec<(i64, Value)>, StoreError> {
    let bounds = (after_seq, upto.saturating_add(1), false);
    window(store, session, bounds, BATCH_ROWS).await.map(|(rows, _)| rows)
}

pub(crate) async fn page(
    store: &ReadonlyStore,
    session: &str,
    cursor: SeqCursor,
    limit: u32,
) -> Result<(Vec<Value>, bool), StoreError> {
    let limit = usize::try_from(limit).expect("a page limit fits in usize");
    let (rows, has_more) = window(store, session, cursor.bounds(), limit).await?;
    Ok((rows.into_iter().map(|(_, item)| item).collect(), has_more))
}
