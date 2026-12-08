use std::collections::BTreeSet;

use ail_engine::NOT_FOUND;
use ail_engine::zones::tools::machines::MachineDir as StoredMachine;
use ail_store::{HotDb, StoreError};
use ail_tools::{MachineDir, MachineSet, ToolCtx, ToolError};
use rusqlite::{OptionalExtension, params};

use crate::hub::Hub;

pub(super) fn store_failed(err: StoreError) -> ToolError {
    ToolError::new(err.code(), err.to_string())
}

pub(super) fn stored_json<T: serde::de::DeserializeOwned>(
    session_id: &str,
    column: &str,
    text: &str,
) -> Result<T, ToolError> {
    serde_json::from_str(text).map_err(|e| {
        store_failed(StoreError::Io {
            context: format!("sessions.{column} of {session_id}"),
            message: format!("not the expected JSON ({e}): {text}"),
        })
    })
}

pub(super) struct SessionRow {
    pub(super) owner: String,
    pub(super) role: String,
    pub(super) permissions: String,
    pub(super) harness: String,
    pub(super) client: String,
    pub(super) machine_set: String,
    pub(super) project: Option<String>,
    pub(super) cwd: String,
    pub(super) status: String,
}

pub(super) async fn session_row(hub: &Hub, session_id: &str) -> Result<SessionRow, ToolError> {
    let id = session_id.to_string();
    let row = hub
        .store()
        .read(HotDb::Desk, move |conn| {
            conn.query_row(
                "SELECT owner, role, permissions, harness, client, machine_set, project, cwd, status \
                 FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    Ok(SessionRow {
                        owner: row.get(0)?,
                        role: row.get(1)?,
                        permissions: row.get(2)?,
                        harness: row.get(3)?,
                        client: row.get(4)?,
                        machine_set: row.get(5)?,
                        project: row.get(6)?,
                        cwd: row.get(7)?,
                        status: row.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
        })
        .await
        .map_err(store_failed)?;
    row.ok_or_else(|| ToolError::new(NOT_FOUND, format!("no session {session_id:?}")))
}

pub(super) async fn session(hub: &Hub, session_id: &str) -> Result<ToolCtx, ToolError> {
    let row = session_row(hub, session_id).await?;
    let permissions: BTreeSet<String> =
        stored_json(session_id, "permissions", &row.permissions)?;
    let others: Vec<StoredMachine> = stored_json(session_id, "machine_set", &row.machine_set)?;
    let home = MachineDir {
        name: row.client,
        cwd: row.cwd,
    };
    let others = others
        .into_iter()
        .map(|machine| MachineDir {
            name: machine.name,
            cwd: machine.cwd,
        })
        .collect();
    Ok(ToolCtx {
        session_id: session_id.to_string(),
        machine_set: MachineSet::new(home, others)?,
        permissions,
    })
}
