use std::collections::BTreeSet;
use std::path::PathBuf;

use ail_git::{CliGit, GitError, GitOps, Inspection, Landing, Worktree, worktree_branch, worktree_path};
use ail_testkit::{FaultGit, Scratch, commit_files, contract_yaml, git, init_repo, set_identity, temp_dir, write_files};
use serde_yaml::{Mapping, Value};

const PROJECT: &str = "app";
const WORKTREE_ID: &str = "w-contract";

struct Stage {
    _root: Scratch,
    projects: PathBuf,
    repo: PathBuf,
    git: CliGit,
    name: Option<String>,
    main_head: String,
    worktree_head: Option<String>,
}

enum Done {
    Added(Result<Worktree, GitError>),
    Inspected(Result<Inspection, GitError>),
    Landed(Result<String, GitError>),
    LandedTwice(Result<String, GitError>, Result<String, GitError>),
    Discarded(Result<(), GitError>),
}

fn keys(map: &Mapping, allowed: &[&str], what: &str, case: &str) {
    for key in map.keys() {
        let key = key.as_str().unwrap_or_else(|| panic!("{case}: {what} has a non-text key {key:?}"));
        assert!(allowed.contains(&key), "{case}: {what} has an unknown key {key}; the test reads {allowed:?}");
    }
}

fn text(value: &Value, case: &str, what: &str) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{case}: {what} is not text: {value:?}"))
        .to_string()
}

fn edits(value: &Value, case: &str) -> Vec<(String, String)> {
    value
        .as_sequence()
        .unwrap_or_else(|| panic!("{case}: expected a list of edits, got {value:?}"))
        .iter()
        .map(|edit| match edit {
            Value::String(path) => (path.clone(), format!("{path} from {case}\n")),
            Value::Mapping(map) => {
                keys(map, &["path", "content"], "an edit", case);
                (text(&edit["path"], case, "path"), format!("{}\n", text(&edit["content"], case, "content")))
            }
            other => panic!("{case}: an edit is a path or {{path, content}}, not {other:?}"),
        })
        .collect()
}

fn pairs(edits: &[(String, String)]) -> Vec<(&str, &str)> {
    edits.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect()
}

impl Stage {
    fn open(case: &str) -> Stage {
        let root = temp_dir();
        let projects = root.path().join("projects");
        let repo = projects.join(PROJECT);
        init_repo(&repo);
        set_identity(&repo);
        let main_head = commit_files(
            &repo,
            &[("README.md", "app\n"), (".gitignore", "target/\nnode_modules/\n")],
            &format!("initial for {case}"),
        );
        Stage {
            _root: root,
            projects,
            repo,
            git: CliGit::new(),
            name: None,
            main_head,
            worktree_head: None,
        }
    }

    fn worktree(&self) -> PathBuf {
        let name = self.name.as_deref().expect("the case names a worktree");
        worktree_path(&self.repo, name).expect("worktree path")
    }

    fn main(&self) -> String {
        git(&self.repo, &["rev-parse", "refs/heads/main"])
    }

