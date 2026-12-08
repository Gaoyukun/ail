use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{Job, Meta, Reports, Status};

const STAGING_PREFIX: &str = ".new-";

pub(super) struct Store {
    root: PathBuf,
    serial: Serial,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Serial {
    namespace: String,
    next: u64,
}

impl Store {
    pub(super) fn open(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root).context("resolving jobs directory")?;
        fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        let serial_file = root.join("serial.json");
        let serial = match fs::read(&serial_file) {
            Ok(bytes) => decode(&bytes, &serial_file)?,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut bytes = [0; 9];
                getrandom::fill(&mut bytes)
                    .map_err(|error| anyhow::anyhow!("drawing a job id namespace: {error}"))?;
                let serial = Serial {
                    namespace: URL_SAFE_NO_PAD.encode(bytes),
                    next: 1,
                };
                save(&serial_file, &serial)?;
                serial
            }
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", serial_file.display()));
            }
        };
        Ok(Self { root, serial })
    }

    pub(super) fn create(&mut self, meta: &Meta) -> Result<(String, PathBuf, File)> {
        let serial = self.serial.next;
        self.serial.next = serial.checked_add(1).context("job numbers exhausted")?;
        save(&self.root.join("serial.json"), &self.serial)?;
        let id = format!("j-{}-{serial:016x}", self.serial.namespace);
        let dir = self.root.join(&id);
        fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let created = (|| -> Result<File> {
            let path = dir.join("output.log");
            let log =
                File::create_new(&path).with_context(|| format!("creating {}", path.display()))?;
            save_meta(&dir, meta)?;
            Ok(log)
        })();
        match created {
            Ok(log) => Ok((id, dir, log)),
            Err(error) => match remove(&dir) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(error.context(format!("{cleanup:#}"))),
            },
        }
    }

    pub(super) fn recover(
        &self,
        now: u64,
        instance: &str,
        reports: &Arc<Reports>,
    ) -> Result<BTreeMap<String, Arc<Job>>> {
        let mut jobs = BTreeMap::new();
        for entry in
            fs::read_dir(&self.root).with_context(|| format!("listing {}", self.root.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.starts_with(STAGING_PREFIX) {
                fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
                continue;
            }
            if !id.starts_with("j-") {
                continue;
            }
            let meta_path = path.join("meta.json");
            let bytes = match fs::read(&meta_path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    remove(&path)?;
                    continue;
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("reading {}", meta_path.display()));
                }
            };
            let mut meta: Meta = decode(&bytes, &meta_path)?;
            let log = path.join("output.log");
            let len = if meta.log_removed {
                remove_log(&path)?;
                0
            } else {
                fs::metadata(&log)
                    .with_context(|| format!("checking {}", log.display()))?
                    .len()
            };
            ensure!(
                len >= meta.cursor,
                "job {id} output log is shorter than its saved cursor"
            );
            if meta.active() {
                let reason = if meta.status == Status::Queued {
                    "the Daemon stopped while the job waited for its resource"
                } else {
                    "the Daemon stopped while the job was running"
                };
                meta.status = Status::Lost;
                meta.ended_at_ms = Some(now);
                save_meta(&path, &meta)?;
                tracing::warn!(
                    event = "job.lost",
                    instance = %instance,
                    job_id = %id,
                    session_id = %meta.session_id,
                    reason,
                );
            }
            let job = Job::new(
                id.clone(),
                path,
                instance.to_string(),
                meta,
                len,
                None,
                None,
                reports.clone(),
            );
            jobs.insert(id, Arc::new(job));
        }
        Ok(jobs)
    }
}

pub(super) fn remove(dir: &Path) -> Result<()> {
    fs::remove_dir_all(dir).with_context(|| format!("removing {}", dir.display()))
}

pub(super) fn remove_log(dir: &Path) -> Result<()> {
    let log = dir.join("output.log");
    match fs::remove_file(&log) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {}", log.display())),
    }
}

pub(super) fn save_meta(dir: &Path, meta: &Meta) -> Result<()> {
    save(&dir.join("meta.json"), meta)
}

fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path
        .parent()
        .context("state file has no parent directory")?;
    let written = (|| -> Result<()> {
        let mut staging = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempfile_in(dir)?;
        staging.write_all(&serde_json::to_vec(value)?)?;
        staging.as_file().sync_all()?;
        let staged = staging.into_temp_path().keep()?;
        fs::rename(&staged, path)?;
        Ok(())
    })();
    written.with_context(|| format!("writing {}", path.display()))
}

fn decode<T: DeserializeOwned>(bytes: &[u8], path: &Path) -> Result<T> {
    serde_json::from_slice(bytes).with_context(|| format!("reading {}", path.display()))
}

pub(super) fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("reading job clock")?
        .as_millis() as u64)
}

pub(super) struct LogSlice {
    pub(super) text: String,
    pub(super) end: u64,
}

impl LogSlice {
    pub(super) fn read(
        path: &Path,
        start: u64,
        end: u64,
        live: bool,
        budget: usize,
    ) -> Result<Self> {
        Self::read_range(path, start, end, live, budget)
            .with_context(|| format!("reading job output {}", path.display()))
    }

    fn read_range(
        path: &Path,
        start: u64,
        mut end: u64,
        live: bool,
        budget: usize,
    ) -> Result<Self> {
        if start == end {
            return Ok(Self {
                text: String::new(),
                end,
            });
        }
        let mut file = File::open(path)?;
        if live {
            end = complete_utf8_end(&mut file, start, end)?;
        }
        let length = end - start;
        if length <= budget as u64 {
            let raw = bytes(&mut file, start, end)?;
            let text = String::from_utf8_lossy(&raw);
            if text.len() <= budget {
                return Ok(Self {
                    text: text.into_owned(),
                    end,
                });
            }
        }
        const GAP: &str = "[… earlier output omitted. See log_path for the full log.]\n";
        let tail = budget
            .checked_sub(GAP.len())
            .context("no room for job output notice")?
            .min(length as usize);
        let raw = bytes(&mut file, end - tail as u64, end)?;
        let text = String::from_utf8_lossy(&raw[first_char_after_continuation(&raw, false)..]);
        let from = text.ceil_char_boundary(text.len().saturating_sub(tail));
        Ok(Self {
            text: format!("{GAP}{}", &text[from..]),
            end,
        })
    }
}

pub(super) fn complete_utf8_end(file: &mut File, start: u64, end: u64) -> Result<u64> {
    let suffix = bytes(file, end.saturating_sub(4).max(start), end)?;
    let lead = first_char_after_continuation(&suffix, true);
    let suffix = &suffix[lead..];
    if let Err(error) = std::str::from_utf8(suffix)
        && error.error_len().is_none()
    {
        return Ok(end - (suffix.len() - error.valid_up_to()) as u64);
    }
    Ok(end)
}

fn first_char_after_continuation(bytes: &[u8], last: bool) -> usize {
    let is_lead = |byte: &u8| byte & 0b1100_0000 != 0b1000_0000;
    if last {
        bytes.iter().rposition(is_lead).unwrap_or(bytes.len())
    } else {
        bytes.iter().position(is_lead).unwrap_or(bytes.len())
    }
}

pub(super) fn bytes(file: &mut File, start: u64, end: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![0; (end - start) as usize];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}
