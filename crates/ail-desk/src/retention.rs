use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ail_engine::Clock;
use ail_engine::zones::telemetry::{DAY_MS, TTL_BATCH, in_low_peak};
use ail_engine::zones::tools::jobs::JOB_LOGS_DIR;
use ail_store::{HotDb, LogKind, StoreError};
use rusqlite::params;
use tokio_util::sync::CancellationToken;

use crate::hub::Hub;

pub(crate) struct Retention {
    hub: Arc<Hub>,
    instance: String,
    data_dir: PathBuf,
    clock: Arc<dyn Clock>,
    job_log_ms: i64,
    swept_day: Option<i64>,
}

impl Retention {
    pub(crate) fn new(
        hub: Arc<Hub>,
        instance: String,
        data_dir: PathBuf,
        clock: Arc<dyn Clock>,
        job_log_ms: i64,
    ) -> Retention {
        Retention {
            hub,
            instance,
            data_dir,
            clock,
            job_log_ms,
            swept_day: None,
        }
    }

    pub(crate) async fn run_due(&mut self, cancel: &CancellationToken) {
        let now = self.clock.now_ms();
        let day = now.div_euclid(DAY_MS);
        if !in_low_peak(now) || self.swept_day == Some(day) {
            return;
        }
        self.swept_day = Some(day);
        self.expire_rows(cancel).await;
        self.expire_job_logs(now - self.job_log_ms, cancel).await;
        self.expire_archive(now, cancel).await;
    }

    async fn expire_archive(&self, now: i64, cancel: &CancellationToken) {
        for kind in [LogKind::Transcripts, LogKind::Telemetry] {
            if cancel.is_cancelled() {
                return;
            }
            if let Err(err) = self.hub.store().expire_due(kind, now).await {
                tracing::error!(
                    event = "desk.archive_expiry_failed",
                    instance = %self.instance,
                    log_kind = kind.name(),
                    code = err.code(),
                    detail = %err,
                );
            }
        }
    }

    async fn expire_rows(&self, cancel: &CancellationToken) {
        while !cancel.is_cancelled() {
            match self.hub.domain().tick(&self.hub).await {
                Ok(cleaned) if cleaned.iter().any(|batch| batch.rows == TTL_BATCH) => {}
                Ok(_) => return,
                Err(err) => {
                    tracing::error!(
                        event = "desk.ttl_failed",
                        instance = %self.instance,
                        code = %err.code,
                        detail = %err.message,
                    );
                    return;
                }
            }
        }
    }

    async fn expire_job_logs(&self, ended_by: i64, cancel: &CancellationToken) {
        let scanned = self
            .hub
            .store()
            .read(HotDb::Desk, move |conn| -> Result<Vec<String>, StoreError> {
                let mut stmt = conn.prepare(
                    "SELECT log_path FROM background_jobs
                      WHERE ended_at IS NOT NULL AND ended_at <= ?1 ORDER BY ended_at, id",
                )?;
                let paths = stmt.query_map(params![ended_by], |row| row.get(0))?;
                Ok(paths.collect::<Result<_, _>>()?)
            })
            .await;
        let paths = match scanned {
            Ok(paths) => paths,
            Err(err) => {
                tracing::error!(
                    event = "desk.job_logs_failed",
                    instance = %self.instance,
                    code = err.code(),
                    detail = %err,
                );
                return;
            }
        };
        let instance = self.instance.clone();
        let data_dir = self.data_dir.clone();
        let cancel = cancel.clone();
        let swept = tokio::task::spawn_blocking(move || {
            for path in paths {
                if cancel.is_cancelled() {
                    return;
                }
                expire_job_log(&instance, &data_dir, &path);
            }
        })
        .await;
        if let Err(err) = swept {
            tracing::error!(
                event = "desk.job_logs_failed",
                instance = %self.instance,
                code = "IO",
                detail = %err,
            );
        }
    }
}

fn expire_job_log(instance: &str, data_dir: &Path, log_path: &str) {
    let path = data_dir.join(log_path);
    let climbs = Path::new(log_path)
        .components()
        .any(|part| part == Component::ParentDir);
    if climbs || !path.starts_with(data_dir.join(JOB_LOGS_DIR)) {
        tracing::error!(
            event = "desk.job_log_delete_failed",
            instance,
            path = %path.display(),
            error = "the log path is outside job-logs/; the file is left in place",
        );
        return;
    }
    let bytes = match fs::metadata(&path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == ErrorKind::NotFound => return,
        Err(err) => {
            tracing::error!(
                event = "desk.job_log_delete_failed",
                instance,
                path = %path.display(),
                error = %err,
            );
            return;
        }
    };
    match fs::remove_file(&path) {
        Ok(()) => tracing::info!(
            event = "store.archive_expired",
            instance,
            path = %path.display(),
            bytes,
        ),
        Err(err) => tracing::error!(
            event = "desk.job_log_delete_failed",
            instance,
            path = %path.display(),
            error = %err,
        ),
    }
}
