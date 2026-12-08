mod support;

use std::time::{Duration, Instant};

use ail_store::{HotDb, StoreConfig, StoreError};
use ail_testkit::temp_dir;
use rusqlite::Connection;

use support::{open_store, open_with, seed_journal, slow_sql};

#[tokio::test(flavor = "multi_thread")]
async fn db_7_slow_read_is_interrupted_without_blocking_checkpoint() {
    let root = temp_dir();
    let data = root.path().join("data");
    let mut config = StoreConfig::new(&data, "dev-db7-slow-read");
    config.read_timeout = Duration::from_millis(300);
    config.read_pool_size = 1;
    let store = open_with(config);
    seed_journal(&data, 3);

    let reader = store.clone();
    let slow = tokio::spawn(async move {
        let started = Instant::now();
        let outcome = reader
            .read(HotDb::Desk, |conn| -> Result<i64, StoreError> {
                Ok(conn.query_row(slow_sql(), [], |row| row.get(0))?)
            })
            .await;
        (outcome, started.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let checkpoint = tokio::task::spawn_blocking(move || {
        let writer = Connection::open(data.join("desk.db")).expect("open desk.db");
        writer
            .busy_timeout(Duration::from_secs(10))
            .expect("busy timeout");
        writer
            .execute(
                "INSERT INTO journal (at, kind, summary) VALUES (9, 'test.write', 'w')",
                [],
            )
            .expect("write while the slow read runs");
        let started = Instant::now();
        let (busy, log, checkpointed): (i64, i64, i64) = writer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .expect("checkpoint");
        (busy, log, checkpointed, started.elapsed())
    })
    .await
    .expect("checkpoint task");

    let (outcome, read_elapsed) = slow.await.expect("slow read task");
    let err = outcome.expect_err("the slow read is interrupted");
    assert_eq!(err.code(), "READ_TIMEOUT", "{err}");
    assert!(
        read_elapsed >= Duration::from_millis(300) && read_elapsed < Duration::from_secs(3),
        "interrupted after {read_elapsed:?}"
    );
    let (busy, log, checkpointed, waited) = checkpoint;
    assert_eq!(busy, 0, "TRUNCATE checkpoint completed");
    assert_eq!(log, checkpointed, "every WAL frame was checkpointed");
    assert!(
        waited < Duration::from_secs(3),
        "checkpoint waited {waited:?}"
    );

    let rows = store
        .read(HotDb::Desk, |conn| -> Result<i64, StoreError> {
            Ok(conn.query_row("SELECT count(*) FROM journal", [], |row| row.get(0))?)
        })
        .await
        .expect("the pooled connection is reused after the interrupt");
    assert_eq!(rows, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn db_7_read_connections_reject_writes() {
    let root = temp_dir();
    let store = open_store(&root.path().join("data"), "dev-db7-readonly");
    let insert = "INSERT INTO journal (at, kind, summary) VALUES (1, 'test.write', 'blocked')";

    let through_readonly = store
        .readonly()
        .read(HotDb::Desk, move |conn| -> Result<(), StoreError> {
            conn.prepare(insert)?.execute([])?;
            Ok(())
        })
        .await
        .expect_err("the readonly store cannot write");
    let through_read = store
        .read(HotDb::Cfg, move |conn| -> Result<(), StoreError> {
            conn.prepare("INSERT INTO desk_state VALUES ('ui', 'k', '1', 1, 1)")?
                .execute([])?;
            Ok(())
        })
        .await
        .expect_err("read connections cannot write");
    for err in [through_readonly, through_read] {
        assert_eq!(err.code(), "IO", "{err}");
        assert!(err.to_string().contains("readonly"), "{err}");
    }
}
