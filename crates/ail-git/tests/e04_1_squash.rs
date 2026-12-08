use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ail_git::{CliGit, GitOps, Landing, WORKTREES_DIR, worktree_branch};
use ail_testkit::{commit_count, commit_files, git, init_repo, set_identity, temp_dir};

#[test]
fn e04_1_one_worktree_lands_as_one_squash_commit_and_leaves_no_dir_or_branch() {
    let root = temp_dir();
    let projects = root.path().join("projects");
    let repo = projects.join("app");
    init_repo(&repo);
    set_identity(&repo);
    let base = commit_files(&repo, &[("README.md", "app\n"), ("old.txt", "old\n")], "initial");
    let ops = CliGit::new();

    let worktree = ops.worktree_add(&repo, "t1", "main").expect("add t1");
    assert_eq!(worktree.branch, worktree_branch("t1"));
    assert_eq!(worktree.base, base);
    assert_eq!(worktree.path, projects.join(WORKTREES_DIR).join("t1").join("app"));
    commit_files(&worktree.path, &[("src/a.txt", "a1\n")], "wip 1");
    commit_files(&worktree.path, &[("src/a.txt", "a2\n"), ("src/b.txt", "b\n")], "wip 2");
    fs::remove_file(worktree.path.join("old.txt")).expect("delete old.txt");
    let head = commit_files(&worktree.path, &[], "wip 3");

    let inspection = ops.inspect(&repo, "t1", "main").expect("inspect t1");
    assert_eq!(inspection.head, head);
    assert!(inspection.clean);
    assert_eq!(inspection.changed_paths, ["old.txt", "src/a.txt", "src/b.txt"]);

    let landing = Landing {
        worktree_id: "7".to_string(),
        target: "main".to_string(),
        expected_head: head.clone(),
        message: "feat: a and b\n\nSquashed from t1.\n".to_string(),
    };
    let commit = ops.land(&repo, "t1", &landing).expect("land t1");

    assert_eq!(commit_count(&repo), 2, "main gained exactly one commit");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&repo, &["rev-parse", "HEAD^"]), base);
    assert_eq!(git(&repo, &["rev-parse", "HEAD^{tree}"]), git(&repo, &["rev-parse", &format!("{head}^{{tree}}")]));
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%B"]),
        "feat: a and b\n\nSquashed from t1.\n\nAil-Worktree: 7"
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert!(!worktree.path.exists(), "the worktree directory is deleted");
    assert!(!projects.join(WORKTREES_DIR).join("t1").exists(), "the empty group directory is deleted");
    assert_eq!(git(&repo, &["branch", "--list", "ail/*"]), "", "the temporary branch is deleted");
    assert_eq!(git(&repo, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);

    let again = ops.land(&repo, "t1", &landing).expect("landing the same worktree again resumes");
    assert_eq!(again, commit, "a repeated landing finds its commit by the trailer and writes none");
    assert_eq!(commit_count(&repo), 2);
}

fn backdate(file: &Path) {
    fs::File::options()
        .write(true)
        .open(file)
        .and_then(|f| f.set_modified(SystemTime::now() - Duration::from_secs(3600)))
        .unwrap_or_else(|e| panic!("backdate {}: {e}", file.display()));
}

fn index_bytes(dir: &Path) -> Vec<u8> {
    let index = git(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    fs::read(&index).unwrap_or_else(|e| panic!("read {index}: {e}"))
}

#[test]
fn e04_1_read_only_probes_leave_the_index_alone() {
    let root = temp_dir();
    let repo = root.path().join("projects").join("app");
    init_repo(&repo);
    set_identity(&repo);
    commit_files(&repo, &[("README.md", "app\n")], "initial");
    let ops = CliGit::new();
    let worktree = ops.worktree_add(&repo, "t1", "main").expect("add t1");
    commit_files(&worktree.path, &[("src/a.txt", "a\n")], "wip");
    fs::write(worktree.path.join("README.md"), "edited\n").expect("edit README.md");
    backdate(&repo.join("README.md"));
    backdate(&worktree.path.join("src/a.txt"));
    let before = (index_bytes(&repo), index_bytes(&worktree.path));

    ops.ensure_clone(&repo, None, Some("main")).expect("the stat-stale checkout is clean");
    let inspection = ops.inspect(&repo, "t1", "main").expect("inspect t1");

    assert!(!inspection.clean);
    assert_eq!(inspection.changed_paths, ["README.md", "src/a.txt"]);
    assert!(
        (index_bytes(&repo), index_bytes(&worktree.path)) == before,
        "ensure_clone and inspect leave both indexes as they were, so they never took index.lock"
    );
}
