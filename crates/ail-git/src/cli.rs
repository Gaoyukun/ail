use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::run::{GitCall, GitOutput, GitRunner, SystemGit};
use crate::{
    CHECKOUT_DIRTY, Committed, GIT_FAILED, GitError, GitOps, HEAD_MISMATCH, INVALID_ARGUMENT, Inspection, Landing,
    MERGE_CONFLICT, NOT_FOUND, NOTHING_TO_LAND, WORKTREE_DIRTY, WORKTREE_TRAILER, Worktree, trailers, worktree_branch,
    worktree_path,
};

#[derive(Clone)]
pub struct CliGit {
    runner: Arc<dyn GitRunner>,
}

impl CliGit {
    pub fn new() -> CliGit {
        CliGit::with_runner(Arc::new(SystemGit))
    }

    pub fn with_runner(runner: Arc<dyn GitRunner>) -> CliGit {
        CliGit { runner }
    }

    pub(crate) fn output(&self, call: &GitCall) -> Result<GitOutput, GitError> {
        self.runner.run(call)
    }

    pub(crate) fn succeed(&self, call: &GitCall) -> Result<Vec<u8>, GitError> {
        let output = self.output(call)?;
        if output.code == Some(0) {
            Ok(output.stdout)
        } else {
            Err(call.failed(&output))
        }
    }

