use std::path::Path;

use rusqlite::params;

use crate::error::StoreError;
use crate::files;
use crate::log::LogKind;
use crate::store::Inner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiryReport {
    pub log_kind: LogKind,
    pub marked: Vec<i64>,
    pub deleted: Vec<i64>,
    pub failed: Vec<i64>,
}

impl Inner {
    pub(crate) async fn expire_due(
        &self,
        kind: LogKind,
        now: i64,
    ) -> Result<ExpiryReport, StoreError> {
        let mut report = ExpiryReport {
            log_kind: kind,
            marked: Vec::new(),
            deleted: Vec::new(),
            failed: Vec::new(),
        };
        let Some(retention) = self.config.archive_retention else {
            return Ok(report);
        };
        let retention_ms = i64::try_from(retention.as_millis()).map_err(|e| {
            StoreError::InvalidArgument {
                message: format!("the archive retention {retention:?} does not fit in milliseconds: {e}"),
            }
        })?;
        let cutoff = now
            .checked_sub(retention_ms)
            .ok_or_else(|| StoreError::InvalidArgument {
                message: format!("{now} ms minus the archive retention of {retention_ms} ms overflows"),
            })?;
        let (mut marked, expired) = self
            .desk
            .writer
            .transaction(move |tx| -> Result<(Vec<i64>, Vec<(i64, String)>), StoreError> {
                let marked = tx
                    .prepare(
                        "UPDATE shards SET state = 'expired', expired_at = ?3
                          WHERE log = ?1 AND state = 'sealed' AND coalesce(last_at, sealed_at) < ?2
                          RETURNING seq",
                    )?
                    .query_map(params![kind.name(), cutoff, now], |row| row.get(0))?
                    .collect::<Result<Vec<i64>, _>>()?;
                let expired = tx
                    .prepare(
                        "SELECT seq, path FROM shards WHERE log = ?1 AND state = 'expired' ORDER BY seq",
                    )?
                    .query_map([kind.name()], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<(i64, String)>, _>>()?;
                Ok((marked, expired))
            })
            .await?;
        marked.sort_unstable();
        report.marked = marked;
        let data_dir = self.config.data_dir.clone();
        let instance = self.config.instance.clone();
        let (deleted, failed) = tokio::task::spawn_blocking(move || {
            let mut deleted = Vec::new();
            let mut failed = Vec::new();
            for (seq, path) in expired {
                let file = data_dir.join(path);
                match delete_expired(&instance, kind, seq, &file) {
                    Ok(true) => deleted.push(seq),
                    Ok(false) => {}
                    Err(err) => {
                        tracing::error!(
                            event = "store.archive_expire_failed",
                            instance = %instance,
                            log_kind = kind.name(),
                            seq,
                            path = %file.display(),
                            error = %err,
                        );
                        failed.push(seq);
                    }
                }
            }
            (deleted, failed)
        })
        .await
        .map_err(|e| StoreError::io("delete expired shards task", e))?;
        report.deleted = deleted;
        report.failed = failed;
        Ok(report)
    }
}

fn delete_expired(instance: &str, kind: LogKind, seq: i64, file: &Path) -> Result<bool, StoreError> {
    if !files::exists(file)? {
        return Ok(false);
    }
    let bytes = files::file_len(file)?;
    files::remove_expired(file, instance)?;
    tracing::info!(
        event = "store.archive_expired",
        instance,
        log_kind = kind.name(),
        seq,
        path = %file.display(),
        bytes,
    );
    Ok(true)
}
