mod mcp;
mod replay;
mod scenario;

use std::error::Error;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub type Fallible<T> = Result<T, Box<dyn Error>>;

pub const SCENARIO_ENV: &str = "MOCK_ACP_SCENARIO";

fn main() -> Fallible<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match args.first().and_then(|mode| mode.to_str()) {
        Some("replay") if args.len() == 3 => {
            replay::run(Path::new(&args[1]), Path::new(&args[2]))
        }
        Some("linger") => {
            std::thread::sleep(Duration::from_secs(60));
            Ok(())
        }
        _ => {
            let scenario = std::env::var_os(SCENARIO_ENV).ok_or_else(|| {
                format!("{SCENARIO_ENV} is not set; other modes are replay <recording> <state> and linger")
            })?;
            scenario::run(Path::new(&scenario))
        }
    }
}

pub fn spawn_linger() -> Fallible<u32> {
    let child = Command::new(std::env::current_exe()?)
        .arg("linger")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(child.id())
}
