use std::fs;
use std::time::Duration;

use ail_git::{
    CliGit, GIT_FAILED, GitCall, GitOps, GitOutput, GitRunner, Landing, SystemGit,
    run_with_remove_retry,
};
use ail_testkit::{commit_files, git, init_repo, set_identity, temp_dir};

#[test]
fn worktree_add_and_land_attach_and_cleanly_detach_local_submodules() {
    let root = temp_dir();
    let projects = root.path().join("projects");
    let sub_origin = root.path().join("sub-origin");
    init_repo(&sub_origin);
    set_identity(&sub_origin);
    let sub_sha = commit_files(&sub_origin, &[("include/config.h", "#define CFG 0x42\n")], "sub init");

    let repo = projects.join("app");
    init_repo(&repo);
    set_identity(&repo);
    commit_files(&repo, &[("README.md", "app\n")], "initial");
    git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            sub_origin.to_str().unwrap(),
            "vendor/sdk",
        ],
    );
    git(&repo, &["commit", "--quiet", "-m", "add submodule"]);

    let ops = CliGit::new();
    let wt = ops.worktree_add(&repo, "sub-card", "main").expect("worktree_add with submodule");
    let wt_header = wt.path.join("vendor/sdk/include/config.h");
    assert!(wt_header.is_file(), "submodule files are populated inside the new worktree");
    assert_eq!(
        fs::read_to_string(&wt_header).unwrap().replace("\r\n", "\n"),
        "#define CFG 0x42\n"
    );
    assert_eq!(git(&wt.path.join("vendor/sdk"), &["rev-parse", "HEAD"]), sub_sha);

    let head = commit_files(&wt.path, &[("src/main.c", "#include \"config.h\"\n")], "use submodule header");
    ops.land(
        &repo,
        "sub-card",
        &Landing {
            worktree_id: "wt-sub".to_string(),
            target: "main".to_string(),
            expected_head: head,
            message: "feat: use submodule header".to_string(),
        },
    )
    .expect("land worktree with attached submodule cleanly");
    assert!(!wt.path.exists(), "worktree directory and submodule checkout removed cleanly");
    let list = git(&repo.join("vendor/sdk"), &["worktree", "list", "--porcelain"]);
    assert!(
        !list.contains("sub-card"),
        "submodule worktree registry pruned cleanly: {list}"
    );
}

#[test]
fn worktree_remove_retries_transient_file_locks_then_succeeds() {
    let call = GitCall::new(None, &["worktree", "remove", "--force", "/tmp/wt"]);
    let mut attempts = 0usize;
    let out = run_with_remove_retry(&call, &[Duration::ZERO; 3], || {
        attempts += 1;
        if attempts < 3 {
            Ok(GitOutput {
                code: Some(128),
                stdout: Vec::new(),
                stderr: b"error: failed to delete '/tmp/wt': Permission denied".to_vec(),
            })
        } else {
            Ok(GitOutput {
                code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    })
    .expect("retry succeeds");
    assert_eq!((attempts, out.code), (3, Some(0)));
}

#[test]
fn worktree_remove_does_not_retry_non_lock_failures_or_other_commands() {
    let remove = GitCall::new(None, &["worktree", "remove", "--force", "/tmp/wt"]);
    let mut attempts = 0usize;
    let out = run_with_remove_retry(&remove, &[Duration::ZERO; 3], || {
        attempts += 1;
        Ok(GitOutput {
            code: Some(128),
            stdout: Vec::new(),
            stderr: b"fatal: '/tmp/wt' is not a working tree".to_vec(),
        })
    })
    .expect("non-lock failure returns immediately");
    assert_eq!((attempts, out.code), (1, Some(128)));

    let status = GitCall::new(None, &["status", "--porcelain"]);
    let mut status_attempts = 0usize;
    run_with_remove_retry(&status, &[Duration::ZERO; 3], || {
        status_attempts += 1;
        Ok(GitOutput {
            code: Some(128),
            stdout: Vec::new(),
            stderr: b"Permission denied".to_vec(),
        })
    })
    .expect("non-remove command returns immediately");
    assert_eq!(status_attempts, 1);
}

#[test]
fn git_call_timeout_scales_heavy_commands_and_kills_hung_subprocess() {
    let light = GitCall::new(None, &["status", "--porcelain"]);
    let heavy = GitCall::new(None, &["worktree", "add", "/tmp/x", "HEAD"]);
    assert_eq!(light.effective_timeout(), Duration::from_secs(120));
    assert_eq!(heavy.effective_timeout(), Duration::from_secs(480));

    let mut hung = GitCall::new(None, &["-c", "alias.hang=!sleep 5", "hang"]);
    hung.timeout = Some(Duration::from_millis(80));
    let err = SystemGit.run(&hung).expect_err("hung git command must time out");
    assert_eq!(err.code, GIT_FAILED);
    assert!(err.message.contains("timed out"), "{}", err.message);
}
