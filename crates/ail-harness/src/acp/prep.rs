use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use tokio::time::timeout;

use crate::process::{ProcessTree, TreeCommand};

use super::def::{AcpHarnessDef, PrepStep, SESSION_CWD};

const COMMAND_LIMIT: Duration = Duration::from_secs(120);
const SELECT_QUOTA_HOME: &str = "select_quota_home";
const MODEL_CATALOG_PATCH: &str = "model_catalog_patch";
const DISABLE_TOML_MCP_SERVERS: &str = "disable_toml_mcp_servers";
const FORBID_JSON_MCP_SERVER: &str = "forbid_json_mcp_server";
const DISABLE_DEVIN_MCP_SERVERS: &str = "disable_devin_mcp_servers";
const DISABLE_DSH_MCP_CLIENTS: &str = "disable_dsh_mcp_clients";
const ROLLOUT_TAIL_BYTES: u64 = 131_072;
const ROLLOUT_SCAN_LIMIT: usize = 5;

pub(crate) struct PrepFailure {
    pub step: String,
    pub reason: String,
}

fn failed(step: &str, reason: impl Into<String>) -> PrepFailure {
    PrepFailure {
        step: step.to_string(),
        reason: reason.into(),
    }
}

pub(crate) async fn prepare(
    def: &AcpHarnessDef,
    tree: &dyn ProcessTree,
    cwd: &Path,
    env: &mut BTreeMap<String, String>,
    env_json: &mut BTreeMap<String, Value>,
) -> Result<(), PrepFailure> {
    let cwd_text = cwd.display().to_string();
    for file in &def.session_files {
        let dir = cwd.to_path_buf();
        let path = file.path.clone();
        let content = file.content.replace(SESSION_CWD, &cwd_text);
        tokio::task::spawn_blocking(move || write_session_file(&dir, &path, &content))
            .await
            .map_err(|e| failed("session_files", format!("the session file writer stopped: {e}")))?
            .map_err(|reason| failed("session_files", reason))?;
    }
    if def.git_init_cwd {
        let command = TreeCommand {
            program: "git".into(),
            args: vec!["init".to_string(), "--quiet".to_string()],
            cwd: cwd.to_path_buf(),
            env: env.clone(),
            env_remove: Vec::new(),
        };
        run_command(tree, &command).await.map_err(|reason| failed("git_init_cwd", reason))?;
    }
    for step in &def.prep {
        match step.step.as_str() {
            SELECT_QUOTA_HOME => select_quota_home(step, env)
                .await
                .map_err(|reason| failed(SELECT_QUOTA_HOME, reason))?,
            MODEL_CATALOG_PATCH => model_catalog_patch(step, tree, cwd, env, env_json)
                .await
                .map_err(|reason| failed(MODEL_CATALOG_PATCH, reason))?,
            DISABLE_TOML_MCP_SERVERS => disable_toml_mcp_servers(step, env, env_json)
                .await
                .map_err(|reason| failed(DISABLE_TOML_MCP_SERVERS, reason))?,
            FORBID_JSON_MCP_SERVER => forbid_json_mcp_server(step, env)
                .await
                .map_err(|reason| failed(FORBID_JSON_MCP_SERVER, reason))?,
            DISABLE_DEVIN_MCP_SERVERS => disable_devin_mcp_servers(step, tree, cwd, env)
                .await
                .map_err(|reason| failed(DISABLE_DEVIN_MCP_SERVERS, reason))?,
            DISABLE_DSH_MCP_CLIENTS => disable_dsh_mcp_clients(step, tree, cwd, env)
                .await
                .map_err(|reason| failed(DISABLE_DSH_MCP_CLIENTS, reason))?,
            other => return Err(failed(other, format!("unknown prep step {other:?}"))),
        }
    }
    Ok(())
}

fn relative_target(cwd: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path);
    if path.is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(format!(
            "session file path {path:?} must stay inside the session directory"
        ));
    }
    Ok(cwd.join(relative))
}

