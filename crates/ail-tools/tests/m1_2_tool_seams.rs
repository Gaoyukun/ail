use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use ail_harness::OsProcessTree;
use ail_proto::NOT_IMPLEMENTED;
use ail_tools::{
    ALWAYS, ContentBlock, HostParam, JobHost, JobHostConfig, MachineDir, MachineSet, ToolCtx, ToolError,
    ToolExec, ToolHost, ToolOutput, ToolSpec, WorkspaceCall, tool_specs,
};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

fn machine(name: &str, cwd: &str) -> MachineDir {
    MachineDir {
        name: name.to_string(),
        cwd: cwd.to_string(),
    }
}

fn ctx() -> ToolCtx {
    ToolCtx {
        session_id: "s1".to_string(),
        machine_set: MachineSet::new(machine("home", "."), vec![machine("lab", "/srv/lab")])
            .expect("two machines"),
        permissions: BTreeSet::from([ALWAYS.to_string()]),
    }
}

fn echo<'a>(
    _host: &'a ToolHost,
    ctx: &'a ToolCtx,
    args: Map<String, Value>,
) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
    Box::pin(async move {
        match args.get("text").and_then(Value::as_str) {
            Some(text) => Ok(ToolOutput::text(format!("{}: {text}", ctx.session_id))),
            None => Err(ToolError::new("INVALID_ARGUMENT", "text is required")),
        }
    })
}

#[test]
fn m1_2_tool_registry_names_are_unique() {
    let specs = tool_specs();
    let names: BTreeSet<&str> = specs.iter().map(|spec| spec.name).collect();
    assert_eq!(names.len(), specs.len());
}

#[test]
fn m1_2_machine_set_always_holds_home() {
    let set = ctx().machine_set;
    assert_eq!(set.home(), "home");
    assert!(set.contains("home") && set.contains("lab"));
    assert!(set.is_multi());
    assert!(!MachineSet::new(machine("home", "."), Vec::new()).expect("one machine").is_multi());
}

fn job_host(dir: &Path) -> JobHost {
    JobHost::open(JobHostConfig::new(dir.to_path_buf(), Arc::new(OsProcessTree::new()), "dev-m1-2-tool-seams"))
        .expect("open the job host")
}

#[tokio::test]
async fn m1_2_tool_host_answers_unknown_tools_not_implemented() {
    let jobs = tempfile::tempdir().expect("temp dir");
    let host = ToolHost::new(job_host(jobs.path()));
    let call = WorkspaceCall {
        tool: "missing".to_string(),
        args: Map::new(),
    };
    let err = host.call(&ctx(), call).await.unwrap_err();
    assert_eq!(err.code, NOT_IMPLEMENTED);
}

#[tokio::test]
async fn m1_2_tool_spec_runs_its_daemon_handler() {
    let spec = ToolSpec {
        name: "echo",
        permission: ALWAYS,
        description: "echo the text back".to_string(),
        params: json!({ "type": "object" }),
        host: HostParam::Single,
        output_max_bytes: 1024,
        exec: ToolExec::Daemon(echo),
    };
    let ToolExec::Daemon(run) = spec.exec else {
        panic!("echo runs on the daemon");
    };
    let jobs = tempfile::tempdir().expect("temp dir");
    let host = ToolHost::new(job_host(jobs.path()));
    let mut args = Map::new();
    args.insert("text".to_string(), json!("hi"));
    let output = run(&host, &ctx(), args).await.unwrap();
    assert_eq!(
        output.content,
        vec![ContentBlock::Text {
            text: "s1: hi".to_string()
        }]
    );
    let err = run(&host, &ctx(), Map::new()).await.unwrap_err();
    assert_eq!(err.to_string(), "INVALID_ARGUMENT: text is required");
}
