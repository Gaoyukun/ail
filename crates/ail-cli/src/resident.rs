use std::path::PathBuf;
use std::process::ExitCode;

use ail_daemon::{Daemon, DaemonError, Installed, Resident};
use ail_desk::{Desk, DeskConfig};

use crate::runner;

pub(crate) fn install_desk(data_dir: PathBuf, instance: String) -> ExitCode {
    runner::run(|_, _| {
        let config = DeskConfig::load(&data_dir, &instance).map_err(|e| e.to_string())?;
        Desk::preflight(&config).map_err(|e| e.to_string())?;
        report(ail_daemon::install(Resident::Desk, &data_dir, &instance))
    })
}

pub(crate) fn install_daemon(state_dir: PathBuf, instance: String) -> ExitCode {
    runner::run(|_, _| {
        Daemon::preflight(&state_dir, &instance).map_err(|e| e.to_string())?;
        report(ail_daemon::install(Resident::Daemon, &state_dir, &instance))
    })
}

pub(crate) fn uninstall(resident: Resident, instance: String) -> ExitCode {
    runner::run(|_, _| {
        let removed = ail_daemon::uninstall(resident, &instance).map_err(|e| e.to_string())?;
        println!(
            "removed {} and its launcher; {} is kept",
            removed.service,
            removed.dir.display()
        );
        Ok(())
    })
}

fn report(installed: Result<Installed, DaemonError>) -> Result<(), String> {
    let installed = installed.map_err(|e| e.to_string())?;
    println!("installed and started {}", installed.service);
    println!("binary: {}", installed.binary.display());
    println!("launcher: {}", installed.launcher.display());
    println!("launcher log: {}", installed.log.display());
    Ok(())
}
