use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::probe::find_program_in;
use crate::ui_upload::hex;

const DEFAULT_REGISTRY: &str = "https://registry.npmjs.org";
pub(crate) const NODE_RANGE: &str = "^20.19.0 || >=22.12.0";
const STAMP: &str = ".ail-deps.stamp";
const BUILDER: [(&str, &str); 3] = [
    (
        "package.json",
        include_str!("../../ui-builder/package.json"),
    ),
    (
        "package-lock.json",
        include_str!("../../ui-builder/package-lock.json"),
    ),
    ("build.mjs", include_str!("../../ui-builder/build.mjs")),
];
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) const UI_NODE_NOT_FOUND: &str = "UI_NODE_NOT_FOUND";
const UI_NODE_TOO_OLD: &str = "UI_NODE_TOO_OLD";
const UI_NPM_NOT_FOUND: &str = "UI_NPM_NOT_FOUND";
const UI_REGISTRY_INVALID: &str = "UI_REGISTRY_INVALID";
const UI_INSTALL_FAILED: &str = "UI_INSTALL_FAILED";
pub(crate) const UI_BUILD_FAILED: &str = "UI_BUILD_FAILED";

enum Npm {
    Script(PathBuf),
    Program(PathBuf),
}

#[derive(Debug, Clone, Default)]
pub struct NodeEnv {
    pub path: Option<OsString>,
    pub registry: Option<String>,
    pub cache: Option<PathBuf>,
}

