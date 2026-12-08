use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use ail_config::Official;
use ail_daemon::{
    CONFIG_FILE, Daemon, DaemonConfig, DaemonExit, IDENTITY_DIR, JoinRequest, SWITCH_EXIT_CODE,
    launched_by_launcher,
};

use crate::logging::LogSink;
use crate::runner;

pub fn embedded_harness_programs() -> Result<BTreeMap<String, String>, String> {
    let official = Official::embedded().map_err(|errors| {
        let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
        format!("the embedded official preset is invalid: {}", errors.join("; "))
    })?;
    Ok(official
        .harnesses()
        .map(|def| (def.name.clone(), def.program.clone()))
        .collect())
}

pub(crate) fn run(state_dir: PathBuf, instance: String) -> ExitCode {
    runner::run_code(|sink, runtime| {
        let mut config = DaemonConfig::new(&state_dir, instance);
        config.harness_programs = embedded_harness_programs()?;
        config.supervised = launched_by_launcher(&state_dir).map_err(|e| e.to_string())?;
        runtime.block_on(run_daemon(config, state_dir.join("logs"), sink.clone()))
    })
}

fn exit_code(exit: DaemonExit) -> ExitCode {
    match exit {
        DaemonExit::Stopped => ExitCode::SUCCESS,
        DaemonExit::Switching => ExitCode::from(SWITCH_EXIT_CODE),
    }
}

async fn run_daemon(config: DaemonConfig, logs: PathBuf, sink: LogSink) -> Result<ExitCode, String> {
    let mut daemon = Daemon::start(config).await.map_err(|e| e.to_string())?;
    if let Err(reason) = runner::attach(sink, logs).await {
        daemon
            .shutdown()
            .await
            .map_err(|e| format!("{reason}; then {e}"))?;
        return Err(reason);
    }
    let signal = tokio::select! {
        signal = runner::ctrl_c() => signal,
        ended = daemon.wait() => return ended.map(exit_code).map_err(|e| e.to_string()),
    };
    let stopped = daemon.shutdown().await.map_err(|e| e.to_string());
    signal?;
    stopped.map(exit_code)
}

pub(crate) fn join(request: JoinRequest) -> ExitCode {
    runner::run(|_, runtime| {
        let state_dir = request.state_dir.clone();
        let instance = request.instance.clone();
        let name = runtime
            .block_on(ail_daemon::join(request))
            .map_err(|e| e.to_string())?;
        println!("joined as {name}");
        println!(
            "next: ail daemon run --state-dir {} --instance {instance}",
            state_dir.display()
        );
        Ok(())
    })
}

pub(crate) fn leave(state_dir: PathBuf, instance: String) -> ExitCode {
    runner::run(|_, runtime| {
        let left = runtime
            .block_on(ail_daemon::leave(&state_dir, &instance))
            .map_err(|e| e.to_string())?;
        if left.already_revoked {
            println!("the desk had already revoked {}", left.client_name);
        } else {
            println!("left the desk as {}", left.client_name);
        }
        println!(
            "removed {} and {}",
            state_dir.join(IDENTITY_DIR).display(),
            state_dir.join(CONFIG_FILE).display()
        );
        Ok(())
    })
}