fn write_session_file(cwd: &Path, path: &str, content: &str) -> Result<(), String> {
    let target = relative_target(cwd, path)?;
    let parent = target
        .parent()
        .ok_or_else(|| format!("session file {} has no parent directory", target.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("create directory {}: {e}", parent.display()))?;
    std::fs::write(&target, content).map_err(|e| format!("write {}: {e}", target.display()))
}

async fn run_command(tree: &dyn ProcessTree, command: &TreeCommand) -> Result<Vec<u8>, String> {
    let shown = format!("{} {}", command.program.display(), command.args.join(" "));
    let process = tree
        .spawn(command)
        .map_err(|e| format!("start `{shown}`: {e}"))?;
    drop(process.stdin);
    let mut stdout = process.stdout;
    let mut stderr = process.stderr;
    let out = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let err = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    let handle = process.tree;
    let waited = timeout(COMMAND_LIMIT, async {
        let status = process.child.wait().await;
        let out = out.await;
        let err = err.await;
        (status, out, err)
    })
    .await;
    let Ok((status, out, err)) = waited else {
        if let Err(e) = handle.terminate() {
            return Err(format!(
                "`{shown}` ran past {} seconds and could not be stopped: {e}",
                COMMAND_LIMIT.as_secs()
            ));
        }
        return Err(format!("`{shown}` ran past {} seconds", COMMAND_LIMIT.as_secs()));
    };
    let status = status.map_err(|e| format!("wait for `{shown}`: {e}"))?;
    let out = out
        .map_err(|e| format!("read the output of `{shown}`: {e}"))?
        .map_err(|e| format!("read the output of `{shown}`: {e}"))?;
    let err = err
        .map_err(|e| format!("read the errors of `{shown}`: {e}"))?
        .map_err(|e| format!("read the errors of `{shown}`: {e}"))?;
    if !status.success() {
        let tail = String::from_utf8_lossy(&err);
        let tail = tail.trim();
        let tail: String = tail.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("`{shown}` failed with {status}: {tail}"));
    }
    Ok(out)
}

fn param<'a>(step: &'a PrepStep, key: &str) -> Result<&'a Value, String> {
    step.params
        .get(key)
        .ok_or_else(|| format!("the step has no {key}"))
}

async fn model_catalog_patch(
    step: &PrepStep,
    tree: &dyn ProcessTree,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    env_json: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    let argv: Vec<String> = serde_json::from_value(param(step, "command")?.clone())
        .map_err(|e| format!("command is not a list of strings: {e}"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "command is empty".to_string())?;
    let output = param(step, "output")?
        .as_str()
        .ok_or_else(|| "output is not a string".to_string())?;
    let key = param(step, "env_json_key")?
        .as_str()
        .ok_or_else(|| "env_json_key is not a string".to_string())?;
    let patch = param(step, "patch")?
        .as_object()
        .ok_or_else(|| "patch is not a mapping".to_string())?;
    let command = TreeCommand {
        program: program.into(),
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
        env: env.clone(),
        env_remove: Vec::new(),
    };
    let stdout = run_command(tree, &command).await?;
    let mut catalog: Value = serde_json::from_slice(&stdout)
        .map_err(|e| format!("`{}` did not print JSON: {e}", argv.join(" ")))?;
    let models = catalog
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("`{}` printed no models list", argv.join(" ")))?;
    if models.is_empty() {
        return Err(format!("`{}` printed an empty models list", argv.join(" ")));
    }
    for model in models.iter_mut() {
        apply_patch(model, patch)?;
    }
    let target = cwd.join(output);
    let text = serde_json::to_vec_pretty(&catalog).map_err(|e| format!("encode the catalog: {e}"))?;
    let written = target.clone();
    tokio::task::spawn_blocking(move || std::fs::write(&written, text))
        .await
        .map_err(|e| format!("the catalog writer stopped: {e}"))?
        .map_err(|e| format!("write {}: {e}", target.display()))?;
    set_env_json(env_json, key, Value::String(target.display().to_string()))
}

fn apply_patch(model: &mut Value, patch: &Map<String, Value>) -> Result<(), String> {
    let slug = model
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or("<no slug>")
        .to_string();
    let fields = model
        .as_object_mut()
        .ok_or_else(|| format!("model {slug} is not a mapping"))?;
    for (field, value) in patch {
        let slot = fields.get_mut(field).ok_or_else(|| {
            format!("model {slug} has no field {field}; the catalog format changed")
        })?;
        *slot = value.clone();
    }
    Ok(())
}