    fn git(&self, dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, GitError> {
        self.succeed(&GitCall::new(dir, args))
    }

    fn text(&self, dir: &Path, args: &[&str]) -> Result<String, GitError> {
        let call = GitCall::new(Some(dir), args);
        let bytes = self.succeed(&call)?;
        String::from_utf8(bytes)
            .map(|s| s.trim().to_string())
            .map_err(|_| GitError::new(GIT_FAILED, format!("{} printed non-UTF-8 output", call.describe())))
    }

    fn verify(&self, dir: &Path, rev: &str) -> Result<Option<String>, GitError> {
        let call = GitCall::new(Some(dir), &["rev-parse", "--verify", "--quiet", rev]);
        let output = self.output(&call)?;
        match output.code {
            Some(0) => Ok(Some(String::from_utf8_lossy(&output.stdout).trim().to_string())),
            Some(1) => Ok(None),
            _ => Err(call.failed(&output)),
        }
    }

    fn current_branch(&self, dir: &Path) -> Result<Option<String>, GitError> {
        let call = GitCall::new(Some(dir), &["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let output = self.output(&call)?;
        match output.code {
            Some(0) => Ok(Some(String::from_utf8_lossy(&output.stdout).trim().to_string())),
            Some(1) => Ok(None),
            _ => Err(call.failed(&output)),
        }
    }

    fn status(&self, dir: &Path) -> Result<String, GitError> {
        self.text(dir, &["--no-optional-locks", "status", "--porcelain"])
    }

    fn submodule_gitlinks(&self, checkout: &Path) -> Result<Vec<(String, String)>, GitError> {
        if !checkout.join(".gitmodules").is_file() {
            return Ok(Vec::new());
        }
        let cfg = self.output(&GitCall::new(
            Some(checkout),
            &["config", "--file", ".gitmodules", "--get-regexp", "^submodule\\..*\\.path$"],
        ))?;
        if cfg.code != Some(0) || cfg.stdout.is_empty() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&cfg.stdout);
        let sub_paths: Vec<&str> = text
            .lines()
            .filter_map(|line| line.split_once(' ').map(|(_, path)| path.trim()))
            .filter(|path| !path.is_empty())
            .collect();
        if sub_paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["ls-tree", "-z", "HEAD", "--"];
        args.extend(sub_paths);
        let ls = self.output(&GitCall::new(Some(checkout), &args))?;
        if ls.code != Some(0) {
            return Ok(Vec::new());
        }
        let mut links = Vec::new();
        for record in ls.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let rec = String::from_utf8_lossy(record);
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split_whitespace();
            if let (Some("160000"), Some("commit"), Some(sha)) = (parts.next(), parts.next(), parts.next()) {
                links.push((path.to_string(), sha.to_string()));
            }
        }
        Ok(links)
    }

    fn attach_submodules(&self, main_repo: &Path, wt_path: &Path) -> Result<(), GitError> {
        for (sub_path, sha) in self.submodule_gitlinks(wt_path)? {
            let main_sub = main_repo.join(&sub_path);
            let wt_sub = wt_path.join(&sub_path);
            if !main_sub.join(".git").exists() || wt_sub.join(".git").exists() {
                continue;
            }
            self.git(Some(&main_sub), &["worktree", "add", "--quiet", "--detach", utf8(&wt_sub)?, &sha])?;
            self.attach_submodules(&main_sub, &wt_sub)?;
        }
        Ok(())
    }

    fn detach_submodules(&self, main_repo: &Path, wt_path: &Path) -> Result<(), GitError> {
        if !wt_path.join(".gitmodules").is_file() {
            return Ok(());
        }
        for (sub_path, _) in self.submodule_gitlinks(wt_path)? {
            let main_sub = main_repo.join(&sub_path);
            let wt_sub = wt_path.join(&sub_path);
            if !main_sub.join(".git").exists() {
                continue;
            }
            if wt_sub.exists() {
                self.detach_submodules(&main_sub, &wt_sub)?;
                if wt_sub.join(".git").exists() {
                    let _ = self.output(&GitCall::new(
                        Some(&main_sub),
                        &["worktree", "remove", "--force", utf8(&wt_sub)?],
                    ));
                }
            }
            let _ = self.output(&GitCall::new(Some(&main_sub), &["worktree", "prune"]));
        }
        Ok(())
    }

    fn commit_of(&self, dir: &Path, rev: &str) -> Result<String, GitError> {
        self.verify(dir, &format!("{rev}^{{commit}}"))?
            .ok_or_else(|| GitError::new(NOT_FOUND, format!("{rev} names no commit in {}", dir.display())))
    }

    fn require_dir(&self, path: &Path) -> Result<(), GitError> {
        if path.is_dir() {
            Ok(())
        } else {
            Err(GitError::new(NOT_FOUND, format!("no worktree at {}", path.display())))
        }
    }

    fn merge_tree(&self, repo: &Path, onto: &str, head: &str) -> Result<String, GitError> {
        let call = GitCall::new(
            Some(repo),
            &["merge-tree", "--write-tree", "--name-only", "--no-messages", onto, head],
        );
        let output = self.output(&call)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        match output.code {
            Some(0) => lines
                .next()
                .map(|tree| tree.trim().to_string())
                .ok_or_else(|| GitError::new(GIT_FAILED, format!("{} printed no tree", call.describe()))),
            Some(1) => {
                let conflicted: Vec<&str> = lines.skip(1).filter(|line| !line.is_empty()).collect();
                Err(GitError::new(
                    MERGE_CONFLICT,
                    format!("{head} conflicts with {onto} in: {}", conflicted.join(", ")),
                ))
            }
            _ => Err(call.failed(&output)),
        }
    }

    fn landed(&self, repo: &Path, landing: &Landing, target: &str) -> Result<Option<String>, GitError> {
        let expected = &landing.expected_head;
        if !is_object_id(expected) || self.verify(repo, &format!("{expected}^{{commit}}"))?.is_none() {
            return Ok(None);
        }
        let grep = format!("--grep={WORKTREE_TRAILER}: {}", landing.worktree_id);
        let range = format!("{expected}..{target}");
        let listed = self.git(
            Some(repo),
            &["log", "-z", "--format=%H%n%B", "--fixed-strings", &grep, &range, "--"],
        )?;
        for record in listed.split(|byte| *byte == 0).filter(|record| !record.is_empty()) {
            let Some(split) = record.iter().position(|byte| *byte == b'\n') else {
                return Err(GitError::new(GIT_FAILED, format!("git log in {} printed a record without a message", repo.display())));
            };
            if trailers::carries(&record[split + 1..], &landing.worktree_id) {
                return Ok(Some(String::from_utf8_lossy(&record[..split]).trim().to_string()));
            }
        }
        Ok(None)
    }

    fn nothing_since(&self, repo: &Path, path: &Path, branch: &str, commit: &str, expected: &str) -> Result<(), GitError> {
        let landed = format!("{commit} already landed worktree {}", path.display());
        let kept = format!("the directory and branch {branch} are kept");
        let head = self.head(path)?;
        if head != expected {
            return Err(GitError::new(
                HEAD_MISMATCH,
                format!("{landed}, but it is at {head}, not at the inspected {expected}; {kept}"),
            ));
        }
        let parent = self.commit_of(repo, &format!("{commit}^1"))?;
        let squashed = match self.merge_tree(repo, &parent, &head) {
            Ok(tree) => Some(tree),
            Err(err) if err.code == MERGE_CONFLICT => None,
            Err(err) => return Err(err),
        };
        let tree = self.text(repo, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")])?;
        if squashed.as_deref() != Some(tree.as_str()) {
            return Err(GitError::new(
                HEAD_MISMATCH,
                format!("{landed}, but its HEAD {head} has commits beyond what landed; {kept}"),
            ));
        }
        let dirty = self.status(path)?;
        if !dirty.is_empty() {
            return Err(GitError::new(
                WORKTREE_DIRTY,
                format!("{landed}, but it has uncommitted changes; {kept}:\n{dirty}"),
            ));
        }
        Ok(())
    }

    fn remove(&self, repo: &Path, path: &Path, branch: &str) -> Result<(), GitError> {
        if path.exists() {
            self.detach_submodules(repo, path)?;
            self.git(Some(repo), &["worktree", "remove", "--force", utf8(path)?])?;
        } else {
            self.git(Some(repo), &["worktree", "prune"])?;
        }
        if let Some(group) = path.parent()
            && group.is_dir()
            && fs::read_dir(group)
                .map_err(|err| GitError::new(GIT_FAILED, format!("cannot list {}: {err}", group.display())))?
                .next()
                .is_none()
        {
            remove_empty_group(group)?;
        }
        if self.verify(repo, &format!("refs/heads/{branch}"))?.is_some() {
            self.git(Some(repo), &["branch", "-D", branch])?;
        }
        Ok(())
    }
}

fn remove_empty_group(group: &Path) -> Result<(), GitError> {
    for attempt in 0..4 {
        match fs::remove_dir(group) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied && attempt < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(50 << attempt));
            }
            Err(err) => {
                return Err(GitError::new(
                    GIT_FAILED,
                    format!("cannot remove {}: {err}", group.display()),
                ));
            }
        }
    }
    Ok(())
}

