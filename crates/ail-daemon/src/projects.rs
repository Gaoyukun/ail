use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use ail_git::GitOps;
use ail_proto::ErrBody;
use serde::Deserialize;

use crate::error::INVALID_ARGUMENT;

pub(crate) const MAIN_FILE: &str = ".ail/main.yaml";
const MAIN_HOSTS_FILE: &str = ".ail/hosts.md";
pub(crate) const PLUGIN_PATHS: [&str; 3] = [".ail/plugin.yaml", ".ail/prompts", ".ail/scripts"];
pub(crate) const CONFIG_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const OFFICIAL: &str = "official";
const MAIN_KIND: &str = "main";
const REPO_KIND: &str = "repo";
const PLUGIN_KIND: &str = "plugin";
const DEFAULT_BRANCH: &str = "main";
const AIL_DIRS: [&str; 2] = [".ail/spec/", ".ail/tasks/"];

pub(crate) fn project_dir(projects_dir: &Path, name: &str) -> Result<PathBuf, ErrBody> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == name && !name.contains(['/', '\\']) => {
            Ok(projects_dir.join(name))
        }
        _ => Err(ErrBody::new(
            INVALID_ARGUMENT,
            format!("project name {name:?} is not a single directory name"),
        )),
    }
}

pub(crate) fn is_main(kind: &str) -> bool {
    kind == MAIN_KIND
}

pub(crate) fn is_repo(kind: &str) -> bool {
    kind == REPO_KIND
}

pub(crate) fn ail_missing(dir: &Path) -> Vec<&'static str> {
    AIL_DIRS
        .into_iter()
        .filter(|path| !dir.join(path).is_dir())
        .collect()
}

#[derive(Deserialize)]
struct Index {
    #[serde(default)]
    projects: Vec<IndexEntry>,
}

#[derive(Deserialize)]
struct IndexEntry {
    name: String,
    kind: String,
    #[serde(default)]
    remote: Option<String>,
    #[serde(default)]
    branch: Option<String>,
}

pub(crate) struct Collected {
    pub(crate) heads: BTreeMap<String, String>,
    pub(crate) commits: BTreeMap<String, String>,
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    pub(crate) problems: Vec<String>,
}

impl Collected {
    pub(crate) fn bytes(&self) -> usize {
        self.files.values().map(Vec::len).sum()
    }
}

pub(crate) fn fingerprint(git: &dyn GitOps, projects_dir: &Path, names: &[String]) -> BTreeMap<String, String> {
    names
        .iter()
        .map(|name| {
            let head = match project_dir(projects_dir, name) {
                Err(err) => format!("invalid {}", err.code),
                Ok(dir) => match git.head(&dir) {
                    Ok(head) => head,
                    Err(err) => format!("unreadable {}", err.code),
                },
            };
            (name.clone(), head)
        })
        .collect()
}

fn plugins_of(main_yaml: &[u8]) -> Result<Vec<IndexEntry>, String> {
    let index: Index = serde_yaml::from_slice(main_yaml).map_err(|e| e.to_string())?;
    Ok(index
        .projects
        .into_iter()
        .filter(|entry| entry.kind == PLUGIN_KIND)
        .collect())
}

pub(crate) fn collect(git: &dyn GitOps, projects_dir: &Path, main: &str) -> Collected {
    let mut collected = Collected {
        heads: BTreeMap::new(),
        commits: BTreeMap::new(),
        files: BTreeMap::new(),
        problems: Vec::new(),
    };
    let main_dir = match project_dir(projects_dir, main) {
        Ok(dir) => dir,
        Err(err) => {
            collected.heads.insert(main.to_string(), format!("invalid {}", err.code));
            collected.problems.push(err.message);
            return collected;
        }
    };
    let committed = match git.read_committed(&main_dir, &[MAIN_FILE, MAIN_HOSTS_FILE]) {
        Ok(committed) => committed,
        Err(err) => {
            collected.heads.insert(main.to_string(), format!("unreadable {}", err.code));
            collected.problems.push(format!("main repository {main}: {err}"));
            return collected;
        }
    };
    collected.heads.insert(main.to_string(), committed.commit.clone());
    collected.commits.insert(main.to_string(), committed.commit);
    let main_yaml = committed.files.get(MAIN_FILE).cloned();
    for (path, bytes) in committed.files {
        collected.files.insert(format!("{main}/{path}"), bytes);
    }
    let Some(main_yaml) = main_yaml else {
        collected.problems.push(format!("main repository {main} has no committed {MAIN_FILE}"));
        return collected;
    };
    let plugins = match plugins_of(&main_yaml) {
        Ok(plugins) => plugins,
        Err(err) => {
            collected.problems.push(format!("{main}/{MAIN_FILE} does not list projects readably: {err}"));
            return collected;
        }
    };
    for plugin in plugins {
        let dir = match project_dir(projects_dir, &plugin.name) {
            Ok(dir) => dir,
            Err(err) => {
                collected.problems.push(err.message);
                continue;
            }
        };
        let branch = plugin.branch.as_deref().unwrap_or(DEFAULT_BRANCH);
        if !dir.exists()
            && let Err(err) = git.ensure_clone(&dir, plugin.remote.as_deref(), Some(branch))
        {
            collected.heads.insert(plugin.name.clone(), format!("unreadable {}", err.code));
            collected.problems.push(format!("plugin {}: {err}", plugin.name));
            continue;
        }
        match git.read_committed(&dir, &PLUGIN_PATHS) {
            Ok(committed) => {
                collected.heads.insert(plugin.name.clone(), committed.commit.clone());
                collected.commits.insert(plugin.name.clone(), committed.commit);
                for (path, bytes) in committed.files {
                    collected.files.insert(format!("{}/{path}", plugin.name), bytes);
                }
            }
            Err(err) => {
                collected.heads.insert(plugin.name.clone(), format!("unreadable {}", err.code));
                collected.problems.push(format!("plugin {}: {err}", plugin.name));
            }
        }
    }
    collected
}
