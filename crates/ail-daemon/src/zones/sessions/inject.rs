use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use ail_proto::ErrBody;
use ail_proto::fam::session as wire;
use serde_json::{Value, json};

use crate::daemon::Running;
use crate::error::{INVALID_ARGUMENT, IO};

const OVER_BUDGET: &str = "OVER_BUDGET";
const FILE_BUDGET: &str = "file";
const TOTAL_BUDGET: &str = "total";

enum Source {
    Given(String),
    Disk(PathBuf),
}

struct Pointer {
    path: String,
    bytes: u64,
    limit: u64,
    budget: &'static str,
}

impl Pointer {
    fn json(&self) -> Value {
        json!({ "path": self.path, "bytes": self.bytes, "limit": self.limit, "budget": self.budget })
    }
}

#[derive(Default)]
struct Assembled {
    files: Vec<Value>,
    labels: Vec<String>,
    hits: Vec<String>,
    skipped: Vec<String>,
    over_budget: Vec<Pointer>,
    bytes: u64,
}

fn len(text: &str) -> u64 {
    u64::try_from(text.len()).expect("a text length fits in u64")
}

fn plain(path: &str) -> Result<&Path, ErrBody> {
    let parsed = Path::new(path);
    if path.is_empty() || !parsed.components().all(|part| matches!(part, Component::Normal(_))) {
        return Err(ErrBody::new(
            INVALID_ARGUMENT,
            format!("context file {path:?} is not a plain relative path"),
        ));
    }
    Ok(parsed)
}

fn find(dir: &Path, file: &wire::InjectFile) -> Result<Option<(Source, u64)>, ErrBody> {
    if let Some(text) = &file.text {
        return Ok(Some((Source::Given(text.clone()), len(text))));
    }
    let full = dir.join(plain(&file.path)?);
    match fs::metadata(&full) {
        Ok(meta) if meta.is_file() => Ok(Some((Source::Disk(full), meta.len()))),
        Ok(_) => Err(ErrBody::new(
            IO,
            format!("context file {} is not a regular file", full.display()),
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ErrBody::new(IO, format!("stat context file {}: {e}", full.display()))),
    }
}

fn read_text(source: Source) -> Result<String, ErrBody> {
    match source {
        Source::Given(text) => Ok(text),
        Source::Disk(full) => {
            let bytes = fs::read(&full)
                .map_err(|e| ErrBody::new(IO, format!("read context file {}: {e}", full.display())))?;
            String::from_utf8(bytes)
                .map_err(|e| ErrBody::new(IO, format!("context file {} is not UTF-8: {e}", full.display())))
        }
    }
}

fn assemble(dir: &Path, inject: &wire::Inject) -> Result<Assembled, ErrBody> {
    let mut out = Assembled::default();
    for file in &inject.files {
        let Some((source, size)) = find(dir, file)? else {
            out.skipped.push(file.path.clone());
            continue;
        };
        let over = if size > inject.file_limit {
            Some((inject.file_limit, FILE_BUDGET))
        } else if out.bytes + size > inject.total_limit {
            Some((inject.total_limit, TOTAL_BUDGET))
        } else {
            None
        };
        if let Some((limit, budget)) = over {
            let pointer = Pointer {
                path: file.path.clone(),
                bytes: size,
                limit,
                budget,
            };
            out.files.push(json!({ "path": file.path, OVER_BUDGET: pointer.json() }));
            out.labels.push(format!("{} ({OVER_BUDGET})", file.path));
            out.over_budget.push(pointer);
            continue;
        }
        let text = read_text(source)?;
        out.bytes += len(&text);
        out.files.push(json!({ "path": file.path, "text": text }));
        out.labels.push(file.path.clone());
        out.hits.push(file.path.clone());
    }
    Ok(out)
}

pub(super) async fn context_block(
    running: &Running,
    session_id: &str,
    dir: &Path,
    inject: wire::Inject,
) -> Result<Option<wire::ChatBlock>, ErrBody> {
    let read_dir = dir.to_path_buf();
    let plan = inject.clone();
    let out = tokio::task::spawn_blocking(move || assemble(&read_dir, &plan))
        .await
        .map_err(|e| ErrBody::new(IO, format!("the context injection task: {e}")))??;
    for pointer in &out.over_budget {
        tracing::warn!(
            event = "context.over_budget",
            instance = %running.config.instance,
            client = %running.hello.client_name,
            session_id,
            path = %pointer.path,
            bytes = pointer.bytes,
            limit = pointer.limit,
            budget = pointer.budget,
        );
    }
    let over_budget: Vec<Value> = out.over_budget.iter().map(Pointer::json).collect();
    let names: Vec<&str> = inject.items.iter().map(|item| item.name.as_str()).collect();
    tracing::info!(
        event = "context.injected",
        instance = %running.config.instance,
        client = %running.hello.client_name,
        session_id,
        dir = %dir.display(),
        hits = %json!(out.hits),
        skipped = %json!(out.skipped),
        over_budget = %json!(over_budget),
        items = %json!(names),
    );
    if out.files.is_empty() && inject.items.is_empty() {
        return Ok(None);
    }
    let bytes = out.bytes + inject.items.iter().map(|item| len(&item.value.to_string())).sum::<u64>();
    let labels: Vec<&str> = out.labels.iter().map(String::as_str).chain(names).collect();
    let items: Vec<Value> = inject
        .items
        .iter()
        .map(|item| json!({ "name": item.name, "value": item.value }))
        .collect();
    Ok(Some(wire::ChatBlock {
        kind: wire::ChatBlockKind::ContextInjection,
        summary: format!("context: {}; {bytes} bytes", labels.join(", ")),
        content: json!({ "files": out.files, "items": items, "bytes": bytes }),
    }))
}
