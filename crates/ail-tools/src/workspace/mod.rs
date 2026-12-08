mod document;
mod media;
mod search;
mod view;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, anyhow};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::ctx::ToolCtx;
use crate::host::{MediaReader, ToolHost};
use crate::output::{ToolError, ToolOutput};

pub(crate) const WAIT_LIMIT: Duration = Duration::from_secs(45);
pub(crate) const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub(crate) const NOT_FOUND: &str = "NOT_FOUND";
pub(crate) const FILE_ERROR: &str = "FILE_ERROR";
pub(crate) const TOOL_TIMEOUT: &str = "TOOL_TIMEOUT";
const NOTE_ROOM: usize = 400;

pub(crate) async fn call(
    host: &ToolHost,
    ctx: &ToolCtx,
    tool: &'static str,
    args: Map<String, Value>,
    max_bytes: usize,
) -> Result<ToolOutput, ToolError> {
    let cwd = ctx.cwd().to_path_buf();
    let media = host.media_reader(&ctx.session_id);
    let work = tokio::task::spawn_blocking(move || execute(tool, &cwd, args, max_bytes, media.as_ref()));
    match tokio::time::timeout(WAIT_LIMIT, work).await {
        Ok(joined) => joined.expect("file tool worker panicked"),
        Err(_) => Err(ToolError::new(
            TOOL_TIMEOUT,
            format!("{tool} did not finish within {} seconds", WAIT_LIMIT.as_secs()),
        )),
    }
}

fn execute(
    tool: &str,
    cwd: &Path,
    args: Map<String, Value>,
    max_bytes: usize,
    media: Option<&MediaReader>,
) -> Result<ToolOutput, ToolError> {
    let budget = max_bytes - NOTE_ROOM;
    let outcome = match tool {
        "view" => parse(args).and_then(|args| view::run(cwd, args, budget, media)),
        "grep" => parse(args).and_then(|args| search::grep(cwd, args, budget)),
        "glob" => parse(args).and_then(|args| search::glob(cwd, args, budget)),
        "edit" => parse(args).and_then(|args| document::edit(cwd, args)),
        "write" => parse(args).and_then(|args| document::write(cwd, args)),
        other => unreachable!("{other} is not a workspace file tool"),
    };
    outcome.map_err(|error| {
        let code = if error.is::<Invalid>() {
            INVALID_ARGUMENT
        } else if is_not_found(&error) {
            NOT_FOUND
        } else {
            FILE_ERROR
        };
        ToolError::new(code, format!("{error:#}"))
    })
}

pub(crate) fn parse<T: DeserializeOwned>(arguments: Map<String, Value>) -> anyhow::Result<T> {
    serde_json::from_value(Value::Object(arguments)).map_err(invalid)
}

#[derive(Debug)]
pub(crate) struct Invalid;

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid tool arguments")
    }
}

impl std::error::Error for Invalid {}

pub(crate) fn invalid(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow!(Invalid).context(error.to_string())
}

pub(crate) fn resolve(cwd: &Path, raw: &str) -> anyhow::Result<PathBuf> {
    if raw.is_empty() {
        return Err(invalid("path must not be empty"));
    }
    if raw == "." {
        return Ok(cwd.to_owned());
    }
    Ok(cwd.join(raw.replace('\\', "/")))
}

fn display(cwd: &Path, path: &Path) -> String {
    let name = path.strip_prefix(cwd).unwrap_or(path).to_string_lossy();
    if name.is_empty() {
        ".".into()
    } else {
        name.replace('\\', "/")
    }
}

fn read(path: &Path, name: &str) -> anyhow::Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("checking {name:?}"))?;
    if !metadata.is_file() {
        return Err(invalid(format!("{name:?} is not a regular file")));
    }
    fs::read(path).with_context(|| format!("reading {name:?}"))
}

fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn limit(value: Option<usize>, default: usize) -> anyhow::Result<usize> {
    match value {
        Some(0) => Err(invalid("limit must be at least 1")),
        value => Ok(value.unwrap_or(default)),
    }
}

pub(crate) fn truncate(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

fn spill_text(text: &str) -> anyhow::Result<String> {
    let mut file = tempfile::Builder::new()
        .prefix("ail-output-")
        .suffix(".txt")
        .tempfile()
        .context("creating temporary tool output file")?;
    let path = file.path().to_string_lossy().replace('\\', "/");
    file.write_all(text.as_bytes())
        .with_context(|| format!("writing full tool output to {path:?}"))?;
    file.keep()
        .with_context(|| format!("keeping full tool output at {path:?}"))?;
    Ok(path)
}
