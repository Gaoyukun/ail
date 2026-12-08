use std::sync::Arc;
use std::time::Duration;

use ail_proto::fam::tool::{Chunk, CopyRead, CopyWrite};
use ail_proto::{Link, Msg, PROTO_DECODE_ERROR, ProtoError, hex, sha256_hex};
use ail_tools::{
    AUTHZ_DENIED, COPY_HASH_MISMATCH, COPY_MAX_BYTES, COPY_WAIT_DEFAULT_S, COPY_WAIT_MAX_S, CopyListing, ToolCtx,
    ToolError, ToolOutput, copy_dir_path,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::hub::{Hub, INVALID_ARGUMENT};
use crate::zones::Tools;

const TOOL: &str = "copy";
const TOOL_TIMEOUT: &str = "TOOL_TIMEOUT";
const DISCARD_LIMIT: Duration = Duration::from_secs(5);
const SHOWN_OMITTED: usize = 5;
const ELIDED: &str = " … ";
const ID_BYTES: usize = 16;

pub(super) fn tools() -> Tools {
    vec![(TOOL, copy)]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyArgs {
    from_host: String,
    from_path: String,
    to_host: String,
    to_path: String,
    wait_s: Option<u64>,
}

struct End {
    host: String,
    path: String,
    link: Link,
}

impl End {
    fn shown(&self) -> String {
        format!("{}:{}", self.host, self.path)
    }
}

fn copy<'a>(
    hub: &'a Arc<Hub>,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move { run(hub, ctx, args).await.map_err(|err| err.bounded(COPY_MAX_BYTES)) })
}

async fn run(hub: &Arc<Hub>, ctx: &ToolCtx, args: Map<String, Value>) -> Result<ToolOutput, ToolError> {
    let args: CopyArgs = serde_json::from_value(Value::Object(args))
        .map_err(|e| ToolError::new(INVALID_ARGUMENT, format!("copy arguments: {e}")))?;
    let wait_s = match args.wait_s {
        None => COPY_WAIT_DEFAULT_S,
        Some(wait_s) if (1..=COPY_WAIT_MAX_S).contains(&wait_s) => wait_s,
        Some(other) => {
            return Err(ToolError::new(
                INVALID_ARGUMENT,
                format!("wait_s must be 1 to {COPY_WAIT_MAX_S}, not {other}"),
            ));
        }
    };
    let from_cwd = machine_dir(hub, ctx, &args.from_host)?;
    let to_cwd = machine_dir(hub, ctx, &args.to_host)?;
    let from = End {
        path: resolve(from_cwd, &args.from_path)?,
        link: linked(hub, &args.from_host).await?,
        host: args.from_host,
    };
    let mut to_path = resolve(to_cwd, &args.to_path)?;
    if args.to_path.ends_with(['/', '\\']) {
        let name = from
            .path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !["", ".", ".."].contains(name))
            .ok_or_else(|| {
                ToolError::new(
                    INVALID_ARGUMENT,
                    format!("{} has no name to place inside {}", from.shown(), args.to_path),
                )
            })?;
        to_path = format!("{to_path}/{name}");
    }
    let to = End {
        path: to_path,
        link: linked(hub, &args.to_host).await?,
        host: args.to_host,
    };
    let mut transfer = Transfer {
        id: transfer_id()?,
        from: &from,
        to: &to,
        files: 0,
        dirs: 0,
        bytes: 0,
        omitted: Vec::new(),
    };
    let finished = tokio::time::timeout(Duration::from_secs(wait_s), transfer.run()).await;
    let failure = match finished {
        Ok(Ok(())) => return Ok(ToolOutput::text(fit(transfer.summary()))),
        Ok(Err(failure)) => failure,
        Err(_) => ToolError::new(
            TOOL_TIMEOUT,
            format!("wait_s of {wait_s} s ran out; retry with a larger wait_s or copy in smaller parts"),
        ),
    };
    let discarded = transfer.discard().await;
    tracing::warn!(
        event = "tool.copy_failed",
        instance = %hub.instance(),
        session_id = %ctx.session_id,
        transfer_id = %transfer.id,
        from = %from.shown(),
        to = %to.shown(),
        code = %failure.code,
        files = transfer.files,
        bytes = transfer.bytes,
        detail = %failure.message,
        discard = %discarded,
    );
    Err(ToolError::new(
        &failure.code,
        format!(
            "copying {} to {} stopped after {} files and {} bytes: {}{discarded}",
            from.shown(),
            to.shown(),
            transfer.files,
            transfer.bytes,
            failure.message
        ),
    ))
}

