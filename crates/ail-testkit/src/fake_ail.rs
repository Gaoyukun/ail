use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::Duration;

use ail_proto::{
    DialTarget, Dialer, Hello, Identity, LinkConfig, ProtoRange, WsDialer, cert_from_pem, connect,
    key_from_pem,
};

pub const FAKE_AIL_CHILD_PID: &str = "fake-ail-child.pid";
const REFUSED_PROTOCOL: u32 = 99;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeAil {
    Crash,
    Reject,
    Hang,
}

impl FakeAil {
    pub fn version(self) -> &'static str {
        match self {
            FakeAil::Crash => "0.0.1-crash",
            FakeAil::Reject => "0.0.1-reject",
            FakeAil::Hang => "0.0.1-hang",
        }
    }

    pub fn program(self) -> String {
        let name = match self {
            FakeAil::Crash => "fake-ail-crash",
            FakeAil::Reject => "fake-ail-reject",
            FakeAil::Hang => "fake-ail-hang",
        };
        format!("{name}{}", env::consts::EXE_SUFFIX)
    }
}

pub fn fake_ail(mode: FakeAil) -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["version"] => {
            println!("ail {} (fake) {}", mode.version(), env::consts::ARCH);
            ExitCode::SUCCESS
        }
        ["daemon", "run", "--state-dir", state_dir, "--instance", _] => run(mode, Path::new(state_dir)),
        ["hold"] => hold(),
        other => {
            eprintln!("fake ail {}: unexpected arguments {other:?}", mode.version());
            ExitCode::from(2)
        }
    }
}

fn hold() -> ExitCode {
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

fn run(mode: FakeAil, state_dir: &Path) -> ExitCode {
    match mode {
        FakeAil::Crash => {
            eprintln!("fake ail {}: crashing on start", mode.version());
            ExitCode::from(3)
        }
        FakeAil::Hang => {
            let exe = env::current_exe().expect("fake ail: locate its own executable");
            let child = Command::new(exe)
                .arg("hold")
                .spawn()
                .expect("fake ail: start the held child");
            let marker = state_dir.join(FAKE_AIL_CHILD_PID);
            fs::write(&marker, child.id().to_string())
                .unwrap_or_else(|e| panic!("fake ail: write {}: {e}", marker.display()));
            eprintln!("fake ail {}: holding child {} and never shaking hands", mode.version(), child.id());
            hold()
        }
        FakeAil::Reject => reject(mode, state_dir),
    }
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("fake ail: read {}: {e}", path.display()))
}

fn reject(mode: FakeAil, state_dir: &Path) -> ExitCode {
    let daemon: toml::Table = read(state_dir.join("daemon.toml"))
        .parse()
        .expect("fake ail: daemon.toml is TOML");
    let text = |key: &str| {
        daemon
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or_else(|| panic!("fake ail: daemon.toml has no {key}"))
            .to_string()
    };
    let identity = state_dir.join("identity");
    let identity = Identity {
        cert: cert_from_pem(&read(identity.join("client.pem"))).expect("fake ail: client certificate"),
        key: key_from_pem(&read(identity.join("client.key"))).expect("fake ail: client key"),
        ca: cert_from_pem(&read(identity.join("ca.pem"))).expect("fake ail: desk CA"),
    };
    let switch = state_dir.join("switch");
    let switch_id = read(switch.join("trial"))
        .lines()
        .find_map(|line| line.strip_prefix("switch_id="))
        .map(str::to_string)
        .expect("fake ail: switch/trial names the switch");
    let client = text("client_name");
    let hello = Hello {
        proto: ProtoRange {
            min: REFUSED_PROTOCOL,
            max: REFUSED_PROTOCOL,
        },
        binary: mode.version().to_string(),
        client_name: client.clone(),
        os: env::consts::OS.to_string(),
        arch: env::consts::ARCH.to_string(),
        capabilities: Vec::new(),
        harnesses: Vec::new(),
        switch_id: Some(switch_id.clone()),
        home: env::temp_dir().to_str().expect("fake ail: a UTF-8 temp directory").to_string(),
    };
    let target = DialTarget {
        desk: text("desk"),
        identity,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("fake ail: tokio runtime");
    let shaken = runtime.block_on(async {
        let transport = WsDialer.dial(&target).await?;
        connect(transport, hello, LinkConfig::new("fake-ail", client)).await
    });
    match shaken {
        Err(err) if err.remote => {
            let reason = format!("{}: {}", err.code, err.message).replace(['\r', '\n'], " ");
            let staged = switch.join("ack.tmp");
            fs::write(&staged, format!("switch_id={switch_id}\nstatus=rejected\nreason={reason}\n"))
                .unwrap_or_else(|e| panic!("fake ail: write {}: {e}", staged.display()));
            fs::rename(&staged, switch.join("ack")).expect("fake ail: rename ack.tmp to ack");
            eprintln!("fake ail {}: the desk refused the handshake: {reason}", mode.version());
            ExitCode::from(1)
        }
        Err(err) => {
            eprintln!("fake ail {}: no handshake: {}: {}", mode.version(), err.code, err.message);
            ExitCode::from(4)
        }
        Ok(_) => {
            eprintln!("fake ail {}: the desk accepted protocol {REFUSED_PROTOCOL}", mode.version());
            ExitCode::from(5)
        }
    }
}