fn set_env_json(
    env_json: &mut BTreeMap<String, Value>,
    key: &str,
    value: Value,
) -> Result<(), String> {
    let mut parts = key.split('.');
    let name = parts
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("env_json_key {key:?} names no variable"))?;
    let path: Vec<&str> = parts.collect();
    let (last, inner) = path
        .split_last()
        .ok_or_else(|| format!("env_json_key {key:?} names no field"))?;
    let mut node = env_json
        .entry(name.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    for part in inner {
        node = node
            .as_object_mut()
            .ok_or_else(|| format!("env_json {name} is not a mapping at {part}"))?
            .entry(part.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    node.as_object_mut()
        .ok_or_else(|| format!("env_json_key {key:?} does not point into a mapping"))?
        .insert(last.to_string(), value);
    Ok(())
}

fn merge_env_json_object(
    env_json: &mut BTreeMap<String, Value>,
    key: &str,
    entries: Map<String, Value>,
) -> Result<(), String> {
    let mut parts = key.split('.');
    let name = parts
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("env_json_key {key:?} names no variable"))?;
    let mut node = env_json
        .entry(name.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    for part in parts {
        node = node
            .as_object_mut()
            .ok_or_else(|| format!("env_json {name} is not a mapping at {part}"))?
            .entry(part.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    let target = node
        .as_object_mut()
        .ok_or_else(|| format!("env_json_key {key:?} does not point to a mapping"))?;
    for (entry_key, entry_val) in entries {
        target.insert(entry_key, entry_val);
    }
    Ok(())
}

fn lookup_env(env: &BTreeMap<String, String>, key: &str) -> Option<String> {
    if let Some((_, value)) = env.iter().find(|(k, _)| {
        if cfg!(windows) {
            k.eq_ignore_ascii_case(key)
        } else {
            k.as_str() == key
        }
    }) {
        if !value.is_empty() {
            return Some(value.clone());
        }
    }
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn home_dir(env: &BTreeMap<String, String>) -> Result<PathBuf, String> {
    let keys: &[&str] = if cfg!(windows) {
        &["USERPROFILE", "HOME"]
    } else {
        &["HOME"]
    };
    for key in keys {
        if let Some(value) = lookup_env(env, key) {
            return Ok(PathBuf::from(value));
        }
    }
    Err("cannot resolve user home directory from environment".to_string())
}

fn expand_home(raw: &str, env: &BTreeMap<String, String>) -> Result<PathBuf, String> {
    if raw == "~" {
        return home_dir(env);
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return Ok(home_dir(env)?.join(rest));
    }
    Ok(PathBuf::from(raw))
}

async fn disable_toml_mcp_servers(
    step: &PrepStep,
    env: &BTreeMap<String, String>,
    env_json: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    let env_dir = param(step, "env_dir")?
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "env_dir is not a non-empty string".to_string())?;
    let file = param(step, "file")?
        .as_str()
        .ok_or_else(|| "file is not a string".to_string())?;
    let key = param(step, "env_json_key")?
        .as_str()
        .ok_or_else(|| "env_json_key is not a string".to_string())?;
    let path = if let Some(dir) = lookup_env(env, env_dir) {
        let file_name = Path::new(file)
            .file_name()
            .ok_or_else(|| format!("file {file:?} has no filename"))?;
        PathBuf::from(dir).join(file_name)
    } else {
        expand_home(file, env)?
    };
    let path_for_read = path.clone();
    let content = tokio::task::spawn_blocking(move || match std::fs::read_to_string(&path_for_read) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path_for_read.display())),
    })
    .await
    .map_err(|e| format!("the TOML reader stopped: {e}"))??;
    let Some(content) = content else {
        return Ok(());
    };
    let doc: toml::Value =
        toml::from_str(&content).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let Some(servers_value) = doc.get("mcp_servers") else {
        return Ok(());
    };
    let servers = servers_value
        .as_table()
        .ok_or_else(|| format!("{} has non-table mcp_servers", path.display()))?;
    if servers.is_empty() {
        return Ok(());
    }
    let mut disabled = Map::new();
    for name in servers.keys() {
        disabled.insert(name.clone(), json!({ "enabled": false }));
    }
    merge_env_json_object(env_json, key, disabled)
}

fn check_json_mcp_file(path: &Path, server: &str) -> Result<(), String> {
    let content = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    if content.trim().is_empty() {
        return Ok(());
    }
    let doc: Value = serde_json::from_str(&content)
        .map_err(|e| format!("parse {}: {e}", path.display()))?;
    let Some(servers_value) = doc.get("mcpServers") else {
        return Ok(());
    };
    let servers = servers_value
        .as_object()
        .ok_or_else(|| format!("{} has non-object mcpServers", path.display()))?;
    if servers.contains_key(server) {
        return Err(format!(
            "{} defines global MCP server {server:?}, which collides with aiL's injected MCP server; rename or remove it",
            path.display()
        ));
    }
    Ok(())
}

async fn forbid_json_mcp_server(
    step: &PrepStep,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let server = param(step, "server")?
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "server is not a non-empty string".to_string())?
        .to_string();
    let files_raw: Vec<String> = serde_json::from_value(param(step, "files")?.clone())
        .map_err(|e| format!("files is not a list of strings: {e}"))?;
    let mut paths = Vec::with_capacity(files_raw.len());
    for raw in &files_raw {
        paths.push(expand_home(raw, env)?);
    }
    let plugin_dir = expand_home(
        param(step, "plugin_dir")?
            .as_str()
            .filter(|raw| !raw.is_empty())
            .ok_or_else(|| "plugin_dir is not a non-empty string".to_string())?,
        env,
    )?;
    let plugin_file = param(step, "plugin_file")?
        .as_str()
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| "plugin_file is not a non-empty string".to_string())?
        .to_string();
    if !Path::new(&plugin_file)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(format!("plugin_file {plugin_file:?} must be a relative path"));
    }
    tokio::task::spawn_blocking(move || {
        for path in &paths {
            check_json_mcp_file(path, &server)?;
        }
        let entries = match std::fs::read_dir(&plugin_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(format!("list {}: {err}", plugin_dir.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", plugin_dir.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|e| format!("stat {}: {e}", path.display()))?;
            if file_type.is_dir() || (file_type.is_symlink() && path.is_dir()) {
                check_json_mcp_file(&path.join(&plugin_file), &server)?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("the JSON MCP checker stopped: {e}"))?
}

async fn disable_devin_mcp_servers(
    step: &PrepStep,
    tree: &dyn ProcessTree,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let argv: Vec<String> = serde_json::from_value(param(step, "command")?.clone())
        .map_err(|e| format!("command is not a list of strings: {e}"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "command is empty".to_string())?;
    let output = param(step, "output")?
        .as_str()
        .ok_or_else(|| "output is not a string".to_string())?;
    let forbid = param(step, "forbid_server")?
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "forbid_server is not a non-empty string".to_string())?;
    let target = relative_target(cwd, output)?;
    let command = TreeCommand {
        program: program.into(),
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
        env: env.clone(),
        env_remove: Vec::new(),
    };
    let stdout = run_command(tree, &command).await?;
    let list: Value = serde_json::from_slice(&stdout)
        .map_err(|e| format!("`{}` did not print JSON: {e}", argv.join(" ")))?;
    let items = list
        .as_array()
        .ok_or_else(|| format!("`{}` did not print a JSON array", argv.join(" ")))?;
    let mut disabled = Map::new();
    for (idx, item) in items.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("`{}` entry {idx} has no string name", argv.join(" ")))?;
        if name == forbid {
            return Err(format!(
                "`{}` lists global MCP server {name:?}, which collides with aiL's injected MCP server; rename or remove it",
                argv.join(" ")
            ));
        }
        disabled.insert(name.to_string(), json!({ "disabled": true }));
    }
    let body = serde_json::to_vec_pretty(&json!({ "mcpServers": disabled }))
        .map_err(|e| format!("encode {}: {e}", target.display()))?;
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create directory {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, body).map_err(|e| format!("write {}: {e}", target.display()))
    })
    .await
    .map_err(|e| format!("the devin MCP config writer stopped: {e}"))?
}

