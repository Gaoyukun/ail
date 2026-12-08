use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ail_proto::fam::tool::{Chunk, CopyRead, CopyWrite};
use ail_proto::hex;
use anyhow::{Context, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::output::ToolError;
use crate::workspace::{INVALID_ARGUMENT, Invalid, NOT_FOUND, invalid};

pub const COPY_CHUNK_BYTES: usize = 1 << 20;
pub const COPY_MAX_BYTES: usize = 2048;
pub const COPY_WAIT_DEFAULT_S: u64 = 30;
pub const COPY_WAIT_MAX_S: u64 = 45;
pub const COPY_HASH_MISMATCH: &str = "COPY_HASH_MISMATCH";
pub const COPY_STAGING_PREFIX: &str = ".ail-copy-";
const COPY_TOO_MANY_FILES: &str = "COPY_TOO_MANY_FILES";
const COPY_OUT_OF_STEP: &str = "COPY_OUT_OF_STEP";
const COPY_FAILED: &str = "COPY_FAILED";
const STAGING_SUFFIX: &str = ".tmp";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyListing {
    pub dir: bool,
    pub dirs: Vec<String>,
    pub files: Vec<String>,
    pub omitted: Vec<String>,
}

pub fn copy_dir_path(path: &str) -> String {
    format!("{}/", path.trim_end_matches(['/', '\\']))
}

fn names_dir(path: &str) -> bool {
    path.ends_with(['/', '\\'])
}

#[derive(Debug)]
struct TooManyFiles;

impl std::fmt::Display for TooManyFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("copy listing too large")
    }
}

impl std::error::Error for TooManyFiles {}

#[derive(Debug)]
struct HashMismatch;

impl std::fmt::Display for HashMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SHA-256 differs from the source's")
    }
}

impl std::error::Error for HashMismatch {}

#[derive(Debug)]
struct OutOfStep;

impl std::fmt::Display for OutOfStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("copy_write does not continue what this transfer staged")
    }
}

impl std::error::Error for OutOfStep {}

fn error_code(error: &anyhow::Error) -> &'static str {
    if error.is::<TooManyFiles>() {
        COPY_TOO_MANY_FILES
    } else if error.is::<HashMismatch>() {
        COPY_HASH_MISMATCH
    } else if error.is::<OutOfStep>() {
        COPY_OUT_OF_STEP
    } else if error.is::<Invalid>() {
        INVALID_ARGUMENT
    } else if error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == ErrorKind::NotFound)
    {
        NOT_FOUND
    } else {
        COPY_FAILED
    }
}

fn failed(error: anyhow::Error) -> ToolError {
    ToolError::new(error_code(&error), format!("{error:#}"))
}

fn absolute(raw: &str) -> Result<PathBuf> {
    let path: PathBuf = Path::new(raw).components().collect();
    if !path.is_absolute() {
        return Err(invalid(format!("copy paths reach this machine resolved, and {raw:?} is not absolute")));
    }
    Ok(path)
}

pub fn copy_read(read: &CopyRead) -> Result<Chunk, ToolError> {
    let path = absolute(&read.path).map_err(failed)?;
    let (data, sha256) = match names_dir(&read.path) {
        true => listed(&path, read.offset),
        false => chunk(&path, read.offset),
    }
    .map_err(failed)?;
    Ok(Chunk {
        transfer_id: read.transfer_id.clone(),
        offset: read.offset,
        data: STANDARD.encode(&data),
        eof: sha256.is_some(),
        sha256,
    })
}

fn listed(root: &Path, offset: u64) -> Result<(Vec<u8>, Option<String>)> {
    if offset != 0 {
        return Err(invalid(format!("the listing of {} is read whole, not from offset {offset}", root.display())));
    }
    let meta = fs::metadata(root).with_context(|| format!("checking {}", root.display()))?;
    let mut listing = CopyListing {
        dir: meta.is_dir(),
        dirs: Vec::new(),
        files: Vec::new(),
        omitted: Vec::new(),
    };
    if listing.dir {
        walk(root, root, &mut listing)?;
    } else if !meta.is_file() {
        return Err(invalid(format!("{} is neither a regular file nor a directory", root.display())));
    }
    let data = serde_json::to_vec(&listing).expect("a copy listing encodes");
    if data.len() > COPY_CHUNK_BYTES {
        return Err(anyhow!(TooManyFiles).context(format!(
            "{} holds {} files and {} directories, whose listing of {} bytes is over the {COPY_CHUNK_BYTES}-byte chunk; copy its subdirectories one by one",
            root.display(),
            listing.files.len(),
            listing.dirs.len(),
            data.len()
        )));
    }
    let sha256 = hex(&Sha256::digest(&data)[..]);
    Ok((data, Some(sha256)))
}