    fn given(&mut self, case: &str, given: &Mapping) {
        keys(
            given,
            &[
                "main_commits",
                "worktree",
                "edits",
                "commits_in_worktree",
                "clean",
                "edits_in_worktree",
                "main_advanced_meanwhile",
                "uncommitted",
                "checkout_uncommitted",
                "gitignored_files_present",
            ],
            "given",
            case,
        );
        if let Some(count) = given.get("main_commits") {
            let count = count.as_u64().unwrap_or_else(|| panic!("{case}: main_commits is a count"));
            for index in 1..count {
                commit_files(&self.repo, &[(&format!("main/{index}.txt"), "main\n")], "main history");
            }
            self.main_head = self.main();
        }
        if let Some(name) = given.get("worktree") {
            let name = text(name, case, "worktree");
            self.git.worktree_add(&self.repo, &name, "main").unwrap_or_else(|e| panic!("{case}: add {name}: {e}"));
            self.name = Some(name);
        }
        let worktree = self.name.as_ref().map(|_| self.worktree());
        let inside = || worktree.clone().unwrap_or_else(|| panic!("{case}: the edits need a worktree"));
        if let Some(steps) = given.get("edits") {
            for step in steps.as_sequence().unwrap_or_else(|| panic!("{case}: edits is a list")) {
                let step = step.as_mapping().unwrap_or_else(|| panic!("{case}: an edit step is a map"));
                keys(step, &["write", "commit"], "an edit step", case);
                if let Some(path) = step.get("write") {
                    let path = text(path, case, "write");
                    write_files(&inside(), &[(&path, &format!("{path} from {case}\n"))]);
                }
                if step.get("commit").and_then(Value::as_bool) == Some(true) {
                    git(&inside(), &["add", "--all"]);
                    git(&inside(), &["commit", "--quiet", "-m", "step"]);
                }
            }
        }
        if let Some(count) = given.get("commits_in_worktree") {
            let count = count.as_u64().unwrap_or_else(|| panic!("{case}: commits_in_worktree is a count"));
            for index in 0..count {
                let path = format!("src/w{index}.txt");
                commit_files(&inside(), &[(&path, &format!("{index}\n"))], &format!("intermediate {index}"));
            }
        }
        if let Some(changes) = given.get("edits_in_worktree") {
            commit_files(&inside(), &pairs(&edits(changes, case)), "worktree edits");
        }
        if let Some(changes) = given.get("main_advanced_meanwhile") {
            commit_files(&self.repo, &pairs(&edits(changes, case)), "main moved on");
        }
        if let Some(changes) = given.get("uncommitted") {
            write_files(&inside(), &pairs(&edits(changes, case)));
        }
        if let Some(changes) = given.get("checkout_uncommitted") {
            write_files(&self.repo, &pairs(&edits(changes, case)));
        }
        if let Some(changes) = given.get("gitignored_files_present") {
            write_files(&inside(), &pairs(&edits(changes, case)));
        }
        if let Some(clean) = given.get("clean") {
            let status = git(&inside(), &["status", "--porcelain"]);
            assert_eq!(status.is_empty(), clean.as_bool() == Some(true), "{case}: worktree status {status:?}");
        }
        if let Some(worktree) = &worktree {
            self.worktree_head = Some(git(worktree, &["rev-parse", "HEAD"]));
        }
    }

    fn resolve(&self, value: &Value, case: &str) -> String {
        match text(value, case, "a revision").as_str() {
            "main_head" => self.main_head.clone(),
            "worktree_head" => self.worktree_head.clone().unwrap_or_else(|| panic!("{case}: no worktree head")),
            literal => literal.to_string(),
        }
    }

    fn landing(&self, args: &Value, case: &str) -> (String, Landing) {
        let map = args.as_mapping().unwrap_or_else(|| panic!("{case}: land takes a map"));
        keys(map, &["name", "target", "expected_head", "message"], "land", case);
        (
            text(&args["name"], case, "name"),
            Landing {
                worktree_id: WORKTREE_ID.to_string(),
                target: text(&args["target"], case, "target"),
                expected_head: self.resolve(&args["expected_head"], case),
                message: text(&args["message"], case, "message"),
            },
        )
    }

    fn act(&mut self, case: &str, act: &Mapping, ops: &dyn GitOps) -> Done {
        assert_eq!(act.len(), 1, "{case}: do holds exactly one operation");
        let (op, args) = act.iter().next().expect("one operation");
        let op = text(op, case, "operation");
        let name = || text(&args["name"], case, "name");
        match op.as_str() {
            "worktree_add" => {
                keys(args.as_mapping().expect("map"), &["name"], "worktree_add", case);
                self.name = Some(name());
                Done::Added(ops.worktree_add(&self.repo, &name(), "main"))
            }
            "inspect" => {
                keys(args.as_mapping().expect("map"), &["name", "base"], "inspect", case);
                Done::Inspected(ops.inspect(&self.repo, &name(), &self.resolve(&args["base"], case)))
            }
            "land" => {
                let (name, landing) = self.landing(args, case);
                Done::Landed(ops.land(&self.repo, &name, &landing))
            }
            "land_twice" => {
                let (name, landing) = self.landing(args, case);
                let first = ops.land(&self.repo, &name, &landing);
                let second = ops.land(&self.repo, &name, &landing);
                Done::LandedTwice(first, second)
            }
            "discard" => {
                keys(args.as_mapping().expect("map"), &["name"], "discard", case);
                Done::Discarded(ops.discard(&self.repo, &name()))
            }
            other => panic!("{case}: unknown operation {other}"),
        }
    }
}

fn error_of(done: &Done) -> Option<&GitError> {
    match done {
        Done::Added(Err(err)) | Done::Inspected(Err(err)) | Done::Landed(Err(err)) | Done::Discarded(Err(err)) => {
            Some(err)
        }
        _ => None,
    }
}

fn outcome_code<T>(result: &Result<T, GitError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(err) => err.code,
    }
}