fn machine_dir<'a>(hub: &Hub, ctx: &'a ToolCtx, host: &str) -> Result<&'a str, ToolError> {
    ctx.machine_set.cwd(host).ok_or_else(|| {
        let reason = format!(
            "host {host} is not in this session's machine set {:?}",
            ctx.machine_set.names()
        );
        tracing::warn!(
            event = "mcp.authz_denied",
            instance = %hub.instance(),
            session_id = %ctx.session_id,
            tool = TOOL,
            reason = %reason,
        );
        ToolError::new(AUTHZ_DENIED, reason)
    })
}

pub(crate) async fn linked(hub: &Hub, host: &str) -> Result<Link, ToolError> {
    hub.link(host).await.map_err(|err| at(host, err))
}

fn at(host: &str, err: ProtoError) -> ToolError {
    ToolError::new(&err.code, format!("{host}: {}", err.message))
}

pub(crate) fn resolve(cwd: &str, raw: &str) -> Result<String, ToolError> {
    if raw.is_empty() {
        return Err(ToolError::new(INVALID_ARGUMENT, "copy paths must not be empty"));
    }
    let raw = raw.replace('\\', "/");
    let absolute = raw.starts_with('/')
        || matches!(raw.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic());
    let path = match (absolute, raw.as_str()) {
        (true, _) => raw,
        (false, ".") => cwd.to_string(),
        (false, relative) => format!("{}/{relative}", cwd.trim_end_matches(['/', '\\'])),
    };
    Ok(path.trim_end_matches(['/', '\\']).to_string())
}

fn join(root: &str, relative: &str) -> String {
    format!("{root}/{relative}")
}

pub(crate) fn transfer_id() -> Result<String, ToolError> {
    let mut bytes = [0u8; ID_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|e| ToolError::new("IO", format!("draw a random copy transfer id: {e}")))?;
    Ok(format!("cp_{}", hex(&bytes)))
}

pub(crate) fn decoded(host: &str, data: &str) -> Result<Vec<u8>, ToolError> {
    STANDARD.decode(data).map_err(|e| {
        ToolError::new(
            PROTO_DECODE_ERROR,
            format!("{host} sent copy data that is not base64: {e}"),
        )
    })
}

pub(crate) async fn read_listing(link: &Link, host: &str, transfer_id: &str, path: &str) -> Result<CopyListing, ToolError> {
    let path = copy_dir_path(path);
    let chunk = read_chunk(link, host, transfer_id, &path, 0).await?;
    let Some(sha256) = chunk.sha256.as_deref().filter(|_| chunk.eof) else {
        return Err(ToolError::new(
            PROTO_DECODE_ERROR,
            format!("{host} sent the listing of {path} without eof and its SHA-256"),
        ));
    };
    let data = decoded(host, &chunk.data)?;
    let actual = sha256_hex(&data);
    if actual != sha256 {
        return Err(ToolError::new(
            COPY_HASH_MISMATCH,
            format!("the listing of {path} arrived with SHA-256 {actual}, but {host} sent {sha256}"),
        ));
    }
    serde_json::from_slice(&data).map_err(|e| {
        ToolError::new(
            PROTO_DECODE_ERROR,
            format!("{host} sent no copy listing for {path}: {e}"),
        )
    })
}

pub(crate) async fn read_chunk(link: &Link, host: &str, transfer_id: &str, path: &str, offset: u64) -> Result<Chunk, ToolError> {
    let read = CopyRead {
        transfer_id: transfer_id.to_string(),
        path: path.to_string(),
        offset,
    };
    let msg = Msg::new("tool", "copy_read", read).map_err(|e| at(host, e))?;
    let chunk: Chunk = link
        .request(msg)
        .await
        .and_then(|reply| reply.parse())
        .map_err(|e| at(host, e))?;
    if chunk.transfer_id != transfer_id || chunk.offset != offset {
        return Err(ToolError::new(
            PROTO_DECODE_ERROR,
            format!(
                "{host} answered a read of {path} at {offset} in transfer {transfer_id} with offset {} of transfer {}",
                chunk.offset, chunk.transfer_id
            ),
        ));
    }
    Ok(chunk)
}

