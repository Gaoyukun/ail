use std::path::Path;
use std::sync::Arc;

use ail_engine::zones::reports::{Carrier, ReportsCommand, ReportsReply};
use ail_engine::{Actor, Command, Reply};
use ail_proto::{PROTO_DECODE_ERROR, sha256_hex};
use ail_tools::{COPY_HASH_MISMATCH, ToolCtx, ToolError, ToolOutput};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::{DIR, File, INVALID_ARGUMENT, KIT_ORIGIN, Kind, ask, page, safe};
use crate::hub::Hub;
use crate::zones::tools::{decoded, linked, read_chunk, read_listing, resolve, transfer_id};
use crate::zones::{Tools, announce_reply};

const REVIEW: &str = "report_review";
const PRESENT: &str = "report_present";
const REVIEW_PARAMS: [&str; 5] = ["action", "title", "path", "entry", "question"];
const PRESENT_PARAMS: [&str; 3] = ["path", "title", "entry"];
const FILES_MAX_BYTES: u64 = 64 * 1024 * 1024;
const STAGING: &str = ".staging-";
const IO: &str = "IO";

pub(super) fn tools() -> Tools {
    vec![(REVIEW, report_review), (PRESENT, report_present)]
}

fn report_review<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { rejected(hub, ctx, REVIEW, review(hub, ctx, &args).await) })
}

fn report_present<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { rejected(hub, ctx, PRESENT, present(hub, ctx, &args).await) })
}

fn rejected(hub: &Hub, ctx: &ToolCtx, tool: &str, result: Result<ToolOutput, ToolError>) -> Result<ToolOutput, ToolError> {
    if let Err(err) = &result {
        tracing::warn!(
            event = "report.rejected",
            instance = %hub.instance(),
            session_id = %ctx.session_id,
            code = %err.code,
            tool,
            detail = %err.message,
        );
    }
    result
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, message)
}

fn known(tool: &str, args: &Map<String, Value>, params: &[&str]) -> Result<(), ToolError> {
    match args.keys().find(|key| !params.contains(&key.as_str())) {
        Some(unknown) => Err(invalid(format!("unknown parameter {unknown:?}; {tool} takes {params:?}"))),
        None => Ok(()),
    }
}

fn text(args: &Map<String, Value>, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(other) => Err(invalid(format!("{key} must be a string, not {other}"))),
    }
}

fn required(tool: &str, args: &Map<String, Value>, key: &str) -> Result<String, ToolError> {
    text(args, key)?.ok_or_else(|| invalid(format!("{tool} needs {key}")))
}

async fn review(hub: &Arc<Hub>, ctx: &ToolCtx, args: &Map<String, Value>) -> Result<ToolOutput, ToolError> {
    known(REVIEW, args, &REVIEW_PARAMS)?;
    match text(args, "action")?.as_deref() {
        None | Some("push") => {}
        Some("withdraw") => {
            if let Some(other) = args.keys().find(|key| key.as_str() != "action") {
                return Err(invalid(format!("{REVIEW} withdraw takes no {other}")));
            }
            return apply(hub, ctx, ReportsCommand::Withdraw).await;
        }
        Some(other) => return Err(invalid(format!("action must be push or withdraw, not {other:?}"))),
    }
    let title = text(args, "title")?;
    let entry = text(args, "entry")?;
    match (text(args, "path")?, args.get("question")) {
        (Some(path), None) => {
            let title = title.ok_or_else(|| invalid(format!("{REVIEW} with path needs title")))?;
            let pulled = pull(hub, ctx, Kind::Review, &path, entry.as_deref()).await?;
            let carrier = Carrier::Page {
                html_path: pulled.html_path,
                entry: pulled.entry,
            };
            apply(hub, ctx, ReportsCommand::Review { title, carrier }).await
        }
        (None, Some(Value::Object(question))) => {
            if entry.is_some() {
                return Err(invalid(format!("{REVIEW} takes entry with path, not with question")));
            }
            let source = Value::Object(question.clone()).to_string();
            let read = ask::read(&source)?;
            let title = title.unwrap_or(read.title);
            let carrier = Carrier::Question(source);
            apply(hub, ctx, ReportsCommand::Review { title, carrier }).await
        }
        (None, Some(other)) => Err(invalid(format!("question must be a JSON object, not {other}"))),
        _ => Err(invalid(format!("{REVIEW} push takes exactly one of path and question"))),
    }
}

async fn present(hub: &Arc<Hub>, ctx: &ToolCtx, args: &Map<String, Value>) -> Result<ToolOutput, ToolError> {
    known(PRESENT, args, &PRESENT_PARAMS)?;
    let path = required(PRESENT, args, "path")?;
    let title = required(PRESENT, args, "title")?;
    let entry = text(args, "entry")?;
    let pulled = pull(hub, ctx, Kind::Presentation, &path, entry.as_deref()).await?;
    let command = ReportsCommand::Present {
        title,
        html_path: pulled.html_path,
        entry: pulled.entry,
    };
    apply(hub, ctx, command).await
}

async fn apply(hub: &Arc<Hub>, ctx: &ToolCtx, command: ReportsCommand) -> Result<ToolOutput, ToolError> {
    let actor = Actor::Session(ctx.session_id.clone());
    let reply = hub
        .domain()
        .apply_and_dispatch(hub, actor, Command::Reports(command))
        .await
        .map_err(|err| ToolError::new(&err.code, err.message))?;
    announce_reply(hub, &reply);
    let output = match reply {
        Reply::Reports(ReportsReply::Pushed {
            report_id,
            version,
            dedup_hit,
            ..
        }) => json!({ "report_id": report_id, "version": version, "dedup_hit": dedup_hit }),
        Reply::Reports(ReportsReply::Withdrawn { report_id, version, .. }) => {
            json!({ "report_id": report_id, "version": version, "state": "withdrawn" })
        }
        other => panic!("the engine answered a report push with {other:?}"),
    };
    Ok(ToolOutput::text(output.to_string()))
}