fn check(stage: &Stage, case: &str, before: &str, done: &Done, expect: &Mapping) {
    keys(
        expect,
        &[
            "dir_exists",
            "branch",
            "branch_points_to",
            "clean",
            "changed_paths",
            "main_new_commits",
            "new_commit_parent",
            "new_commit_tree_contains_all_worktree_changes",
            "message_trailer",
            "branch_exists",
            "checkout_head",
            "checkout_clean",
            "tree_has",
            "tree_lacks",
            "error",
            "first",
            "second",
            "detail_contains",
        ],
        "expect",
        case,
    );
    let main = stage.main();
    let name = stage.name.clone().expect("every case names a worktree");
    let branch = worktree_branch(&name);
    if !expect.contains_key("error") {
        if let Some(err) = error_of(done) {
            panic!("{case}: unexpected {err}");
        }
    }
    for (key, want) in expect {
        let key = key.as_str().expect("text key");
        match key {
            "dir_exists" => match want {
                Value::Bool(exists) => assert_eq!(stage.worktree().exists(), *exists, "{case}: worktree dir"),
                Value::String(path) => {
                    let path = stage.projects.join(path.replace("<project>", PROJECT));
                    assert!(path.is_dir(), "{case}: {} is not a directory", path.display());
                    assert_eq!(path, stage.worktree(), "{case}: the worktree sits at the contract path");
                }
                other => panic!("{case}: dir_exists is a bool or a path, not {other:?}"),
            },
            "branch" => {
                assert_eq!(text(want, case, "branch"), branch, "{case}: branch name");
                let Done::Added(Ok(added)) = done else { panic!("{case}: branch is checked after worktree_add") };
                assert_eq!(added.branch, branch, "{case}: reported branch");
                git(&stage.repo, &["rev-parse", "--verify", &format!("refs/heads/{branch}")]);
            }
            "branch_points_to" => {
                let head = git(&stage.repo, &["rev-parse", &format!("refs/heads/{branch}")]);
                assert_eq!(head, stage.resolve(want, case), "{case}: branch head");
                let Done::Added(Ok(added)) = done else { panic!("{case}: branch_points_to follows worktree_add") };
                assert_eq!(added.base, head, "{case}: reported base");
            }
            "clean" | "changed_paths" => {
                let Done::Inspected(Ok(inspection)) = done else { panic!("{case}: {key} follows inspect: {:?}", error_of(done)) };
                if key == "clean" {
                    assert_eq!(Some(inspection.clean), want.as_bool(), "{case}: clean");
                } else {
                    let wanted: Vec<String> = want
                        .as_sequence()
                        .expect("changed_paths list")
                        .iter()
                        .map(|path| text(path, case, "changed path"))
                        .collect();
                    assert_eq!(inspection.changed_paths, wanted, "{case}: changed paths");
                    assert_eq!(inspection.head, stage.worktree_head.clone().unwrap(), "{case}: inspected head");
                }
            }
            "main_new_commits" => {
                let count = git(&stage.repo, &["rev-list", "--count", &format!("{before}..refs/heads/main")]);
                assert_eq!(count.parse::<u64>().ok(), want.as_u64(), "{case}: new commits on main");
            }
            "new_commit_parent" => {
                assert!(
                    matches!(text(want, case, "parent").as_str(), "previous_main_head" | "advanced_main_head"),
                    "{case}: unknown parent {want:?}"
                );
                assert_eq!(git(&stage.repo, &["rev-parse", "refs/heads/main^"]), before, "{case}: squash parent");
                let parents = git(&stage.repo, &["rev-list", "--parents", "-n", "1", "refs/heads/main"]);
                assert_eq!(parents.split(' ').count(), 2, "{case}: a squash commit has one parent: {parents}");
            }
            "new_commit_tree_contains_all_worktree_changes" => {
                assert_eq!(want.as_bool(), Some(true));
                let head = stage.worktree_head.clone().expect("worktree head");
                let fork = git(&stage.repo, &["merge-base", before, &head]);
                let changed = git(&stage.repo, &["diff", "--name-only", "--no-renames", &fork, &head]);
                assert!(!changed.is_empty(), "{case}: the worktree changed something");
                for path in changed.lines() {
                    assert_eq!(
                        git(&stage.repo, &["rev-parse", &format!("refs/heads/main:{path}")]),
                        git(&stage.repo, &["rev-parse", &format!("{head}:{path}")]),
                        "{case}: {path} lands as the worktree has it"
                    );
                }
            }
            "message_trailer" => {
                let want = text(want, case, "trailer").replace("<worktree_id>", WORKTREE_ID);
                let trailers = git(&stage.repo, &["log", "-1", "--format=%(trailers:only,unfold)", "refs/heads/main"]);
                assert!(trailers.lines().any(|line| line == want), "{case}: trailers {trailers:?} lack {want}");
            }
            "branch_exists" => {
                let listed = git(&stage.repo, &["branch", "--list", &branch]);
                assert_eq!(!listed.is_empty(), want.as_bool().unwrap(), "{case}: branch {branch}: {listed:?}");
            }
            "checkout_head" => {
                assert_eq!(text(want, case, "checkout_head"), "new_commit");
                let Done::Landed(Ok(commit)) = done else { panic!("{case}: checkout_head follows a landing") };
                assert_eq!(&git(&stage.repo, &["rev-parse", "HEAD"]), commit, "{case}: checkout HEAD");
                assert_eq!(&main, commit, "{case}: main");
            }
            "checkout_clean" => {
                let status = git(&stage.repo, &["status", "--porcelain"]);
                assert_eq!(status.is_empty(), want.as_bool().unwrap(), "{case}: checkout status {status:?}");
            }
            "tree_has" | "tree_lacks" => {
                let listed = git(&stage.repo, &["ls-tree", "-r", "--name-only", "refs/heads/main"]);
                let tree: BTreeSet<&str> = listed.lines().collect();
                for path in want.as_sequence().expect("path list") {
                    let path = text(path, case, "path");
                    assert_eq!(tree.contains(path.as_str()), key == "tree_has", "{case}: {key} {path}: {tree:?}");
                }
            }
            "error" => {
                let err = error_of(done).unwrap_or_else(|| panic!("{case}: expected {want:?}, the operation succeeded"));
                assert_eq!(err.code, text(want, case, "error"), "{case}: {err}");
            }
            "first" | "second" => {
                let Done::LandedTwice(first, second) = done else { panic!("{case}: {key} follows land_twice") };
                let result = if key == "first" { first } else { second };
                assert_eq!(outcome_code(result), text(want, case, key), "{case}: {key} landing: {result:?}");
            }
            "detail_contains" => {
                let err = error_of(done).unwrap_or_else(|| panic!("{case}: detail_contains needs an error"));
                for part in want.as_sequence().expect("detail parts") {
                    let part = text(part, case, "detail part");
                    assert!(err.message.contains(&part), "{case}: {err} lacks {part:?}");
                }
            }
            other => panic!("{case}: unhandled expectation {other}"),
        }
    }
}