fn walk(root: &Path, dir: &Path, listing: &mut CopyListing) -> Result<()> {
    let mut children = Vec::new();
    for child in fs::read_dir(dir).with_context(|| format!("reading directory {}", dir.display()))? {
        let child = child.with_context(|| format!("reading entry in {}", dir.display()))?;
        children.push(child.path());
    }
    children.sort();
    for path in children {
        let meta = fs::symlink_metadata(&path).with_context(|| format!("checking {}", path.display()))?;
        let relative = relative(root, &path)?;
        if meta.is_dir() {
            listing.dirs.push(relative);
            walk(root, &path, listing)?;
        } else if meta.is_file() {
            listing.files.push(relative);
        } else {
            listing.omitted.push(relative);
        }
    }
    Ok(())
}

fn relative(root: &Path, path: &Path) -> Result<String> {
    let parts = path
        .strip_prefix(root)?
        .components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .with_context(|| format!("copy requires UTF-8 path names, and {} is not", path.display()))
        })
        .collect::<Result<Vec<&str>>>()?;
    Ok(parts.join("/"))
}

fn chunk(path: &Path, offset: u64) -> Result<(Vec<u8>, Option<String>)> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("checking {}", path.display()))?;
    if !meta.is_file() {
        return Err(invalid(format!("{} is not a regular file", path.display())));
    }
    let size = meta.len();
    if offset > size {
        return Err(anyhow!(OutOfStep).context(format!(
            "asked for offset {offset} of {}, which has {size} bytes",
            path.display()
        )));
    }
    file.seek(SeekFrom::Start(offset))
        .with_context(|| format!("seeking to {offset} in {}", path.display()))?;
    let mut data = Vec::new();
    (&mut file)
        .take(COPY_CHUNK_BYTES as u64)
        .read_to_end(&mut data)
        .with_context(|| format!("reading {} at {offset}", path.display()))?;
    let sha256 = match offset + data.len() as u64 >= size {
        true => Some(file_sha256(path)?),
        false => None,
    };
    Ok((data, sha256))
}

fn file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("opening {} to hash it", path.display()))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher).with_context(|| format!("hashing {}", path.display()))?;
    Ok(hex(&hasher.finalize()[..]))
}

type Slot = Arc<Mutex<Option<Staged>>>;

struct Staged {
    target: PathBuf,
    file: NamedTempFile,
    hasher: Sha256,
    written: u64,
}

#[derive(Default)]
pub struct CopyStaging {
    slots: Mutex<HashMap<String, Slot>>,
}

enum Action {
    MakeDir,
    Discard(Option<Slot>),
    Append { slot: Slot, fresh: bool },
    Missing,
}

pub struct CopyStep {
    write: CopyWrite,
    action: Action,
    stale: Option<Slot>,
}

impl CopyStaging {
    pub fn new() -> CopyStaging {
        CopyStaging::default()
    }

    pub fn step(&self, write: CopyWrite) -> CopyStep {
        let mut slots = self.slots.lock().expect("copy staging mutex poisoned");
        let id = write.transfer_id.clone();
        let mut stale = None;
        let action = if names_dir(&write.path) {
            Action::MakeDir
        } else if write.eof && write.sha256.is_none() {
            Action::Discard(slots.remove(&id))
        } else if write.offset == 0 {
            let slot = Slot::default();
            stale = match write.eof {
                true => slots.remove(&id),
                false => slots.insert(id, slot.clone()),
            };
            Action::Append { slot, fresh: true }
        } else {
            let slot = match write.eof {
                true => slots.remove(&id),
                false => slots.get(&id).cloned(),
            };
            slot.map_or(Action::Missing, |slot| Action::Append { slot, fresh: false })
        };
        CopyStep { write, action, stale }
    }

    pub fn discard_all(&self) -> usize {
        let drained: Vec<Slot> = self
            .slots
            .lock()
            .expect("copy staging mutex poisoned")
            .drain()
            .map(|(_, slot)| slot)
            .collect();
        drained.len()
    }
}

