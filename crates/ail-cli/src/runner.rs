use std::fmt::Display;
use std::path::PathBuf;
use std::process::ExitCode;

use tokio::runtime::Runtime;

use crate::logging::{self, LOG_FILE_MAX_BYTES, LOG_FILES_KEPT, LogSink};

pub(crate) fn run<F>(body: F) -> ExitCode
where
    F: FnOnce(&LogSink, Runtime) -> Result<(), String>,
{
    run_code(|sink, runtime| body(sink, runtime).map(|()| ExitCode::SUCCESS))
}

pub(crate) fn run_code<F>(body: F) -> ExitCode
where
    F: FnOnce(&LogSink, Runtime) -> Result<ExitCode, String>,
{
    let sink = match LogSink::start(LOG_FILE_MAX_BYTES, LOG_FILES_KEPT) {
        Ok(sink) => sink,
        Err(err) => return fail(format!("IO: start the log thread: {err}")),
    };
    if let Err(err) = logging::install(&sink) {
        return fail(err);
    }
    let outcome = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("IO: start tokio runtime: {e}"))
        .and_then(|runtime| body(&sink, runtime));
    match (outcome, sink.flush()) {
        (Ok(code), Ok(())) => code,
        (Err(err), Ok(())) | (Ok(_), Err(err)) => fail(err),
        (Err(err), Err(flush)) => fail(format!("{err}; then {flush}")),
    }
}

pub(crate) async fn attach(sink: LogSink, logs: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        sink.attach(&logs)
            .map_err(|e| format!("IO: open log directory {}: {e}", logs.display()))
    })
    .await
    .map_err(|e| format!("IO: open log directory: the blocking task failed: {e}"))?
}

pub(crate) async fn ctrl_c() -> Result<(), String> {
    tokio::signal::ctrl_c()
        .await
        .map_err(|e| format!("IO: wait for Ctrl-C: {e}"))
}

fn fail(err: impl Display) -> ExitCode {
    eprintln!("error: {err}");
    ExitCode::FAILURE
}
