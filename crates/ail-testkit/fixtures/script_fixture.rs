use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;
use std::{env, fs, process, thread};

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"script-fixture","version":"0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const INSPECT_SELF: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inspect","arguments":{"target":"self"}}}"#;

fn mcp_inspect(program: &str) -> String {
    let mut child = process::Command::new(program)
        .stdin(process::Stdio::piped())
        .stdout(process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| {
            eprintln!("script-fixture: spawn the MCP shim {program}: {e}");
            process::exit(94);
        });
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    let mut answer = |id: u32| loop {
        let line = match lines.next() {
            Some(Ok(line)) => line,
            other => {
                eprintln!("script-fixture: the MCP shim stopped before answering #{id}: {other:?}");
                process::exit(95);
            }
        };
        if line.contains(&format!("\"id\":{id}")) {
            return line;
        }
    };
    writeln!(stdin, "{INITIALIZE}").expect("send initialize");
    answer(1);
    writeln!(stdin, "{INITIALIZED}\n{INSPECT_SELF}").expect("send inspect");
    let line = answer(2);
    drop(stdin);
    child.wait().expect("wait for the MCP shim");
    line
}

fn report_file() -> String {
    env::var("AIL_REPORT_FILE").unwrap_or_else(|_| {
        eprintln!("script-fixture: AIL_REPORT_FILE is not set");
        process::exit(90);
    })
}

fn value(args: &[String], at: usize, flag: &str) -> String {
    args.get(at).cloned().unwrap_or_else(|| {
        eprintln!("script-fixture: {flag} needs a value");
        process::exit(91);
    })
}

fn git(args: &[&str]) {
    let status = process::Command::new("git")
        .args(["-c", "user.name=ail-test", "-c", "user.email=ail-test@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .stdin(process::Stdio::null())
        .status()
        .unwrap_or_else(|e| {
            eprintln!("script-fixture: run git {args:?}: {e}");
            process::exit(96);
        });
    if !status.success() {
        eprintln!("script-fixture: git {args:?} failed with {status}");
        process::exit(97);
    }
}

fn commit(path: &str, message: &str) {
    if let Some(parent) = std::path::Path::new(path).parent() {
        fs::create_dir_all(parent).expect("create the directory of the committed file");
    }
    fs::write(path, format!("{message}\n")).expect("write the committed file");
    git(&["add", "--", path]);
    git(&["commit", "--quiet", "-m", message]);
}

fn stdin_once(cache: &mut Option<Vec<u8>>) -> &[u8] {
    cache.get_or_insert_with(|| {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).expect("read stdin");
        input
    })
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut exit = 0;
    let mut at = 0;
    let mut stdin = None;
    while at < args.len() {
        let flag = args[at].as_str();
        match flag {
            "--exit" => {
                exit = value(&args, at + 1, flag).parse().unwrap_or_else(|_| {
                    eprintln!("script-fixture: --exit needs an integer");
                    process::exit(92);
                });
                at += 2;
            }
            "--stdout" => {
                print!("{}", value(&args, at + 1, flag));
                std::io::stdout().flush().expect("flush stdout");
                at += 2;
            }
            "--stderr" => {
                eprint!("{}", value(&args, at + 1, flag));
                at += 2;
            }
            "--write-report" | "--write-raw" => {
                fs::write(report_file(), value(&args, at + 1, flag)).expect("write the report file");
                at += 2;
            }
            "--sleep-ms" => {
                let ms: u64 = value(&args, at + 1, flag).parse().unwrap_or_else(|_| {
                    eprintln!("script-fixture: --sleep-ms needs an integer");
                    process::exit(92);
                });
                thread::sleep(Duration::from_millis(ms));
                at += 2;
            }
            "--spawn-grandchild" => {
                let me = env::current_exe().expect("locate script-fixture");
                let child = process::Command::new(me)
                    .args(["--sleep-ms", "60000"])
                    .stdin(process::Stdio::null())
                    .spawn()
                    .expect("spawn the grandchild");
                println!("grandchild {}", child.id());
                std::io::stdout().flush().expect("flush stdout");
                fs::write("grandchild.pid", child.id().to_string()).expect("write grandchild.pid");
                at += 1;
            }
            "--mcp-inspect" => {
                let program = value(&args, at + 1, flag);
                let answer = value(&args, at + 2, flag);
                fs::write(&answer, mcp_inspect(&program)).expect("write the inspect answer");
                at += 3;
            }
            "--commit" => {
                commit(&value(&args, at + 1, flag), &value(&args, at + 2, flag));
                at += 3;
            }
            "--kill-self" => process::abort(),
            "--echo-stdin-to" => {
                fs::write(value(&args, at + 1, flag), stdin_once(&mut stdin)).expect("write the stdin copy");
                at += 2;
            }
            "--write-report-if-input-has" => {
                let needle = value(&args, at + 1, flag);
                let report = value(&args, at + 2, flag);
                if String::from_utf8_lossy(stdin_once(&mut stdin)).contains(&needle) {
                    fs::write(report_file(), report).expect("write the report file");
                }
                at += 3;
            }
            other => {
                eprintln!("script-fixture: unknown argument {other}");
                process::exit(93);
            }
        }
    }
    process::exit(exit);
}
