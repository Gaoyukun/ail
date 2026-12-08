mod support;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ail_desk::DeskHandle;
use ail_testkit::{
    ChildGuard, DEFAULT_DESK_TOML, Finished, contract_yaml, http_get, run_with_timeout, temp_dir,
    write_desk_toml, write_marker, yaml_to_toml,
};
use regex::Regex;
use serde_yaml::Value;
use tokio::runtime::Runtime;

use support::{contains, control, join_addr, start_desk};

const CASES: [&str; 9] = [
    "version-prints",
    "desk-run-requires-instance",
    "desk-run-missing-config",
    "desk-run-wildcard-bind",
    "desk-run-instance-mismatch",
    "daemon-run-foreign-dir",
    "join-bad-code",
    "join-then-run-online",
    "join-code-reuse-rejected",
];
const RC_CASES: [&str; 9] = [
    "leave-requires-instance",
    "leave-refused-while-daemon-runs",
    "desk-install-missing-config",
    "desk-uninstall-requires-instance",
    "daemon-install-not-joined",
    "daemon-uninstall-requires-instance",
    "event-emit-accepted",
    "event-emit-reserved-kind",
    "event-emit-too-large",
];
const INSTANCE: &str = "dev-x5";
const TIMEOUT: Duration = Duration::from_secs(60);

fn prepare_data_dir(setup: Option<&Value>, data_dir: &Path) {
    let toml = match setup.and_then(|setup| setup.get("desk_toml")) {
        Some(desk_toml) => yaml_to_toml(desk_toml),
        None => DEFAULT_DESK_TOML.to_string(),
    };
    write_desk_toml(data_dir, &toml);
    if let Some(marker) = setup.and_then(|setup| setup.get("marker")) {
        write_marker(
            data_dir,
            &serde_json::to_value(marker).expect("marker as JSON"),
        );
    }
}

