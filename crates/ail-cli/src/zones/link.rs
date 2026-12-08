use std::path::PathBuf;
use std::process::ExitCode;

use ail_daemon::{JoinRequest, Resident};
use clap::Subcommand;

use crate::{daemon_run, desk_run, join_code, resident, shell_ui, version_line};

#[derive(Debug, Subcommand)]
pub enum LinkCommand {
    Version,
    Desk {
        #[command(subcommand)]
        command: DeskCommand,
    },
    Join {
        #[arg(value_name = "ADDR")]
        addr: String,
        #[arg(long, value_name = "CODE")]
        code: String,
        #[arg(long, value_name = "NAME")]
        name: String,
        #[arg(long, value_name = "DIR")]
        state_dir: PathBuf,
        #[arg(long, value_name = "DIR")]
        projects_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Leave {
        #[arg(long, value_name = "DIR")]
        state_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum DeskCommand {
    Run {
        #[arg(long, value_name = "DIR")]
        data_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Install {
        #[arg(long, value_name = "DIR")]
        data_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Uninstall {
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    JoinCode {
        #[arg(long, value_name = "ADDR")]
        control: String,
    },
    Ui {
        #[command(subcommand)]
        command: UiCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum UiCommand {
    Push {
        #[arg(long, value_name = "ADDR")]
        control: String,
        #[arg(long, value_name = "DIR")]
        dir: PathBuf,
    },
    Activate {
        #[arg(long, value_name = "ADDR")]
        control: String,
        #[arg(long, value_name = "BUILD")]
        build: String,
    },
    Status {
        #[arg(long, value_name = "ADDR")]
        control: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    Run {
        #[arg(long, value_name = "DIR")]
        state_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Install {
        #[arg(long, value_name = "DIR")]
        state_dir: PathBuf,
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
    Uninstall {
        #[arg(long, value_name = "NAME")]
        instance: String,
    },
}

pub(crate) fn run(command: LinkCommand) -> ExitCode {
    match command {
        LinkCommand::Version => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        LinkCommand::Desk {
            command: DeskCommand::Run { data_dir, instance },
        } => desk_run::run(data_dir, instance),
        LinkCommand::Desk {
            command: DeskCommand::Install { data_dir, instance },
        } => resident::install_desk(data_dir, instance),
        LinkCommand::Desk {
            command: DeskCommand::Uninstall { instance },
        } => resident::uninstall(Resident::Desk, instance),
        LinkCommand::Desk {
            command: DeskCommand::JoinCode { control },
        } => join_code::run(control),
        LinkCommand::Desk {
            command: DeskCommand::Ui { command },
        } => match command {
            UiCommand::Push { control, dir } => shell_ui::push(control, dir),
            UiCommand::Activate { control, build } => shell_ui::activate(control, build),
            UiCommand::Status { control } => shell_ui::status(control),
        },
        LinkCommand::Join {
            addr,
            code,
            name,
            state_dir,
            projects_dir,
            instance,
        } => daemon_run::join(JoinRequest {
            desk: addr,
            code,
            name,
            state_dir,
            projects_dir,
            instance,
        }),
        LinkCommand::Leave {
            state_dir,
            instance,
        } => daemon_run::leave(state_dir, instance),
        LinkCommand::Daemon {
            command:
                DaemonCommand::Run {
                    state_dir,
                    instance,
                },
        } => daemon_run::run(state_dir, instance),
        LinkCommand::Daemon {
            command:
                DaemonCommand::Install {
                    state_dir,
                    instance,
                },
        } => resident::install_daemon(state_dir, instance),
        LinkCommand::Daemon {
            command: DaemonCommand::Uninstall { instance },
        } => resident::uninstall(Resident::Daemon, instance),
    }
}
