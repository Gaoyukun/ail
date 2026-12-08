use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use ail_harness::{ProcessTree, TreeCommand};
use ail_testkit::FaultProcessTree;

fn long_running() -> TreeCommand {
    let (program, args) = if cfg!(windows) {
        ("ping", vec!["-n", "30", "127.0.0.1"])
    } else {
        ("sleep", vec!["30"])
    };
    TreeCommand {
        program: PathBuf::from(program),
        args: args.into_iter().map(String::from).collect(),
        cwd: env::temp_dir(),
        env: BTreeMap::new(),
        env_remove: Vec::new(),
    }
}

#[test]
fn m1_2_fault_process_tree_leaves_a_survivor_after_terminate() {
    let process = FaultProcessTree.spawn(&long_running()).unwrap();
    let pid = process.child.pid();
    assert_eq!(process.tree.pids().unwrap(), vec![pid]);
    process.tree.terminate().unwrap();
    assert_eq!(process.tree.pids().unwrap(), vec![pid]);
}
