use std::io;
use std::path::{Path, PathBuf};

use crate::output::ToolOutput;
use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use serde::Deserialize;

use super::{display, document::Document, invalid, is_not_found, limit, read, resolve, spill_text};

#[cfg(windows)]
mod windows_rules;

#[derive(Deserialize)]
#[serde(untagged)]
enum Patterns {
    One(String),
    Many(Vec<String>),
}

struct Filter {
    includes: GlobSet,
    excludes: GlobSet,
}

impl Filter {
    fn new(patterns: Option<Patterns>) -> Result<Self> {
        let mut includes = GlobSetBuilder::new();
        let mut excludes = GlobSetBuilder::new();
        let patterns = match patterns {
            None => Vec::new(),
            Some(Patterns::One(pattern)) => vec![pattern],
            Some(Patterns::Many(patterns)) if !patterns.is_empty() => patterns,
            Some(_) => return Err(invalid("glob pattern list must not be empty")),
        };
        for raw in patterns {
            let (set, pattern) = match raw.strip_prefix('!') {
                Some(pattern) => (&mut excludes, pattern),
                None => (&mut includes, raw.as_str()),
            };
            if pattern.is_empty() {
                return Err(invalid("glob pattern must not be empty"));
            }
            let pattern = pattern.replace('\\', "/");
            set.add(
                GlobBuilder::new(&pattern)
                    .backslash_escape(false)
                    .build()
                    .map_err(|error| invalid(format!("glob {raw:?}: {error}")))?,
            );
        }
        Ok(Self {
            includes: includes.build().map_err(invalid)?,
            excludes: excludes.build().map_err(invalid)?,
        })
    }

    fn matches(&self, path: &str) -> bool {
        !self.excludes.is_match(path) && (self.includes.is_empty() || self.includes.is_match(path))
    }
}

fn files(cwd: &Path, root: &Path, filter: &Filter) -> Result<Vec<(PathBuf, String)>> {
    let is_file = std::fs::metadata(root)
        .with_context(|| format!("checking {}", root.display()))?
        .is_file();
    if root
        .components()
        .any(|component| component.as_os_str() == ".git")
    {
        return Ok(Vec::new());
    }
    let directory = if is_file {
        root.parent().context("search file has no parent")?
    } else {
        root
    };
    let mut paths = Vec::new();
    let (base, _canonical) = relative_directory(cwd, directory)?;
    let max_depth = is_file.then_some(1);
    let mut builder = ignore::WalkBuilder::new(directory);
    builder
        .hidden(false)
        .ignore(false)
        .git_global(false)
        .require_git(false)
        .max_depth(max_depth);
    #[cfg(windows)]
    let walker = windows_rules::walk(builder, directory, _canonical, max_depth)?;
    #[cfg(not(windows))]
    let walker = builder
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    for entry in walker {
        let entry = entry.with_context(|| format!("walking {}", directory.display()))?;
        if let Some(error) = entry.error() {
            return Err(anyhow::anyhow!(
                "reading ignore rules at {}: {error}",
                entry.path().display()
            ));
        }
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && (!is_file || root == entry.path())
            && filter.matches(&display(directory, entry.path()))
        {
            let path = entry.into_path();
            let suffix = path
                .strip_prefix(directory)
                .expect("file from search directory");
            let name = display(Path::new(""), &base.join(suffix));
            paths.push((path, name));
        }
    }
    paths.sort_by(|(_, left), (_, right)| left.cmp(right));
    Ok(paths)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GlobArgs {
    pattern: Patterns,
    path: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

pub(super) fn glob(cwd: &Path, args: GlobArgs, text_limit: usize) -> Result<ToolOutput> {
    let mut page = Page::new(args.offset, args.limit, text_limit)?;
    let filter = Filter::new(Some(args.pattern))?;
    let root = resolve(cwd, args.path.as_deref().unwrap_or("."))?;
    let metadata =
        std::fs::metadata(&root).with_context(|| format!("checking {}", root.display()))?;
    if !metadata.is_dir() {
        return Err(invalid(format!("{} is not a directory", root.display())));
    }
    for (_, name) in files(cwd, &root, &filter)? {
        page.push(&name)?;
    }
    Ok(page.finish("files"))
}

fn relative_directory(cwd: &Path, directory: &Path) -> Result<(PathBuf, PathBuf)> {
    let from = std::fs::canonicalize(cwd)
        .with_context(|| format!("resolving cwd {}", cwd.display()))?;
    let canonical = std::fs::canonicalize(directory)
        .with_context(|| format!("resolving search directory {}", directory.display()))?;
    let mut from = from.components().peekable();
    let mut to = canonical.components().peekable();
    if from.peek() != to.peek() {
        return Err(invalid(format!(
            "search directory {} has no relative path from cwd {}",
            directory.display(),
            cwd.display()
        )));
    }
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let mut relative: PathBuf = from.map(|_| "..").collect();
    relative.extend(to);
    Ok((relative, canonical))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Content,
    Files,
    Count,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GrepArgs {
    pattern: String,
    path: Option<String>,
    glob: Option<Patterns>,
    #[serde(default)]
    mode: Mode,
    context: Option<usize>,
    #[serde(default)]
    case_insensitive: bool,
    offset: Option<usize>,
    limit: Option<usize>,
}

pub(super) fn grep(cwd: &Path, args: GrepArgs, text_limit: usize) -> Result<ToolOutput> {
    grep_with_files(cwd, args, text_limit, files)
}

fn grep_with_files(
    cwd: &Path,
    args: GrepArgs,
    text_limit: usize,
    list: impl FnOnce(&Path, &Path, &Filter) -> Result<Vec<(PathBuf, String)>>,
) -> Result<ToolOutput> {
    let mut page = Page::new(args.offset, args.limit, text_limit)?;
    let context = args.context.unwrap_or(0);
    if context > 20 {
        return Err(invalid("context must be between 0 and 20"));
    }
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(args.case_insensitive)
        .build(&args.pattern)
        .map_err(|error| invalid(format!("pattern {:?}: {error}", args.pattern)))?;
    let filtering = Filter::new(args.glob)?;
    let root = resolve(cwd, args.path.as_deref().unwrap_or("."))?;
    let context = if matches!(args.mode, Mode::Content) {
        context
    } else {
        0
    };
    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .before_context(context)
        .after_context(context)
        .build();
    for (file, name) in list(cwd, &root, &filtering)? {
        let bytes = match read(&file, &name) {
            Ok(bytes) => bytes,
            Err(error) if is_not_found(&error) => continue,
            Err(error) => return Err(error),
        };
        let Some(doc) = Document::decode(&bytes, None) else {
            continue;
        };
        let mut sink = Matches {
            name: &name,
            mode: &args.mode,
            matcher: &matcher,
            count: 0,
            page: &mut page,
        };
        searcher
            .search_slice(&matcher, doc.text.as_bytes(), &mut sink)
            .with_context(|| format!("searching {name:?}"))?;
        if sink.count > 0 {
            match args.mode {
                Mode::Content => {}
                Mode::Files => page.push(&name)?,
                Mode::Count => {
                    let count = sink.count;
                    page.push(&format!("{name}: {count}"))?;
                }
            }
        }
    }
    Ok(page.finish("results"))
}

struct Matches<'a> {
    name: &'a str,
    mode: &'a Mode,
    matcher: &'a RegexMatcher,
    count: usize,
    page: &'a mut Page,
}

impl Sink for Matches<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, mat: &SinkMatch<'_>) -> io::Result<bool> {
        match self.mode {
            Mode::Content => self.line(mat.line_number(), mat.bytes(), ':')?,
            Mode::Files => {
                self.count = 1;
                return Ok(false);
            }
            Mode::Count => {
                let bytes = mat.bytes().strip_suffix(b"\n").unwrap_or(mat.bytes());
                self.matcher
                    .find_iter(bytes, |_| {
                        self.count += 1;
                        true
                    })
                    .map_err(io::Error::other)?;
            }
        }
        Ok(true)
    }

    fn context(&mut self, _: &Searcher, line: &SinkContext<'_>) -> io::Result<bool> {
        self.line(line.line_number(), line.bytes(), '-')?;
        Ok(true)
    }
}

