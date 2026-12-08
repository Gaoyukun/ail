use std::path::PathBuf;
use std::process::ExitCode;

use ail_desk::{Desk, DeskConfig, UiAssets};

use crate::logging::LogSink;
use crate::{runner, version_line};

pub fn embedded_ui() -> UiAssets {
    UiAssets {
        shell: Some(ail_ui::shell()),
        binary: version_line(),
    }
}

pub(crate) fn run(data_dir: PathBuf, instance: String) -> ExitCode {
    runner::run(|sink, runtime| {
        let mut config = DeskConfig::load(&data_dir, &instance).map_err(|e| e.to_string())?;
        config.ui = embedded_ui();
        runtime.block_on(run_desk(config, data_dir.join("logs"), sink.clone()))
    })
}

async fn run_desk(config: DeskConfig, logs: PathBuf, sink: LogSink) -> Result<(), String> {
    let desk = Desk::start(config).await.map_err(|e| e.to_string())?;
    if let Err(reason) = runner::attach(sink, logs).await {
        desk.shutdown()
            .await
            .map_err(|e| format!("{reason}; then {e}"))?;
        return Err(reason);
    }
    let signal = runner::ctrl_c().await;
    let stopped = desk.shutdown().await.map_err(|e| e.to_string());
    signal?;
    stopped
}