struct Pulled {
    html_path: String,
    entry: String,
}

async fn place(staging: &Path, target: &Path) -> Result<(), ToolError> {
    if tokio::fs::try_exists(target).await.map_err(|e| io(target, e))? {
        return tokio::fs::remove_dir_all(staging).await.map_err(|e| io(staging, e));
    }
    tokio::fs::rename(staging, target).await.map_err(|e| {
        ToolError::new(IO, format!("rename {} to {}: {e}", staging.display(), target.display()))
    })
}

async fn dropped(staging: &Path, err: ToolError) -> ToolError {
    match tokio::fs::remove_dir_all(staging).await {
        Ok(()) => err,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => err,
        Err(e) => ToolError::new(
            &err.code,
            format!("{}; removing {} failed too: {e}", err.message, staging.display()),
        ),
    }
}

fn io(path: &Path, err: std::io::Error) -> ToolError {
    ToolError::new(IO, format!("{}: {err}", path.display()))
}

async fn pull(hub: &Hub, ctx: &ToolCtx, kind: Kind, raw: &str, entry: Option<&str>) -> Result<Pulled, ToolError> {
    let host = ctx.machine_set.home();
    let cwd = ctx
        .machine_set
        .cwd(host)
        .unwrap_or_else(|| panic!("the home machine {host} is in its machine set"));
    let path = resolve(cwd, raw)?;
    let link = linked(hub, host).await?;
    let id = transfer_id()?;
    let listing = read_listing(&link, host, &id, &path).await?;
    let (root, names) = if listing.dir {
        (path.clone(), listing.files)
    } else {
        match path.rsplit_once('/') {
            Some((parent, name)) => (parent.to_string(), vec![name.to_string()]),
            None => return Err(invalid(format!("{path} names no file inside a directory"))),
        }
    };
    if names.is_empty() {
        return Err(invalid(format!("{host}:{path} holds no file to push")));
    }
    if let Some(name) = names.iter().find(|name| !safe(name)) {
        return Err(invalid(format!("{host}:{path} holds a file named {name:?}, which a report cannot serve")));
    }
    let reports = hub.store().data_dir().join(DIR);
    let staging = reports.join(format!("{STAGING}{id}"));
    let pulled = fetch(&link, host, &id, &root, &names, &staging).await;
    let checked = pulled.and_then(|files| {
        let entry = page::entry(&files, entry)?;
        Ok((files, entry))
    });
    let (files, entry) = match checked {
        Ok(checked) => checked,
        Err(err) => return Err(dropped(&staging, err).await),
    };
    let page_path = staging.join(&entry);
    let checked = match tokio::fs::read(&page_path).await {
        Ok(bytes) => page::check(kind, &String::from_utf8_lossy(&bytes), &entry, KIT_ORIGIN),
        Err(err) => Err(io(&page_path, err)),
    };
    if let Err(err) = checked {
        return Err(dropped(&staging, err).await);
    }
    let listed: Vec<Value> = files.iter().map(|file| json!([file.path, file.sha256])).collect();
    let digest = sha256_hex(Value::Array(listed).to_string().as_bytes());
    if let Err(err) = place(&staging, &reports.join(&digest)).await {
        return Err(dropped(&staging, err).await);
    }
    Ok(Pulled {
        html_path: format!("{DIR}/{digest}"),
        entry,
    })
}

async fn fetch(
    link: &ail_proto::Link,
    host: &str,
    id: &str,
    root: &str,
    names: &[String],
    staging: &Path,
) -> Result<Vec<File>, ToolError> {
    let mut total = 0u64;
    let mut files = Vec::with_capacity(names.len());
    for name in names {
        let source = format!("{root}/{name}");
        let mut bytes = Vec::new();
        let sha256 = loop {
            let chunk = read_chunk(link, host, id, &source, bytes.len() as u64).await?;
            let data = decoded(host, &chunk.data)?;
            if chunk.eof != chunk.sha256.is_some() || (!chunk.eof && data.is_empty()) {
                return Err(ToolError::new(
                    PROTO_DECODE_ERROR,
                    format!(
                        "{host} answered offset {} of {source} with {} bytes, eof {} and SHA-256 {:?}",
                        bytes.len(),
                        data.len(),
                        chunk.eof,
                        chunk.sha256
                    ),
                ));
            }
            total += data.len() as u64;
            if total > FILES_MAX_BYTES {
                return Err(invalid(format!(
                    "the report files under {host}:{root} pass {FILES_MAX_BYTES} bytes"
                )));
            }
            bytes.extend_from_slice(&data);
            if let Some(sha256) = chunk.sha256 {
                break sha256;
            }
        };
        let actual = sha256_hex(&bytes);
        if actual != sha256 {
            return Err(ToolError::new(
                COPY_HASH_MISMATCH,
                format!("{host}:{source} arrived with SHA-256 {actual}, but {host} sent {sha256}"),
            ));
        }
        let target = staging.join(name);
        let parent = target.parent().unwrap_or(staging);
        tokio::fs::create_dir_all(parent).await.map_err(|e| io(parent, e))?;
        tokio::fs::write(&target, &bytes).await.map_err(|e| io(&target, e))?;
        files.push(File {
            path: name.clone(),
            sha256: actual,
        });
    }
    Ok(files)
}