impl Matches<'_> {
    fn line(&mut self, number: Option<u64>, bytes: &[u8], delimiter: char) -> io::Result<()> {
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        let text = text.trim_end_matches(['\r', '\n']);
        self.page
            .push(&format!(
                "{}{delimiter}{}{delimiter} {text}",
                self.name,
                number.expect("line numbers enabled")
            ))
            .map_err(io::Error::other)
    }
}

struct Page {
    offset: usize,
    limit: usize,
    body: String,
    budget: usize,
    shown: usize,
    total: usize,
    full: bool,
}

impl Page {
    fn new(
        offset: Option<usize>,
        requested_limit: Option<usize>,
        text_limit: usize,
    ) -> Result<Self> {
        Ok(Self {
            offset: offset.unwrap_or(0),
            limit: limit(requested_limit, 100)?,
            body: String::new(),
            budget: text_limit,
            shown: 0,
            total: 0,
            full: false,
        })
    }

    fn push(&mut self, item: &str) -> Result<()> {
        self.total += 1;
        if self.total <= self.offset || self.shown == self.limit || self.full {
            return Ok(());
        }
        if item.len() + 1 > self.budget - self.body.len() {
            if self.shown != 0 {
                self.full = true;
                return Ok(());
            }
            let path = spill_text(item)?;
            self.body.push_str(&format!(
                "Result exceeds the text budget. Full result: {path}"
            ));
        } else {
            self.body.push_str(item);
        }
        self.body.push('\n');
        self.shown += 1;
        Ok(())
    }

    fn finish(mut self, unit: &str) -> ToolOutput {
        let end = self.offset + self.shown;
        if end < self.total {
            self.body.push_str(&format!(
                "\n(Partial: {}-{end} of {} {unit}. Continue with offset={end}.)",
                self.offset + 1,
                self.total
            ));
        } else {
            self.body
                .push_str(&format!("\n(Complete: {} {unit}.)", self.total));
        }
        ToolOutput::text(self.body)
    }
}