fn unquote_yaml_scalar(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn dsh_mcp_ids(dump: &str, package: &str) -> Result<Vec<String>, String> {
    let mut entries = 0usize;
    let mut current_id: Option<String> = None;
    let mut current_name: Option<String> = None;
    let mut matched = Vec::new();
    let mut seen = BTreeSet::new();
    let flush = |id: &mut Option<String>,
                 name: &mut Option<String>,
                 matched: &mut Vec<String>,
                 seen: &mut BTreeSet<String>| {
        if let (Some(entry_id), Some(entry_name)) = (id.take(), name.take())
            && entry_name == package
            && seen.insert(entry_id.clone())
        {
            matched.push(entry_id);
        }
    };
    for line in dump.lines() {
        if let Some(rest) = line.strip_prefix("- ") {
            flush(&mut current_id, &mut current_name, &mut matched, &mut seen);
            entries += 1;
            if let Some(val) = rest.strip_prefix("id:") {
                let id = unquote_yaml_scalar(val);
                if !id.is_empty() {
                    current_id = Some(id.to_string());
                }
            } else if let Some(val) = rest.strip_prefix("name:") {
                let name = unquote_yaml_scalar(val);
                if !name.is_empty() {
                    current_name = Some(name.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("  ") {
            if rest.starts_with(' ') {
                continue;
            }
            if let Some(val) = rest.strip_prefix("id:") {
                let id = unquote_yaml_scalar(val);
                if !id.is_empty() {
                    current_id = Some(id.to_string());
                }
            } else if let Some(val) = rest.strip_prefix("name:") {
                let name = unquote_yaml_scalar(val);
                if !name.is_empty() {
                    current_name = Some(name.to_string());
                }
            }
        }
    }
    flush(&mut current_id, &mut current_name, &mut matched, &mut seen);
    if entries == 0 {
        return Err("dsh dump-config produced no entries".to_string());
    }
    Ok(matched)
}

async fn disable_dsh_mcp_clients(
    step: &PrepStep,
    tree: &dyn ProcessTree,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let argv: Vec<String> = serde_json::from_value(param(step, "command")?.clone())
        .map_err(|e| format!("command is not a list of strings: {e}"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "command is empty".to_string())?;
    let package = param(step, "package")?
        .as_str()
        .ok_or_else(|| "package is not a string".to_string())?;
    let patch_file = param(step, "patch_file")?
        .as_str()
        .ok_or_else(|| "patch_file is not a string".to_string())?;
    let target = relative_target(cwd, patch_file)?;
    let command = TreeCommand {
        program: program.into(),
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
        env: env.clone(),
        env_remove: Vec::new(),
    };
    let stdout = run_command(tree, &command).await?;
    let dump = String::from_utf8(stdout)
        .map_err(|e| format!("`{}` printed non-UTF-8 output: {e}", argv.join(" ")))?;
    let ids = dsh_mcp_ids(&dump, package)?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut additions = String::new();
    for id in ids {
        let quoted =
            serde_json::to_string(&id).map_err(|e| format!("encode dsh id {id:?}: {e}"))?;
        additions.push_str(&format!("- id: {quoted}\n  disabled: true\n"));
    }
    tokio::task::spawn_blocking(move || {
        let mut current = match std::fs::read_to_string(&target) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
            Err(err) => return Err(format!("read {}: {err}", target.display())),
        };
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(&additions);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create directory {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, current).map_err(|e| format!("write {}: {e}", target.display()))
    })
    .await
    .map_err(|e| format!("the dsh patch writer stopped: {e}"))?
}

async fn select_quota_home(
    step: &PrepStep,
    env: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let kind = param(step, "kind")?
        .as_str()
        .ok_or_else(|| "kind is not a string".to_string())?
        .to_string();
    if !matches!(kind.as_str(), "claude" | "codex") {
        return Err(format!("unknown quota pool kind {kind:?}"));
    }
    let env_dir = param(step, "env_dir")?
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "env_dir is not a non-empty string".to_string())?
        .to_string();
    let raw_candidates: Vec<String> = serde_json::from_value(param(step, "candidates")?.clone())
        .map_err(|e| format!("candidates is not a list of strings: {e}"))?;
    if raw_candidates.is_empty() {
        return Err("candidates is empty".to_string());
    }
    if lookup_env(env, &env_dir).is_some() {
        return Ok(());
    }
    let pool_env_key = format!("{env_dir}_POOL");
    let candidates = if let Some(override_raw) = lookup_env(env, &pool_env_key) {
        std::env::split_paths(&override_raw).filter(|p| !p.as_os_str().is_empty()).collect()
    } else {
        expand_quota_candidates(&kind, &raw_candidates, env)?
    };
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let chosen = tokio::task::spawn_blocking(move || {
        let picked = choose_quota_home(&kind, &candidates, now_s)?;
        if let Some(dir) = &picked {
            record_quota_selected(dir);
        }
        Ok::<Option<PathBuf>, String>(picked)
    })
    .await
    .map_err(|e| format!("the quota pool selector stopped: {e}"))??;
    if let Some(dir) = chosen {
        env.insert(env_dir, dir.display().to_string());
    }
    Ok(())
}

fn has_quota_auth(kind: &str, dir: &Path) -> bool {
    match kind {
        "claude" => dir.join(".credentials.json").is_file() || dir.join("credentials.json").is_file(),
        "codex" => dir.join("auth.json").is_file(),
        _ => false,
    }
}

fn expand_quota_candidates(
    kind: &str,
    raw_candidates: &[String],
    env: &BTreeMap<String, String>,
) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for raw in raw_candidates {
        let expanded = expand_home(raw, env)?;
        let file_name = expanded.file_name().and_then(|n| n.to_str());
        if let (Some(parent), Some(pattern)) = (expanded.parent(), file_name)
            && let Some(prefix) = pattern.strip_suffix('*')
            && !prefix.contains('*')
        {
            if let Ok(entries) = std::fs::read_dir(parent) {
                let mut matched: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_dir()
                            && p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with(prefix) && n.len() > prefix.len())
                            && has_quota_auth(kind, p)
                    })
                    .collect();
                matched.sort();
                for path in matched {
                    if !out.contains(&path) {
                        out.push(path);
                    }
                }
            }
        } else if !out.contains(&expanded) {
            out.push(expanded);
        }
    }
    Ok(out)
}