fn ail(argv: &[String]) -> Finished {
    run_with_timeout(Command::new(env!("CARGO_BIN_EXE_ail")).args(argv), TIMEOUT)
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

struct Running {
    runtime: Runtime,
    desk: DeskHandle,
}

struct Case {
    id: String,
    vars: Vec<(&'static str, String)>,
    running: Option<Running>,
    background: Vec<ChildGuard>,
}

impl Case {
    fn expand(&self, raw: &Value) -> Vec<String> {
        raw.as_sequence()
            .expect("argv list")
            .iter()
            .map(|arg| {
                let mut arg = arg.as_str().expect("argv item").to_string();
                for (name, value) in &self.vars {
                    arg = arg.replace(name, value);
                }
                assert!(!arg.contains('{'), "{}: unexpanded placeholder in {arg}", self.id);
                arg
            })
            .collect()
    }

    fn running(&self) -> &Running {
        self.running
            .as_ref()
            .unwrap_or_else(|| panic!("{}: the step needs setup desk: running", self.id))
    }

    fn fresh_code(&self) -> String {
        let control = control(&self.running().desk).to_string();
        let issued = ail(&strings(&["desk", "join-code", "--control", &control]));
        assert_eq!(issued.status.code(), Some(0), "{}: {issued:?}", self.id);
        let code = issued
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("code: "))
            .unwrap_or_else(|| panic!("{}: no code line in {:?}", self.id, issued.stdout));
        let expires = issued
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("expires: "))
            .unwrap_or_else(|| panic!("{}: no expires line in {:?}", self.id, issued.stdout));
        assert!(
            Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z$")
                .expect("valid regex")
                .is_match(expires),
            "{}: expires is RFC 3339: {expires}",
            self.id
        );
        code.trim().to_string()
    }

    fn consume(&self, code: &str, tmp: &str) {
        let used = ail(&strings(&[
            "join",
            &self.vars_get("{join_addr}"),
            "--code",
            code,
            "--name",
            "c-used",
            "--state-dir",
            &format!("{tmp}/used-state"),
            "--projects-dir",
            &format!("{tmp}/used-projects"),
            "--instance",
            INSTANCE,
        ]));
        assert_eq!(used.status.code(), Some(0), "{}: {used:?}", self.id);
    }

    fn vars_get(&self, name: &str) -> String {
        self.vars
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| panic!("{}: no value for {name}", self.id))
    }

    fn run_step(&mut self, step: &Value) {
        if let Some(argv) = step.get("argv") {
            let argv = self.expand(argv);
            if step.get("background").and_then(Value::as_bool) == Some(true) {
                self.background.push(ChildGuard::spawn(
                    Command::new(env!("CARGO_BIN_EXE_ail")).args(&argv),
                ));
                return;
            }
            let finished = ail(&argv);
            check_finished(&self.id, &argv, &finished, &step["expect"]);
            return;
        }
        let http = step.get("http").unwrap_or_else(|| panic!("{}: unknown step {step:?}", self.id));
        assert_eq!(http["plane"].as_str(), Some("control"), "{}: http plane", self.id);
        assert_eq!(http["method"].as_str(), Some("GET"), "{}: http method", self.id);
        let path = http["path"].as_str().expect("http path");
        let expect = &step["expect"];
        let status = expect["status"].as_u64().expect("expected status");
        let want = serde_json::to_value(&expect["json_contains"]).expect("json_contains as JSON");
        let addr = control(&self.running().desk);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let response = self.running().runtime.block_on(http_get(addr, path));
            if u64::from(response.status) == status && contains(&response.json(), &want) {
                return;
            }
            if Instant::now() >= deadline {
                let stderr: Vec<String> = self.background.drain(..).map(ChildGuard::stop).collect();
                panic!(
                    "{}: GET {path} never matched {want} within {TIMEOUT:?}; last: {} {}; background stderr: {stderr:?}",
                    self.id, response.status, response.body
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn finish(mut self) {
        for guard in self.background.drain(..) {
            guard.stop();
        }
        if let Some(running) = self.running.take() {
            running
                .runtime
                .block_on(running.desk.shutdown())
                .unwrap_or_else(|e| panic!("{}: shut down the desk: {e}", self.id));
        }
    }
}

fn check_finished(id: &str, argv: &[String], finished: &Finished, expect: &Value) {
    if let Some(exit) = expect.get("exit") {
        let exit = exit.as_i64().expect("expected exit code");
        assert_eq!(
            finished.status.code().map(i64::from),
            Some(exit),
            "{id}: {argv:?} -> {finished:?}"
        );
    }
    if let Some(pattern) = expect.get("stdout_matches") {
        let pattern = Regex::new(pattern.as_str().expect("pattern text")).expect("valid regex");
        let stdout = finished.stdout.trim_end_matches(['\r', '\n']);
        assert!(
            pattern.is_match(stdout),
            "{id}: stdout {stdout:?} does not match {pattern}"
        );
    }
    if let Some(needle) = expect.get("stderr_contains") {
        let needle = needle.as_str().expect("needle text");
        assert!(
            finished.stderr.contains(needle),
            "{id}: stderr lacks {needle:?}: {}",
            finished.stderr
        );
    }
}

fn run_case(id: &str, case: &Value) {
    let root = temp_dir();
    let tmp = root.path().to_str().expect("UTF-8 temp path").to_string();
    let data_dir = root.path().join("data");
    let setup = case.get("setup");
    if let Some(setup) = setup {
        for key in setup.as_mapping().expect("setup mapping").keys() {
            let key = key.as_str().expect("setup key");
            assert!(
                matches!(key, "desk_toml" | "marker" | "desk" | "join_code" | "payload_file"),
                "{id}: setup {key} is not supported by this test"
            );
        }
    }
    let steps: Vec<Value> = match case.get("steps") {
        Some(steps) => steps.as_sequence().expect("steps list").clone(),
        None => vec![case.clone()],
    };
    let uses_data_dir = steps.iter().any(|step| {
        step.get("argv")
            .and_then(Value::as_sequence)
            .is_some_and(|argv| argv.iter().any(|arg| arg.as_str().is_some_and(|arg| arg.contains("{data_dir}"))))
    });
    if uses_data_dir {
        prepare_data_dir(setup, &data_dir);
    } else {
        assert!(
            setup.is_none_or(|setup| setup.get("desk_toml").is_none() && setup.get("marker").is_none()),
            "{id}: data dir setup without {{data_dir}}"
        );
    }
    let mut current = Case {
        id: id.to_string(),
        vars: vec![
            ("{tmp}", tmp.clone()),
            ("{data_dir}", data_dir.to_str().expect("UTF-8 data dir").to_string()),
        ],
        running: None,
        background: Vec::new(),
    };
    if let Some(desk) = setup.and_then(|setup| setup.get("desk")) {
        assert_eq!(desk.as_str(), Some("running"), "{id}: setup desk");
        let runtime = Runtime::new().expect("tokio runtime for the desk");
        let desk = runtime.block_on(start_desk(&root.path().join("desk"), INSTANCE));
        current.vars.push(("{join_addr}", join_addr(&desk).to_string()));
        current.vars.push(("{control_addr}", control(&desk).to_string()));
        current.running = Some(Running { runtime, desk });
    }
    if let Some(file) = setup.and_then(|setup| setup.get("payload_file")) {
        write_payload_file(&current, file);
    }
    if let Some(kind) = setup.and_then(|setup| setup.get("join_code")) {
        let code = current.fresh_code();
        match kind.as_str() {
            Some("fresh") => {}
            Some("used") => current.consume(&code, &tmp),
            other => panic!("{id}: setup join_code {other:?}"),
        }
        current.vars.push(("{join_code}", code));
    }
    for step in &steps {
        current.run_step(step);
    }
    current.finish();
}

fn write_payload_file(case: &Case, file: &Value) {
    let path = case.expand(&Value::Sequence(vec![file["path"].clone()])).remove(0);
    let bytes = usize::try_from(file["bytes"].as_u64().expect("payload_file bytes")).expect("bytes fit in usize");
    let shell = r#"{"a":""}"#;
    let content = format!(r#"{{"a":"{}"}}"#, "x".repeat(bytes - shell.len()));
    assert_eq!(content.len(), bytes, "{}: payload file size", case.id);
    std::fs::write(&path, content).unwrap_or_else(|e| panic!("{}: write {path}: {e}", case.id));
}

fn case_argvs(case: &Value) -> Vec<Vec<&str>> {
    let mut argvs: Vec<&Value> = case.get("argv").into_iter().collect();
    if let Some(steps) = case["steps"].as_sequence() {
        argvs.extend(steps.iter().filter_map(|step| step.get("argv")));
    }
    argvs
        .into_iter()
        .map(|argv| {
            argv.as_sequence()
                .expect("argv is a list")
                .iter()
                .map(|arg| arg.as_str().expect("argv items are text"))
                .collect()
        })
        .collect()
}

fn harness_case(id: &str) -> bool {
    id == "mcp-requires-env" || id.starts_with("hook-deny-")
}

#[test]
fn x_5_every_m1_command_has_a_case_that_runs() {
    let doc = contract_yaml("cli/commands.yaml");
    let cases = doc["cases"].as_sequence().expect("cases list");
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        assert!(CASES.contains(&id) || harness_case(id), "no x_5 test runs case {id}");
    }
    for command in doc["commands"].as_sequence().expect("commands list") {
        if command["stage"].as_str() != Some("m1") {
            continue;
        }
        let path: Vec<&str> = command["path"]
            .as_sequence()
            .expect("command path")
            .iter()
            .map(|part| part.as_str().expect("path parts are text"))
            .collect();
        let covered = cases.iter().any(|case| {
            case_argvs(case).iter().any(|argv| argv.starts_with(&path))
                || (path == ["desk", "join-code"] && case["setup"].get("join_code").is_some())
        });
        assert!(covered, "m1 command `ail {}` has no case in cli/commands.yaml", path.join(" "));
    }
}

fn run_listed(list: &str, ids: &[&str]) {
    let doc = contract_yaml("cli/commands.yaml");
    let cases = doc[list]
        .as_sequence()
        .unwrap_or_else(|| panic!("cli/commands.yaml has no {list} list"));
    for id in ids {
        let case = cases
            .iter()
            .find(|case| case["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("cli/commands.yaml has no {list} case {id}"));
        run_case(id, case);
    }
}

#[test]
fn x_5_contract_cli_cases() {
    run_listed("cases", &CASES);
}

#[test]
fn x_5_contract_rc_cli_cases() {
    run_listed("rc_cases", &RC_CASES);
}