fn fit(text: String) -> String {
    if text.len() <= COPY_MAX_BYTES {
        return text;
    }
    let keep = COPY_MAX_BYTES - ELIDED.len();
    let head = text.floor_char_boundary(keep / 2);
    let mut tail = text.len() - (keep - head);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}{ELIDED}{}", &text[..head], &text[tail..])
}

struct Transfer<'a> {
    id: String,
    from: &'a End,
    to: &'a End,
    files: u64,
    dirs: u64,
    bytes: u64,
    omitted: Vec<String>,
}

impl Transfer<'_> {
    async fn run(&mut self) -> Result<(), ToolError> {
        let (from, to) = (self.from, self.to);
        let listing = self.listing().await?;
        self.omitted = listing.omitted;
        if !listing.dir {
            return self.file(&from.path, &to.path).await;
        }
        self.make_dir(&to.path).await?;
        for dir in &listing.dirs {
            self.make_dir(&join(&to.path, dir)).await?;
        }
        for file in &listing.files {
            self.file(&join(&from.path, file), &join(&to.path, file)).await?;
        }
        Ok(())
    }

    async fn listing(&self) -> Result<CopyListing, ToolError> {
        read_listing(&self.from.link, &self.from.host, &self.id, &self.from.path).await
    }

    async fn file(&mut self, source: &str, target: &str) -> Result<(), ToolError> {
        let host = &self.from.host;
        let mut offset = 0;
        loop {
            let chunk = self.read(source, offset).await?;
            let len = decoded(host, &chunk.data)?.len() as u64;
            if chunk.eof != chunk.sha256.is_some() || (!chunk.eof && len == 0) {
                return Err(ToolError::new(
                    PROTO_DECODE_ERROR,
                    format!(
                        "{host} answered offset {offset} of {source} with {len} bytes, eof {} and SHA-256 {:?}",
                        chunk.eof, chunk.sha256
                    ),
                ));
            }
            self.write(CopyWrite {
                transfer_id: self.id.clone(),
                path: target.to_string(),
                offset,
                data: chunk.data,
                eof: chunk.eof,
                sha256: chunk.sha256,
            })
            .await?;
            offset += len;
            self.bytes += len;
            if chunk.eof {
                self.files += 1;
                return Ok(());
            }
        }
    }

    async fn make_dir(&mut self, path: &str) -> Result<(), ToolError> {
        self.write(CopyWrite {
            transfer_id: self.id.clone(),
            path: copy_dir_path(path),
            offset: 0,
            data: String::new(),
            eof: true,
            sha256: None,
        })
        .await?;
        self.dirs += 1;
        Ok(())
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Chunk, ToolError> {
        read_chunk(&self.from.link, &self.from.host, &self.id, path, offset).await
    }

    async fn write(&self, write: CopyWrite) -> Result<(), ToolError> {
        let host = &self.to.host;
        let msg = Msg::new("tool", "copy_write", write).map_err(|e| at(host, e))?;
        self.to.link.request(msg).await.map(drop).map_err(|e| at(host, e))
    }

    async fn discard(&self) -> String {
        let host = &self.to.host;
        if self.to.link.is_closed() {
            return String::new();
        }
        let discard = CopyWrite {
            transfer_id: self.id.clone(),
            path: self.to.path.clone(),
            offset: 0,
            data: String::new(),
            eof: true,
            sha256: None,
        };
        match tokio::time::timeout(DISCARD_LIMIT, self.write(discard)).await {
            Ok(Ok(())) => String::new(),
            Ok(Err(err)) => format!("; discarding the staged file on {host} failed too: {err}"),
            Err(_) => format!(
                "; {host} did not confirm discarding its staged file within {} s",
                DISCARD_LIMIT.as_secs()
            ),
        }
    }

    fn summary(&self) -> String {
        let mut text = format!(
            "Copied {} to {}: {} files, {} directories, {} bytes; every file's SHA-256 matched on {}.",
            self.from.shown(),
            self.to.shown(),
            self.files,
            self.dirs,
            self.bytes,
            self.to.host
        );
        if !self.omitted.is_empty() {
            let shown: Vec<&str> = self.omitted.iter().take(SHOWN_OMITTED).map(String::as_str).collect();
            let more = if self.omitted.len() > SHOWN_OMITTED { ", …" } else { "" };
            text.push_str(&format!(
                "\nSkipped {} entries that are neither regular files nor directories (symlinks and the like): {}{more}",
                self.omitted.len(),
                shown.join(", ")
            ));
        }
        text
    }
}
