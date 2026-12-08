use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{DirEntry, WalkBuilder};


pub(super) fn walk(
    mut builder: WalkBuilder,
    root: &Path,
    canonical: PathBuf,
    max_depth: Option<usize>,
) -> Result<impl Iterator<Item = Result<DirEntry>>> {
    let rules = Rules {
        root: root.to_owned(),
        inherited: canonical
            .ancestors()
            .map(Layer::load)
            .collect::<Result<_>>()?,
        canonical,
        entered: Vec::new(),
        max_depth,
    };
    let state = Arc::new(Mutex::new((rules, None)));
    let filter_state = state.clone();
    let walker = builder
        .git_ignore(false)
        .git_exclude(false)
        .parents(false)
        .filter_entry(move |entry| {
            if entry.file_name() == ".git" {
                return false;
            }
            let mut state = filter_state.lock().expect("search rules poisoned");
            match state.0.include(entry) {
                Ok(include) => include,
                Err(error) => {
                    state.1 = Some(error);
                    true
                }
            }
        })
        .build();
    Ok(walker.map(
        move |entry| match state.lock().expect("search rules poisoned").1.take() {
            Some(error) => Err(error),
            None => Ok(entry?),
        },
    ))
}

struct Rules {
    root: PathBuf,
    canonical: PathBuf,
    inherited: Vec<Layer>,
    entered: Vec<Layer>,
    max_depth: Option<usize>,
}

impl Rules {
    fn include(&mut self, entry: &DirEntry) -> Result<bool> {
        self.entered.truncate(entry.depth() - 1);
        let path = self.canonical.join(entry.path().strip_prefix(&self.root)?);
        let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        let layers = self.entered.iter().rev().chain(&self.inherited);
        let rule = layers
            .clone()
            .map(|layer| layer.gitignore.matched(&path, is_dir))
            .find(|rule| !rule.is_none())
            .or_else(|| {
                layers
                    .map(|layer| layer.exclude.matched(&path, is_dir))
                    .find(|rule| !rule.is_none())
            });
        if rule.is_some_and(|rule| rule.is_ignore()) {
            return Ok(false);
        }
        if is_dir && self.max_depth.is_none_or(|depth| entry.depth() < depth) {
            self.entered.push(Layer::load(&path)?);
        }
        Ok(true)
    }
}

struct Layer {
    gitignore: Gitignore,
    exclude: Gitignore,
}

impl Layer {
    fn load(directory: &Path) -> Result<Self> {
        let gitignore = load_rules(directory, &directory.join(".gitignore"))?;
        let exclude = match exclude_path(directory)? {
            Some(path) => load_rules(directory, &path)?,
            None => Gitignore::empty(),
        };
        Ok(Self { gitignore, exclude })
    }
}

fn load_rules(directory: &Path, path: &Path) -> Result<Gitignore> {
    let Some(file) = optional_open(path)? else {
        return Ok(Gitignore::empty());
    };
    let mut builder = GitignoreBuilder::new(directory);
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    for number in 1usize.. {
        bytes.clear();
        let at = || format!("reading ignore rule at {}:{number}", path.display());
        if reader.read_until(b'\n', &mut bytes).with_context(at)? == 0 {
            break;
        }
        let mut line = bytes.as_slice();
        if let Some(without_lf) = line.strip_suffix(b"\n") {
            line = without_lf.strip_suffix(b"\r").unwrap_or(without_lf);
        }
        if number == 1 {
            while let Some(without_bom) = line.strip_prefix(b"\xef\xbb\xbf") {
                line = without_bom;
            }
        }
        if line.starts_with(b"#") {
            continue;
        }
        let pattern = std::str::from_utf8(line).with_context(at)?;
        builder
            .add_line(Some(path.to_owned()), pattern)
            .with_context(at)?;
    }
    builder
        .build()
        .with_context(|| format!("compiling ignore rules in {}", path.display()))
}

fn exclude_path(directory: &Path) -> Result<Option<PathBuf>> {
    let marker = directory.join(".git");
    let metadata = match std::fs::metadata(&marker) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("checking {}", marker.display())),
    };
    if metadata.is_dir() {
        return Ok(Some(marker.join("info/exclude")));
    }
    if !metadata.is_file() {
        return Ok(None);
    }
    let git_dir =
        first_line(&marker)?.and_then(|line| line.strip_prefix("gitdir: ").map(PathBuf::from));
    let Some(git_dir) = git_dir else {
        return Ok(None);
    };
    Ok(first_line(&git_dir.join("commondir"))?.map(|common| {
        let common = if common.starts_with('.') {
            git_dir.join(common)
        } else {
            PathBuf::from(common)
        };
        common.join("info/exclude")
    }))
}

fn first_line(path: &Path) -> Result<Option<String>> {
    let Some(file) = optional_open(path)? else {
        return Ok(None);
    };
    BufReader::new(file)
        .lines()
        .next()
        .transpose()
        .with_context(|| format!("reading {}", path.display()))
}

fn optional_open(path: &Path) -> Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("opening {}", path.display())),
    }
}