impl NodeEnv {
    pub fn from_process() -> NodeEnv {
        NodeEnv {
            path: std::env::var_os("PATH"),
            registry: std::env::var_os("npm_config_registry")
                .map(|value| value.to_string_lossy().into_owned())
                .filter(|value| !value.trim().is_empty()),
            cache: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub(crate) fn failure(code: &'static str, message: impl std::fmt::Display) -> BuildError {
    BuildError {
        code,
        message: message.to_string(),
    }
}

pub(crate) struct Tools {
    node: PathBuf,
    npm: Npm,
    registry: String,
    state: PathBuf,
    cache: PathBuf,
    env: BTreeMap<String, String>,
}

impl Tools {
    pub(crate) async fn find(given: &NodeEnv, state: &Path) -> Result<Self, BuildError> {
        let (given, state) = (given.clone(), state.to_owned());
        let tools = tokio::task::spawn_blocking(move || Self::locate(given, state))
            .await
            .map_err(|error| failure(UI_NODE_NOT_FOUND, format!("looking for node and npm: {error}")))??;
        let output = tools
            .command(&tools.node)
            .arg("--version")
            .output()
            .await
            .map_err(|error| {
                failure(
                    UI_NODE_NOT_FOUND,
                    format!("running {} --version: {error}", tools.node.display()),
                )
            })?;
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !node_supported(&version) {
            return Err(failure(
                UI_NODE_TOO_OLD,
                format!(
                    "found Node {version:?} at {}; building the UI needs Node {NODE_RANGE}",
                    tools.node.display()
                ),
            ));
        }
        Ok(tools)
    }

    fn locate(given: NodeEnv, state: PathBuf) -> Result<Self, BuildError> {
        let mut env = BTreeMap::new();
        if let Some(path) = &given.path {
            env.insert("PATH".into(), path.to_string_lossy().into_owned());
        }
        let node = find_program_in("node", given.path.as_deref()).ok_or_else(|| {
            failure(
                UI_NODE_NOT_FOUND,
                format!(
                    "found no node on this Daemon's PATH; the main repository client builds the UI with Node {NODE_RANGE}: install it there"
                ),
            )
        })?;
        let script = [
            "node_modules/npm/bin/npm-cli.js",
            "../lib/node_modules/npm/bin/npm-cli.js",
        ]
        .iter()
        .map(|path| node.parent().unwrap_or(Path::new("")).join(path))
        .find(|path| path.is_file());
        let npm = match (script, find_program_in("npm", given.path.as_deref())) {
            (Some(script), _) => Npm::Script(script),
            (None, Some(npm)) => Npm::Program(npm),
            (None, None) => {
                return Err(failure(
                    UI_NPM_NOT_FOUND,
                    format!(
                        "found node at {} but no npm next to it or on this Daemon's PATH; building the UI needs npm",
                        node.display()
                    ),
                ));
            }
        };
        let registry = npm_registry(given.registry)?;
        env.insert("npm_config_registry".into(), registry.clone());
        env.insert("NO_COLOR".into(), "1".into());
        env.insert("FORCE_COLOR".into(), "0".into());
        Ok(Self {
            node,
            npm,
            registry,
            cache: given.cache.unwrap_or_else(|| state.join("npm-cache")),
            state,
            env,
        })
    }

    pub(crate) async fn builder(&self) -> Result<PathBuf, BuildError> {
        let dir = self.state.join("ui-builder");
        let failed = |error: std::io::Error| {
            failure(
                UI_INSTALL_FAILED,
                format!("writing the UI builder in {}: {error}", dir.display()),
            )
        };
        tokio::fs::create_dir_all(&dir).await.map_err(failed)?;
        for (name, text) in BUILDER {
            let path = dir.join(name);
            if tokio::fs::read_to_string(&path).await.ok().as_deref() != Some(text) {
                tokio::fs::write(&path, text).await.map_err(failed)?;
            }
        }
        Ok(dir)
    }

    pub(crate) async fn install(&self, dir: &Path, extra: &[&str]) -> Result<(), BuildError> {
        let Some(wanted) = digest(dir).await? else {
            return Ok(());
        };
        let stamp = dir.join("node_modules").join(STAMP);
        if tokio::fs::read_to_string(&stamp).await.ok().as_deref() == Some(wanted.as_str()) {
            return Ok(());
        }
        let locked = tokio::fs::try_exists(dir.join("package-lock.json"))
            .await
            .map_err(|error| failure(UI_INSTALL_FAILED, format!("looking for {}/package-lock.json: {error}", dir.display())))?;
        let command = if locked { "ci" } else { "install" };
        let userconfig = self.state.join("npmrc");
        let shown = dir.display();
        tokio::fs::write(&userconfig, "").await.map_err(|error| {
            failure(
                UI_INSTALL_FAILED,
                format!(
                    "writing the empty npm configuration {}: {error}",
                    userconfig.display()
                ),
            )
        })?;
        let args = [
            command.to_owned(),
            "--omit=dev".into(),
            "--no-audit".into(),
            "--no-fund".into(),
            format!("--registry={}", self.registry),
            format!("--userconfig={}", userconfig.display()),
            format!("--cache={}", self.cache.display()),
        ];
        let mut npm = match &self.npm {
            Npm::Script(script) => {
                let mut npm = self.command(&self.node);
                npm.arg(script);
                npm
            }
            Npm::Program(program) => self.command(program),
        };
        npm.args(&args)
            .args(extra)
            .current_dir(dir)
            .env("NPM_CONFIG_USERCONFIG", &userconfig);
        let output = npm.output().await.map_err(|error| {
            failure(
                UI_INSTALL_FAILED,
                format!("starting npm {command} in {shown}: {error}"),
            )
        })?;
        if !output.status.success() {
            return Err(failure(
                UI_INSTALL_FAILED,
                format!(
                    "npm {command} in {shown} from {} exited {}:\n{}",
                    self.registry,
                    output.status,
                    said(&output)
                ),
            ));
        }
        let installed = digest(dir).await?.unwrap_or(wanted);
        tokio::fs::create_dir_all(dir.join("node_modules"))
            .await
            .and(tokio::fs::write(&stamp, installed).await)
            .map_err(|error| {
                failure(
                    UI_INSTALL_FAILED,
                    format!("writing {}: {error}", stamp.display()),
                )
            })?;
        Ok(())
    }

    pub(crate) async fn build(&self, root: &Path, out: &Path) -> Result<(), BuildError> {
        let script = self.state.join("ui-builder").join("build.mjs");
        let mut node = self.command(&self.node);
        node.arg(&script)
            .arg("--dir")
            .arg(root)
            .arg("--out")
            .arg(out)
            .current_dir(root);
        let output = node.output().await.map_err(|error| {
            failure(
                UI_BUILD_FAILED,
                format!("starting {}: {error}", self.node.display()),
            )
        })?;
        if output.status.success() {
            return Ok(());
        }
        Err(failure(
            UI_BUILD_FAILED,
            format!(
                "building {} exited {}:\n{}",
                root.display(),
                output.status,
                said(&output)
            ),
        ))
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
}

fn said(output: &std::process::Output) -> String {
    let text = if output.stderr.iter().all(u8::is_ascii_whitespace) {
        &output.stdout
    } else {
        &output.stderr
    };
    strip_ansi(&String::from_utf8_lossy(text)).trim().to_owned()
}

pub fn node_supported(version: &str) -> bool {
    let mut parts = version
        .strip_prefix('v')
        .unwrap_or(version)
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(20), Some(minor)) => minor >= 19,
        (Some(22), Some(minor)) => minor >= 12,
        (Some(major), Some(_)) => major > 22,
        _ => false,
    }
}

pub fn npm_registry(given: Option<String>) -> Result<String, BuildError> {
    let Some(registry) = given else {
        return Ok(DEFAULT_REGISTRY.into());
    };
    let invalid = |reason: String| {
        failure(
            UI_REGISTRY_INVALID,
            format!("npm_config_registry in the Daemon's environment {reason}"),
        )
    };
    let Some((scheme, rest)) = registry
        .split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
    else {
        return Err(invalid("is not an http:// or https:// address".into()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if let Some((_, host)) = authority.rsplit_once('@') {
        return Err(invalid(format!(
            "carries credentials ({scheme}://…@{host}); give the address without them"
        )));
    }
    if authority.is_empty() {
        return Err(invalid("has no host".into()));
    }
    Ok(registry)
}

async fn read_optional(dir: &Path, name: &str) -> Result<Option<Vec<u8>>, BuildError> {
    match tokio::fs::read(dir.join(name)).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failure(
            UI_INSTALL_FAILED,
            format!("reading {}/{name}: {error}", dir.display()),
        )),
    }
}

async fn digest(dir: &Path) -> Result<Option<String>, BuildError> {
    let Some(package) = read_optional(dir, "package.json").await? else {
        return Ok(None);
    };
    let parsed: serde_json::Value = serde_json::from_slice(&package).map_err(|error| {
        failure(
            UI_INSTALL_FAILED,
            format!("{}/package.json is not JSON: {error}", dir.display()),
        )
    })?;
    if parsed["dependencies"]
        .as_object()
        .is_none_or(serde_json::Map::is_empty)
    {
        return Ok(None);
    }
    let lock = read_optional(dir, "package-lock.json").await?.unwrap_or_default();
    let mut id = Sha256::new();
    for (name, bytes) in [("package.json", &package), ("package-lock.json", &lock)] {
        id.update(name.as_bytes());
        id.update((bytes.len() as u64).to_le_bytes());
        id.update(bytes);
    }
    Ok(Some(hex(&id.finalize())))
}

pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}
