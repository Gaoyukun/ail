use std::collections::BTreeSet;

use ail_config::UNKNOWN_CLIENT;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

pub const CLIENT_OFFLINE: &str = "CLIENT_OFFLINE";
const WINDOWS: &str = "windows";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineDir {
    pub name: String,
    pub cwd: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placement {
    pub cwd: Option<String>,
    pub machines: Option<Vec<MachineDir>>,
}

pub(crate) fn others(
    ctx: &Ctx<'_>,
    client: &str,
    project: Option<&str>,
    placement: &Placement,
) -> Result<Vec<MachineDir>, EngineError> {
    if let Some(cwd) = &placement.cwd {
        if let Some(project) = project {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("a session works either in project {project} or in cwd {cwd:?}, not both"),
            ));
        }
        absolute(ctx, client, cwd)?;
    }
    let Some(listed) = &placement.machines else {
        return Ok(ctx.online.iter().filter(|machine| machine.name != client).cloned().collect());
    };
    let mut seen = BTreeSet::new();
    for machine in listed {
        if machine.name == client {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("machines lists {client}, the session's own machine; it takes only the other machines"),
            ));
        }
        if !seen.insert(machine.name.as_str()) {
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("machines lists {} more than once", machine.name),
            ));
        }
    }
    for machine in listed {
        absolute(ctx, &machine.name, &machine.cwd)?;
        if !ctx.online.iter().any(|online| online.name == machine.name) {
            return Err(EngineError::new(
                CLIENT_OFFLINE,
                format!("client {} is not connected, so it cannot join the session's machines", machine.name),
            ));
        }
    }
    Ok(listed.clone())
}

fn absolute(ctx: &Ctx<'_>, client: &str, dir: &str) -> Result<(), EngineError> {
    let os: String = ctx
        .tx
        .query_row(
            "SELECT os FROM clients WHERE name = ?1 AND state != 'left'",
            params![client],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| EngineError::new(UNKNOWN_CLIENT, format!("no joined client named {client}")))?;
    let absolute = if os == WINDOWS {
        windows_absolute(dir)
    } else {
        dir.starts_with('/')
    };
    if absolute {
        Ok(())
    } else {
        Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("{dir:?} is not an absolute path on {client} ({os})"),
        ))
    }
}

fn windows_absolute(dir: &str) -> bool {
    let bytes = dir.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    drive || dir.starts_with("\\\\") || dir.starts_with("//")
}