const QUOTA_EXHAUSTED_PCT: f64 = 99.0;
const CLAUDE_CACHE_STALE_S: i64 = 30 * 60;
static QUOTA_SELECTION_SEQ: AtomicU64 = AtomicU64::new(1);
static QUOTA_LAST_SELECTED: LazyLock<Mutex<BTreeMap<PathBuf, u64>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn record_quota_selected(dir: &Path) {
    let seq = QUOTA_SELECTION_SEQ.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut map) = QUOTA_LAST_SELECTED.lock() {
        map.insert(dir.to_path_buf(), seq);
    }
}

fn read_quota_selected_seq(dir: &Path) -> u64 {
    QUOTA_LAST_SELECTED
        .lock()
        .ok()
        .and_then(|map| map.get(dir).copied())
        .unwrap_or(0)
}

fn choose_quota_home(
    kind: &str,
    candidates: &[PathBuf],
    now_s: i64,
) -> Result<Option<PathBuf>, String> {
    let existing: Vec<&PathBuf> = candidates.iter().filter(|dir| dir.is_dir()).collect();
    if existing.len() <= 1 {
        return Ok(None);
    }
    let mut scored: Vec<((bool, bool, u64, u64, usize), &PathBuf)> = Vec::with_capacity(existing.len());
    for (idx, dir) in existing.iter().copied().enumerate() {
        let (authed, pct) = match kind {
            "claude" => (
                dir.join(".credentials.json").is_file() || dir.join("credentials.json").is_file(),
                claude_utilization_pct(dir, now_s),
            ),
            "codex" => (
                dir.join("auth.json").is_file(),
                codex_utilization_pct(dir, now_s),
            ),
            other => return Err(format!("unknown quota pool kind {other:?}")),
        };
        let exhausted = pct >= QUOTA_EXHAUSTED_PCT;
        let milli = (pct.clamp(0.0, 1_000.0) * 1_000.0).round() as u64;
        let last_selected = read_quota_selected_seq(dir);
        scored.push(((!authed, exhausted, milli, last_selected, idx), dir));
    }
    if scored.iter().all(|((unauthed, _, _, _, _), _)| *unauthed) {
        return Ok(None);
    }
    scored.sort_by_key(|(score, _)| *score);
    Ok(scored.first().map(|(_, dir)| (*dir).clone()))
}

