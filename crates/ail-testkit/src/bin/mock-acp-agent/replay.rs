use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Fallible;

#[derive(Deserialize)]
struct Frame {
    direction: String,
    message: Value,
}

#[derive(Default, Deserialize, Serialize)]
struct Cursor {
    next: usize,
    processes: u32,
    mismatch: Option<String>,
}

pub fn run(recording: &Path, state: &Path) -> Fallible<()> {
    let frames = fs::read_to_string(recording)?
        .lines()
        .map(serde_json::from_str::<Frame>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut cursor = if state.exists() {
        serde_json::from_slice(&fs::read(state)?)?
    } else {
        Cursor::default()
    };
    if frames
        .get(cursor.next)
        .and_then(|frame| frame.message.get("method"))
        .and_then(Value::as_str)
        != Some("initialize")
    {
        return Err(format!(
            "replay process must start at an initialize frame, after frame {}",
            cursor.next
        )
        .into());
    }
    cursor.processes += 1;
    save(state, &cursor)?;
    let workspace = std::env::current_dir()?;
    let mut input = io::stdin().lock().lines();
    let mut output = io::stdout().lock();
    let mut pending = HashMap::new();
    while let Some(frame) = frames.get(cursor.next) {
        if frame.direction != "outbound" {
            return Err(format!("expected outbound at frame {}", cursor.next + 1).into());
        }
        let Some(line) = input.next().transpose()? else {
            if frame.message.get("method").and_then(Value::as_str) != Some("initialize") {
                return Err(format!("client closed before frame {}", cursor.next + 1).into());
            }
            break;
        };
        let received: Value = serde_json::from_str(&line)?;
        let mut expected = frame.message.clone();
        if expected.get("method").is_some()
            && let Some(recorded) = expected.get("id")
            && let Some(id) = received
                .get("id")
                .filter(|id| id.is_string() || id.is_number())
        {
            pending.insert(recorded.to_string(), id.clone());
            expected["id"] = id.clone();
        }
        if let Some(diff) = mismatch(&expected, &received, "$", &workspace) {
            let error = format!("frame {}: {diff}", cursor.next + 1);
            cursor.mismatch = Some(error.clone());
            save(state, &cursor)?;
            return Err(error.into());
        }
        cursor.next += 1;
        let inbound_start = cursor.next;
        while frames
            .get(cursor.next)
            .is_some_and(|frame| frame.direction == "inbound")
        {
            cursor.next += 1;
        }
        save(state, &cursor)?;
        for frame in &frames[inbound_start..cursor.next] {
            let mut message = frame.message.clone();
            if message.get("method").is_none()
                && let Some(id) = message.get("id")
            {
                message["id"] = pending
                    .remove(&id.to_string())
                    .ok_or_else(|| format!("unknown response ID {id}"))?;
            }
            inject_workspace(&mut message, &workspace);
            writeln!(output, "{message}")?;
        }
        output.flush()?;
    }
    Ok(())
}

fn save(path: &Path, cursor: &Cursor) -> Fallible<()> {
    fs::write(path, serde_json::to_vec(cursor)?)?;
    Ok(())
}

fn mismatch(expected: &Value, actual: &Value, field: &str, workspace: &Path) -> Option<String> {
    match (expected, actual) {
        (Value::String(expected), Value::String(actual)) if expected == "<any>" => actual
            .is_empty()
            .then(|| format!("{field}: expected a nonempty value")),
        (Value::String(expected), Value::String(actual)) if expected == "<workspace>" => {
            (PathBuf::from(actual).components().collect::<PathBuf>() != workspace)
                .then(|| format!("{field}: expected workspace, received {actual:?}"))
        }
        (Value::Array(expected), Value::Array(actual)) if expected.len() == actual.len() => {
            expected
                .iter()
                .zip(actual)
                .enumerate()
                .find_map(|(index, (expected, actual))| {
                    mismatch(expected, actual, &format!("{field}[{index}]"), workspace)
                })
        }
        (Value::Object(expected), Value::Object(actual)) => expected
            .iter()
            .find_map(|(key, expected)| {
                let field = format!("{field}.{key}");
                match actual.get(key) {
                    Some(actual) => mismatch(expected, actual, &field, workspace),
                    None => Some(format!("{field}: missing field")),
                }
            })
            .or_else(|| {
                actual
                    .keys()
                    .find(|key| !expected.contains_key(*key))
                    .map(|key| format!("{field}.{key}: unexpected field"))
            }),
        _ if expected == actual => None,
        _ => Some(format!("{field}: expected {expected}, received {actual}")),
    }
}

fn inject_workspace(value: &mut Value, workspace: &Path) {
    match value {
        Value::String(s) if s.contains("<workspace>") => {
            *s = s.replace("<workspace>", &workspace.to_string_lossy())
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| inject_workspace(item, workspace)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|value| inject_workspace(value, workspace)),
        _ => {}
    }
}
