use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ail_proto::fam::tool::ResourceRule;
use regex::Regex;

use crate::output::ToolError;
use crate::workspace::INVALID_ARGUMENT;

pub const RESOURCE_MULTI_HIT: &str = "RESOURCE_MULTI_HIT";
pub const COMMAND_SOURCE: &str = "command";
const SCRIPT_UNREADABLE: &str = "SCRIPT_UNREADABLE";
pub const SCRIPT_SCAN_BYTES: u64 = 64 * 1024;
const SCRIPT_EXTENSIONS: [&str; 5] = ["bat", "cmd", "ps1", "sh", "py"];
const SEPARATORS: [char; 7] = [';', '|', '&', '(', ')', '<', '>'];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub key: String,
    pub capacity: u64,
    pub source: String,
}

struct Rule {
    key: String,
    capacity: u64,
    patterns: Vec<Regex>,
}

#[derive(Default)]
pub struct ResourceMatcher {
    rules: Vec<Rule>,
}

impl ResourceMatcher {
    pub fn new(rules: &[ResourceRule]) -> Result<ResourceMatcher, ToolError> {
        let rules = rules
            .iter()
            .map(|rule| {
                let patterns = rule
                    .matches
                    .iter()
                    .map(|pattern| {
                        Regex::new(pattern).map_err(|e| {
                            ToolError::new(
                                INVALID_ARGUMENT,
                                format!("resource {} has a pattern {pattern:?} that is not a regular expression: {e}", rule.key),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Rule {
                    key: rule.key.clone(),
                    capacity: rule.capacity,
                    patterns,
                })
            })
            .collect::<Result<Vec<_>, ToolError>>()?;
        Ok(ResourceMatcher { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn hits(&self, command: &str, cwd: &Path) -> Result<Vec<Hit>, ToolError> {
        if self.rules.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = self.matching(command, COMMAND_SOURCE);
        for script in scripts(command, cwd) {
            let text = read_head(&script).map_err(|e| {
                ToolError::new(
                    SCRIPT_UNREADABLE,
                    format!("cannot read {} to check it for plugin resources: {e}", script.display()),
                )
            })?;
            hits.extend(self.matching(&text, &slashed(&script)));
        }
        Ok(hits)
    }

    fn matching(&self, text: &str, source: &str) -> Vec<Hit> {
        self.rules
            .iter()
            .filter(|rule| rule.patterns.iter().any(|pattern| pattern.is_match(text)))
            .map(|rule| Hit {
                key: rule.key.clone(),
                capacity: rule.capacity,
                source: source.to_string(),
            })
            .collect()
    }
}

pub fn keys(hits: &[Hit]) -> BTreeSet<&str> {
    hits.iter().map(|hit| hit.key.as_str()).collect()
}

pub fn multi_hit(hits: &[Hit]) -> ToolError {
    let listed: Vec<String> = hits.iter().map(|hit| format!("{} (from {})", hit.key, hit.source)).collect();
    ToolError::new(
        RESOURCE_MULTI_HIT,
        format!(
            "this command uses {} plugin resources at once: {}. Nothing was started; run the parts that use different resources as separate commands.",
            keys(hits).len(),
            listed.join(", ")
        ),
    )
}

fn scripts(command: &str, cwd: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for token in tokens(command) {
        let lower = token.to_ascii_lowercase();
        let Some((_, extension)) = lower.rsplit_once('.') else {
            continue;
        };
        if !SCRIPT_EXTENSIONS.contains(&extension) {
            continue;
        }
        let path = cwd.join(&token);
        if path.is_file() && !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

fn tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() || SEPARATORS.contains(&c) => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn read_head(path: &Path) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(SCRIPT_SCAN_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