impl Default for CliGit {
    fn default() -> CliGit {
        CliGit::new()
    }
}

fn utf8(path: &Path) -> Result<&str, GitError> {
    path.to_str()
        .ok_or_else(|| GitError::new(INVALID_ARGUMENT, format!("{} is not a UTF-8 path", path.display())))
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn canonical(path: &Path) -> Result<PathBuf, GitError> {
    path.canonicalize()
        .map_err(|err| GitError::new(GIT_FAILED, format!("cannot resolve {}: {err}", path.display())))
}

fn paths(dir: &Path, listing: &[u8]) -> Result<Vec<String>, GitError> {
    listing
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            String::from_utf8(path.to_vec())
                .map_err(|_| GitError::new(GIT_FAILED, format!("{}: a changed path is not UTF-8", dir.display())))
        })
        .collect()
}

fn pending_paths(dir: &Path, status: &[u8]) -> Result<Vec<String>, GitError> {
    paths(dir, status)?
        .into_iter()
        .map(|record| match (record.as_bytes().get(2), record.get(3..)) {
            (Some(b' '), Some(path)) if !path.is_empty() => Ok(path.to_string()),
            _ => Err(GitError::new(GIT_FAILED, format!("{}: unexpected status record {record:?}", dir.display()))),
        })
        .collect()
}

struct Entry {
    path: String,
    oid: String,
}

fn parse_tree(dir: &Path, listing: &[u8]) -> Result<Vec<Entry>, GitError> {
    let mut entries = Vec::new();
    for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let record = std::str::from_utf8(record)
            .map_err(|_| GitError::new(GIT_FAILED, format!("{}: a tracked path is not UTF-8", dir.display())))?;
        let malformed = || GitError::new(GIT_FAILED, format!("{}: unexpected ls-tree record {record:?}", dir.display()));
        let (meta, path) = record.split_once('\t').ok_or_else(malformed)?;
        let mut fields = meta.split(' ');
        let (Some(mode), Some(kind), Some(oid), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
            return Err(malformed());
        };
        if kind != "blob" || !(mode == "100644" || mode == "100755") {
            return Err(GitError::new(
                GIT_FAILED,
                format!("{}: {path} is a {kind} with mode {mode}; configuration files must be regular files", dir.display()),
            ));
        }
        entries.push(Entry {
            path: path.to_string(),
            oid: oid.to_string(),
        });
    }
    Ok(entries)
}

