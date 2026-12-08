use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::StoreError;

pub(crate) fn now_ms() -> Result<i64, StoreError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| StoreError::io("read system clock", e))?;
    i64::try_from(elapsed.as_millis()).map_err(|e| StoreError::io("read system clock", e))
}