fn claude_utilization_pct(dir: &Path, now_s: i64) -> f64 {
    let Ok(text) = std::fs::read_to_string(dir.join(".claude.json")) else {
        return 0.0;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return 0.0;
    };
    let Some(cached) = doc.get("cachedUsageUtilization") else {
        return 0.0;
    };
    let stale = cached
        .get("fetchedAtMs")
        .and_then(Value::as_i64)
        .is_some_and(|ms| now_s.saturating_sub(ms / 1000) > CLAUDE_CACHE_STALE_S);
    let Some(util) = cached.get("utilization") else {
        return 0.0;
    };
    let mut peak = 0.0_f64;
    for window_key in ["five_hour", "seven_day"] {
        if let Some(win) = util.get(window_key) {
            let expired = win
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_unix_s)
                .is_some_and(|reset| reset <= now_s);
            if !expired {
                let pct = win
                    .get("utilization_precise")
                    .and_then(Value::as_f64)
                    .or_else(|| win.get("utilization").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                peak = peak.max(pct);
            }
        }
    }
    if let Some(limits) = util.get("limits").and_then(Value::as_array) {
        for item in limits {
            let expired = item
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_unix_s)
                .is_some_and(|reset| reset <= now_s);
            if !expired {
                let pct = item
                    .get("percent_precise")
                    .and_then(Value::as_f64)
                    .or_else(|| item.get("percent").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                peak = peak.max(pct);
            }
        }
    }
    if stale && peak < QUOTA_EXHAUSTED_PCT {
        0.0
    } else {
        peak
    }
}