fn parse_batch(dir: &Path, entries: Vec<Entry>, mut out: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, GitError> {
    let mut files = BTreeMap::new();
    for entry in entries {
        let malformed = || GitError::new(GIT_FAILED, format!("{}: unexpected cat-file output for {}", dir.display(), entry.path));
        let line_end = out.iter().position(|b| *b == b'\n').ok_or_else(malformed)?;
        let header = std::str::from_utf8(&out[..line_end]).map_err(|_| malformed())?;
        let mut fields = header.split(' ');
        let (Some(oid), Some("blob"), Some(size), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
            return Err(malformed());
        };
        if oid != entry.oid {
            return Err(malformed());
        }
        let size: usize = size.parse().map_err(|_| malformed())?;
        let body_start = line_end + 1;
        let body_end = body_start + size;
        if out.len() <= body_end || out[body_end] != b'\n' {
            return Err(malformed());
        }
        files.insert(entry.path, out[body_start..body_end].to_vec());
        out = &out[body_end + 1..];
    }
    Ok(files)
}

impl GitOps for CliGit {
    fn ensure_clone(&self, dir: &Path, remote: Option<&str>, branch: Option<&str>) -> Result<String, GitError> {
        if !dir.exists() {
            let Some(remote) = remote else {
                return Err(GitError::new(
                    NOT_FOUND,
                    format!("no checkout at {} and the project has no remote to clone", dir.display()),
                ));
            };
            if let Some(parent) = dir.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| GitError::new(GIT_FAILED, format!("cannot create {}: {err}", parent.display())))?;
            }
            let target = dir.to_string_lossy();
            let mut args = vec!["clone", "--quiet"];
            if let Some(branch) = branch {
                args.extend(["--branch", branch]);
            }
            args.extend(["--", remote, &target]);
            self.git(None, &args)?;
        }
        let top = self.text(dir, &["rev-parse", "--show-toplevel"])?;
        if canonical(Path::new(&top))? != canonical(dir)? {
            return Err(GitError::new(
                GIT_FAILED,
                format!("{} is not a checkout root; it sits inside the repository at {top}", dir.display()),
            ));
        }
        if let Some(branch) = branch {
            let current = self.current_branch(dir)?;
            if current.as_deref() != Some(branch) {
                return Err(GitError::new(
                    HEAD_MISMATCH,
                    format!(
                        "checkout {} is on {}, the project branch is {branch}",
                        dir.display(),
                        current.as_deref().unwrap_or("a detached HEAD")
                    ),
                ));
            }
        }
        let status = self.status(dir)?;
        if !status.is_empty() {
            return Err(GitError::new(
                CHECKOUT_DIRTY,
                format!("checkout {} has uncommitted changes:\n{status}", dir.display()),
            ));
        }
        self.head(dir)
    }

    fn head(&self, dir: &Path) -> Result<String, GitError> {
        self.text(dir, &["rev-parse", "--verify", "HEAD^{commit}"])
    }

    fn read_committed(&self, dir: &Path, pathspecs: &[&str]) -> Result<Committed, GitError> {
        let commit = self.head(dir)?;
        let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", commit.as_str(), "--"];
        args.extend(pathspecs);
        let entries = parse_tree(dir, &self.git(Some(dir), &args)?)?;
        if entries.is_empty() {
            return Ok(Committed {
                commit,
                files: BTreeMap::new(),
            });
        }
        let input: Vec<u8> = entries.iter().flat_map(|e| format!("{}\n", e.oid).into_bytes()).collect();
        let mut call = GitCall::new(Some(dir), &["cat-file", "--batch"]);
        call.input = Some(input);
        let output = self.succeed(&call)?;
        let files = parse_batch(dir, entries, &output)?;
        Ok(Committed { commit, files })
    }

    fn worktree_add(&self, repo: &Path, name: &str, base: &str) -> Result<Worktree, GitError> {
        let path = worktree_path(repo, name)?;
        let branch = worktree_branch(name);
        let base = self.commit_of(repo, base)?;
        if path.exists() {
            let current = self.current_branch(&path)?;
            if current.as_deref() != Some(branch.as_str()) {
                return Err(GitError::new(
                    GIT_FAILED,
                    format!(
                        "{} already exists and is on {}, not {branch}",
                        path.display(),
                        current.as_deref().unwrap_or("a detached HEAD")
                    ),
                ));
            }
            let fork = self.text(repo, &["merge-base", &base, &format!("refs/heads/{branch}")])?;
            return Ok(Worktree { path, branch, base: fork });
        }
        self.git(Some(repo), &["worktree", "add", "--quiet", "-b", &branch, utf8(&path)?, &base])?;
        self.attach_submodules(repo, &path)?;
        Ok(Worktree { path, branch, base })
    }

    fn inspect(&self, repo: &Path, name: &str, base: &str) -> Result<Inspection, GitError> {
        let path = worktree_path(repo, name)?;
        self.require_dir(&path)?;
        let head = self.head(&path)?;
        let base = self.commit_of(&path, base)?;
        let fork = self.text(&path, &["merge-base", &base, &head])?;
        let mut changed: BTreeSet<String> = BTreeSet::new();
        changed.extend(paths(&path, &self.git(Some(&path), &["diff", "--name-only", "--no-renames", "-z", &fork, &head, "--"])?)?);
        let pending = self.git(
            Some(&path),
            &["--no-optional-locks", "status", "--porcelain", "-z", "--no-renames", "--untracked-files=all"],
        )?;
        let clean = pending.is_empty();
        changed.extend(pending_paths(&path, &pending)?);
        Ok(Inspection {
            head,
            clean,
            changed_paths: changed.into_iter().collect(),
        })
    }

    fn land(&self, repo: &Path, name: &str, landing: &Landing) -> Result<String, GitError> {
        let path = worktree_path(repo, name)?;
        let branch = worktree_branch(name);
        let target = format!("refs/heads/{}", landing.target);
        if let Some(commit) = self.landed(repo, landing, &target)? {
            if path.exists() {
                self.nothing_since(repo, &path, &branch, &commit, &landing.expected_head)?;
            }
            self.remove(repo, &path, &branch)?;
            return Ok(commit);
        }
        self.require_dir(&path)?;
        let head = self.head(&path)?;
        if head != landing.expected_head {
            return Err(GitError::new(
                HEAD_MISMATCH,
                format!("worktree {} is at {head}, not at the inspected {}", path.display(), landing.expected_head),
            ));
        }
        let dirty = self.status(&path)?;
        if !dirty.is_empty() {
            return Err(GitError::new(
                WORKTREE_DIRTY,
                format!("worktree {} has uncommitted changes:\n{dirty}", path.display()),
            ));
        }
        let current = self.current_branch(repo)?;
        if current.as_deref() != Some(landing.target.as_str()) {
            return Err(GitError::new(
                HEAD_MISMATCH,
                format!(
                    "checkout {} is on {}, the landing targets {}",
                    repo.display(),
                    current.as_deref().unwrap_or("a detached HEAD"),
                    landing.target
                ),
            ));
        }
        let dirty = self.status(repo)?;
        if !dirty.is_empty() {
            return Err(GitError::new(
                CHECKOUT_DIRTY,
                format!("checkout {} has uncommitted changes:\n{dirty}", repo.display()),
            ));
        }
        let onto = self.commit_of(repo, &target)?;
        let tree = self.merge_tree(repo, &onto, &head)?;
        if tree == self.text(repo, &["rev-parse", "--verify", &format!("{onto}^{{tree}}")])? {
            return Err(GitError::new(
                NOTHING_TO_LAND,
                format!("{branch} at {head} changes nothing on {}", landing.target),
            ));
        }
        let message = trailers::add(self, &path, &landing.message, &landing.worktree_id)?;
        let mut call = GitCall::new(Some(repo), &["commit-tree", &tree, "-p", &onto]);
        call.input = Some(message);
        let commit = String::from_utf8_lossy(&self.succeed(&call)?).trim().to_string();
        self.git(Some(repo), &["merge", "--ff-only", "--quiet", &commit])?;
        self.remove(repo, &path, &branch)?;
        Ok(commit)
    }

    fn discard(&self, repo: &Path, name: &str) -> Result<(), GitError> {
        let path = worktree_path(repo, name)?;
        self.remove(repo, &path, &worktree_branch(name))
    }
}