fn fault_for(case: &str, fault: &Value) -> FaultGit {
    let map = fault.as_mapping().unwrap_or_else(|| panic!("{case}: fault is a map"));
    if let Some(step) = map.get("fail_after") {
        keys(map, &["fail_after"], "fault", case);
        return FaultGit::fail_after(&text(step, case, "fail_after"));
    }
    keys(map, &["fail_command", "stderr"], "fault", case);
    FaultGit::fail_command(&text(&fault["fail_command"], case, "fail_command"), &text(&fault["stderr"], case, "stderr"))
}

#[test]
fn contract_git_cases() {
    let doc = contract_yaml("git/cases.yaml");
    let cases = doc["cases"].as_sequence().expect("git/cases.yaml has cases");
    assert!(!cases.is_empty());
    for case in cases {
        let map = case.as_mapping().expect("a case is a map");
        let id = text(&case["id"], "case", "id");
        keys(map, &["id", "given", "do", "expect", "fault"], "the case", &id);
        let mut stage = Stage::open(&id);
        if let Some(given) = case.get("given") {
            stage.given(&id, given.as_mapping().unwrap_or_else(|| panic!("{id}: given is a map")));
        }
        let before = stage.main();
        let act = case["do"].as_mapping().unwrap_or_else(|| panic!("{id}: do is a map"));
        let fault = case.get("fault").map(|fault| fault_for(&id, fault));
        let done = match &fault {
            Some(fault) => stage.act(&id, act, fault),
            None => {
                let git = stage.git.clone();
                stage.act(&id, act, &git)
            }
        };
        if let Some(fault) = &fault {
            assert!(fault.fired(), "{id}: the fault never fired");
        }
        let expect = case["expect"].as_mapping().unwrap_or_else(|| panic!("{id}: expect is a map"));
        check(&stage, &id, &before, &done, expect);
        let scratch = stage.worktree().with_file_name(".trailers");
        assert!(!scratch.exists(), "{id}: {} is left behind", scratch.display());
    }
}
