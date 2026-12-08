use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub const LOG_FILE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const LOG_FILES_KEPT: usize = 8;
pub const LOG_QUEUE_LINES: usize = 4096;
const STEM: &str = "ail";
const EXTENSION: &str = "jsonl";

#[derive(Clone, Copy)]
enum Target {
    Stderr,
    File,
}

enum Message {
    Line(Target, Vec<u8>),
    Attach(OpenFile),
    Flush(SyncSender<Result<(), String>>),
}

struct OpenFile {
    dir: PathBuf,
    file: File,
    size: u64,
}

#[derive(Clone)]
pub struct LogSink {
    sender: SyncSender<Message>,
}

impl LogSink {
    pub fn start(max_bytes: u64, kept: usize) -> io::Result<LogSink> {
        assert!(
            kept >= 2,
            "rotation keeps the current file and at least one older file"
        );
        let (sender, receiver) = mpsc::sync_channel(LOG_QUEUE_LINES);
        let pump = Pump {
            file: FileSink::Pending(Vec::new()),
            max_bytes,
            kept,
            failure: None,
        };
        thread::Builder::new()
            .name("ail-log".to_string())
            .spawn(move || pump.run(receiver))?;
        Ok(LogSink { sender })
    }

    pub fn file_name(index: usize) -> String {
        match index {
            0 => format!("{STEM}.{EXTENSION}"),
            n => format!("{STEM}.{n}.{EXTENSION}"),
        }
    }

    pub fn attach(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let (file, size) = open_current(dir)?;
        self.send(Message::Attach(OpenFile {
            dir: dir.to_path_buf(),
            file,
            size,
        }))
    }

    pub fn flush(&self) -> Result<(), String> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.send(Message::Flush(reply))
            .map_err(|e| format!("IO: flush the log: {e}"))?;
        answer
            .recv()
            .map_err(|_| "IO: flush the log: the log thread exited".to_string())?
    }

    pub fn stderr(&self) -> LogTarget {
        LogTarget {
            sink: self.clone(),
            target: Target::Stderr,
        }
    }

    pub fn file(&self) -> LogTarget {
        LogTarget {
            sink: self.clone(),
            target: Target::File,
        }
    }

    fn send(&self, message: Message) -> io::Result<()> {
        self.sender
            .send(message)
            .map_err(|_| io::Error::other("the log thread has exited"))
    }
}

#[derive(Clone)]
pub struct LogTarget {
    sink: LogSink,
    target: Target,
}

impl Write for LogTarget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sink.send(Message::Line(self.target, buf.to_vec()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogTarget {
    type Writer = LogTarget;

    fn make_writer(&'a self) -> LogTarget {
        self.clone()
    }
}

enum FileSink {
    Pending(Vec<u8>),
    Open(OpenFile),
}

struct Pump {
    file: FileSink,
    max_bytes: u64,
    kept: usize,
    failure: Option<String>,
}

impl Pump {
    fn run(mut self, receiver: Receiver<Message>) {
        for message in receiver {
            let outcome = match message {
                Message::Line(Target::Stderr, bytes) => io::stderr()
                    .write_all(&bytes)
                    .map_err(|e| format!("IO: write a log line to stderr: {e}")),
                Message::Line(Target::File, bytes) => self
                    .write_file(&bytes)
                    .map_err(|e| format!("IO: write the JSON Lines log: {e}")),
                Message::Attach(open) => self.attach(open),
                Message::Flush(reply) => reply
                    .send(self.failure.take().map_or(Ok(()), Err))
                    .map_err(|_| "IO: the caller of the log flush went away".to_string()),
            };
            if let Err(err) = outcome {
                self.fail(err);
            }
        }
    }

    fn fail(&mut self, err: String) {
        let failure = match io::stderr().write_all(format!("ail: {err}\n").as_bytes()) {
            Ok(()) => err,
            Err(e) => format!("{err}; reporting it on stderr failed too: {e}"),
        };
        self.failure.get_or_insert(failure);
    }

    fn attach(&mut self, open: OpenFile) -> Result<(), String> {
        let pending = match &mut self.file {
            FileSink::Pending(buffer) => mem::take(buffer),
            FileSink::Open(current) => {
                return Err(format!(
                    "IO: the log file is already attached to {}",
                    current.dir.display()
                ));
            }
        };
        self.file = FileSink::Open(open);
        self.write_file(&pending)
            .map_err(|e| format!("IO: write the buffered startup log: {e}"))
    }

    fn write_file(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        match &mut self.file {
            FileSink::Pending(buffer) => {
                buffer.extend_from_slice(bytes);
                Ok(())
            }
            FileSink::Open(open) => {
                if open.size > 0 && open.size + bytes.len() as u64 > self.max_bytes {
                    open.file = rotate(&open.dir, self.kept)?;
                    open.size = 0;
                }
                open.file.write_all(bytes)?;
                open.size += bytes.len() as u64;
                Ok(())
            }
        }
    }
}

fn open_current(dir: &Path) -> io::Result<(File, u64)> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LogSink::file_name(0)))?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

fn rotate(dir: &Path, kept: usize) -> io::Result<File> {
    for index in (0..kept - 1).rev() {
        let from = dir.join(LogSink::file_name(index));
        if from.exists() {
            fs::rename(&from, dir.join(LogSink::file_name(index + 1)))?;
        }
    }
    Ok(open_current(dir)?.0)
}

pub(crate) fn install(sink: &LogSink) -> Result<(), String> {
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(sink.stderr())
        .with_ansi(io::stderr().is_terminal())
        .with_target(false);
    let json = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_span_list(false)
        .with_target(false)
        .with_writer(sink.file());
    tracing_subscriber::registry()
        .with(LevelFilter::INFO)
        .with(stderr)
        .with(json)
        .try_init()
        .map_err(|e| format!("IO: install log subscriber: {e}"))
}