impl CopyStep {
    pub fn run(self) -> Result<(), ToolError> {
        let CopyStep { write, action, stale } = self;
        drop(stale);
        match action {
            Action::MakeDir => make_dir(&write),
            Action::Discard(slot) => {
                if let Some(slot) = slot {
                    slot.lock().expect("copy slot mutex poisoned").take();
                }
                Ok(())
            }
            Action::Missing => Err(anyhow!(OutOfStep).context(format!(
                "transfer {} has nothing staged to continue at offset {} of {}",
                write.transfer_id, write.offset, write.path
            ))),
            Action::Append { slot, fresh } => {
                let mut staged = slot.lock().expect("copy slot mutex poisoned");
                let appended = append(&mut staged, fresh, write);
                if appended.is_err() {
                    staged.take();
                }
                appended
            }
        }
        .map_err(failed)
    }
}

fn make_dir(write: &CopyWrite) -> Result<()> {
    if write.offset != 0 || !write.data.is_empty() || !write.eof || write.sha256.is_some() {
        return Err(invalid(format!(
            "copy_write to the directory {} carries file content; a directory takes offset 0, no data, eof and no sha256",
            write.path
        )));
    }
    let path = absolute(&write.path)?;
    fs::create_dir_all(&path).with_context(|| format!("creating directory {}", path.display()))
}

fn append(staged: &mut Option<Staged>, fresh: bool, write: CopyWrite) -> Result<()> {
    let target = absolute(&write.path)?;
    let data = STANDARD
        .decode(&write.data)
        .map_err(|e| invalid(format!("copy_write data for {} is not base64: {e}", target.display())))?;
    if fresh {
        *staged = Some(stage(&target)?);
    }
    let current = staged.as_mut().ok_or_else(|| {
        anyhow!(OutOfStep).context(format!(
            "transfer {} was discarded before {} reached offset {}",
            write.transfer_id,
            target.display(),
            write.offset
        ))
    })?;
    if current.target != target || current.written != write.offset {
        return Err(anyhow!(OutOfStep).context(format!(
            "transfer {} staged {} bytes of {}, so it cannot take {} at offset {}",
            write.transfer_id,
            current.written,
            current.target.display(),
            target.display(),
            write.offset
        )));
    }
    current
        .file
        .write_all(&data)
        .with_context(|| format!("writing {} bytes of {} at {}", data.len(), target.display(), write.offset))?;
    current.hasher.update(&data);
    current.written += data.len() as u64;
    match write.sha256 {
        Some(expected) if write.eof => install(staged.take().expect("a staged file is present"), &expected),
        Some(_) => Err(invalid(format!(
            "copy_write for {} carries a SHA-256 before eof",
            target.display()
        ))),
        None => Ok(()),
    }
}

fn stage(target: &Path) -> Result<Staged> {
    let dir = target
        .parent()
        .ok_or_else(|| invalid(format!("{} has no parent directory", target.display())))?;
    fs::create_dir_all(dir).with_context(|| format!("creating directory {}", dir.display()))?;
    let file = tempfile::Builder::new()
        .prefix(COPY_STAGING_PREFIX)
        .suffix(STAGING_SUFFIX)
        .make_in(dir, |path| OpenOptions::new().write(true).create_new(true).open(path))
        .with_context(|| format!("staging {}", target.display()))?;
    Ok(Staged {
        target: target.to_path_buf(),
        file,
        hasher: Sha256::new(),
        written: 0,
    })
}

fn install(staged: Staged, expected: &str) -> Result<()> {
    let Staged {
        target,
        file,
        hasher,
        written,
    } = staged;
    let actual = hex(&hasher.finalize()[..]);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(anyhow!(HashMismatch).context(format!(
            "{} received {written} bytes with SHA-256 {actual}, but the source's is {expected}; the staged file is deleted",
            target.display()
        )));
    }
    match fs::metadata(&target) {
        Ok(meta) if meta.is_file() => file
            .as_file()
            .set_permissions(meta.permissions())
            .with_context(|| format!("keeping the permissions of {}", target.display()))?,
        Ok(_) => {
            return Err(invalid(format!(
                "{} exists and is not a regular file, so the copy cannot replace it",
                target.display()
            )));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("checking {}", target.display())),
    }
    file.persist(&target)
        .map_err(|e| e.error)
        .with_context(|| format!("putting {} in place", target.display()))?;
    Ok(())
}