fn codex_utilization_pct(dir: &Path, now_s: i64) -> f64 {
    let mut files = Vec::new();
    collect_rollouts(&dir.join("sessions"), &mut files);
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().take(ROLLOUT_SCAN_LIMIT) {
        let Some(tail) = read_tail_utf8(&path, ROLLOUT_TAIL_BYTES) else {
            continue;
        };
        for line in tail.lines().rev() {
            if !line.contains("rate_limits") {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let rl = obj
                .get("payload")
                .and_then(|p| p.get("rate_limits"))
                .or_else(|| obj.get("rate_limits"));
            let Some(rl) = rl else {
                continue;
            };
            let primary = rl.get("primary").filter(|v| v.is_object());
            let secondary = rl.get("secondary").filter(|v| v.is_object());
            if primary.is_none() && secondary.is_none() {
                continue;
            }
            let mut peak = 0.0_f64;
            for win in [primary, secondary].into_iter().flatten() {
                let expired = win
                    .get("resets_at")
                    .and_then(Value::as_i64)
                    .is_some_and(|reset| reset <= now_s);
                if !expired {
                    let pct = win
                        .get("used_percent")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    peak = peak.max(pct);
                }
            }
            return peak;
        }
    }
    0.0
}

fn collect_rollouts(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_rollouts(&path, out);
        } else if meta.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
        {
            out.push((meta.modified().unwrap_or(UNIX_EPOCH), path));
        }
    }
}

fn read_tail_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > max_bytes {
        file.seek(SeekFrom::Start(len - max_bytes)).ok()?;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_rfc3339_unix_s(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let (date, rest) = raw.split_once(['T', 't', ' '])?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (time_part, offset_s) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0_i64)
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, tz) = rest.split_at(idx);
        let sign = if tz.starts_with('-') { -1_i64 } else { 1_i64 };
        let tz = &tz[1..];
        let (th, tm) = if let Some((h, m)) = tz.split_once(':') {
            (h, m)
        } else if tz.len() == 4 {
            (&tz[..2], &tz[2..])
        } else {
            return None;
        };
        let (th, tm): (i64, i64) = (th.parse().ok()?, tm.parse().ok()?);
        if !(0..=23).contains(&th) || !(0..=59).contains(&tm) {
            return None;
        }
        (t, sign * (th * 3600 + tm * 60))
    } else {
        return None;
    };
    let main_time = time_part.split('.').next()?;
    let mut t = main_time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset_s)
}
