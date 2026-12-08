use serde_yaml::Value;

use crate::error::{CONFIG_PARSE, CONFIG_SCHEMA, ConfigError, PLUGIN_ENV_COUPLING_FORBIDDEN};

const COUPLING_KEYS: [&str; 7] = [
    "harness",
    "harnesses",
    "model",
    "thinking",
    "client",
    "client_name",
    "compute_client",
];

pub(crate) fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

pub(crate) fn index(path: &str, i: usize) -> String {
    format!("{path}[{i}]")
}

pub(crate) struct Report<'e> {
    pub(crate) file: String,
    pub(crate) errors: &'e mut Vec<ConfigError>,
}

impl Report<'_> {
    pub(crate) fn err(&mut self, key: &str, code: &str, message: impl Into<String>) {
        self.errors
            .push(ConfigError::new(self.file.clone(), key, code, message));
    }

    pub(crate) fn schema(&mut self, key: &str, message: impl Into<String>) {
        self.err(key, CONFIG_SCHEMA, message);
    }
}

pub(crate) fn parse_doc(report: &mut Report<'_>, bytes: &[u8]) -> Option<Value> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => {
            report.err("", CONFIG_PARSE, format!("not UTF-8: {e}"));
            return None;
        }
    };
    match serde_yaml::from_str::<Value>(text) {
        Ok(value) => Some(value),
        Err(e) => {
            report.err("", CONFIG_PARSE, e.to_string());
            None
        }
    }
}

pub(crate) struct Obj<'v> {
    pub(crate) path: String,
    entries: Vec<(&'v str, &'v Value)>,
    used: Vec<bool>,
}

pub(crate) fn obj<'v>(report: &mut Report<'_>, value: &'v Value, path: &str) -> Option<Obj<'v>> {
    let Value::Mapping(map) = value else {
        report.schema(path, format!("must be a mapping, not {}", kind(value)));
        return None;
    };
    let mut entries = Vec::new();
    for (key, value) in map {
        match key.as_str() {
            Some(key) => entries.push((key, value)),
            None => report.schema(path, format!("has a non-string key {key:?}")),
        }
    }
    let used = vec![false; entries.len()];
    Some(Obj {
        path: path.to_string(),
        entries,
        used,
    })
}

impl<'v> Obj<'v> {
    pub(crate) fn key(&self, key: &str) -> String {
        join(&self.path, key)
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<&'v Value> {
        let at = self.entries.iter().position(|(name, _)| *name == key)?;
        self.used[at] = true;
        let value = self.entries[at].1;
        (!value.is_null()).then_some(value)
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.entries
            .iter()
            .any(|(name, value)| *name == key && !value.is_null())
    }

    pub(crate) fn rest(&mut self) -> Vec<(&'v str, &'v Value)> {
        let mut rest = Vec::new();
        for (at, (key, value)) in self.entries.iter().enumerate() {
            if !self.used[at] {
                self.used[at] = true;
                rest.push((*key, *value));
            }
        }
        rest
    }

    pub(crate) fn finish(self, report: &mut Report<'_>, coupling: bool) {
        for (at, (key, _)) in self.entries.iter().enumerate() {
            if self.used[at] {
                continue;
            }
            let path = join(&self.path, key);
            if coupling && COUPLING_KEYS.contains(key) {
                report.err(
                    &path,
                    PLUGIN_ENV_COUPLING_FORBIDDEN,
                    format!("a plugin must not pin the LLM environment ({key}); bind it in cfg.db instead"),
                );
            } else {
                report.schema(&path, "unknown key");
            }
        }
    }

    pub(crate) fn req_str(&mut self, report: &mut Report<'_>, key: &str) -> Option<String> {
        let path = self.key(key);
        match self.get(key) {
            Some(value) => text(report, value, &path),
            None => {
                report.schema(&path, "is required");
                None
            }
        }
    }

    pub(crate) fn opt_str(&mut self, report: &mut Report<'_>, key: &str) -> Option<String> {
        let path = self.key(key);
        self.get(key).and_then(|value| text(report, value, &path))
    }

    pub(crate) fn opt_bool(&mut self, report: &mut Report<'_>, key: &str) -> Option<bool> {
        let path = self.key(key);
        let value = self.get(key)?;
        match value.as_bool() {
            Some(flag) => Some(flag),
            None => {
                report.schema(&path, format!("must be true or false, not {}", kind(value)));
                None
            }
        }
    }

    pub(crate) fn req_positive(&mut self, report: &mut Report<'_>, key: &str) -> Option<u64> {
        let path = self.key(key);
        match self.get(key) {
            Some(value) => positive(report, value, &path),
            None => {
                report.schema(&path, "is required");
                None
            }
        }
    }

    pub(crate) fn opt_positive(&mut self, report: &mut Report<'_>, key: &str) -> Option<u64> {
        let path = self.key(key);
        self.get(key).and_then(|value| positive(report, value, &path))
    }

    pub(crate) fn str_list(
        &mut self,
        report: &mut Report<'_>,
        key: &str,
        required: bool,
    ) -> Option<Vec<String>> {
        let path = self.key(key);
        let Some(value) = self.get(key) else {
            if required {
                report.schema(&path, "is required");
                return None;
            }
            return Some(Vec::new());
        };
        texts(report, value, &path)
    }

    pub(crate) fn version(&mut self, report: &mut Report<'_>) {
        match self.get("version") {
            Some(value) if value.as_u64() == Some(1) => {}
            Some(value) => report.schema(
                &self.key("version"),
                format!("must be 1, not {}", render(value)),
            ),
            None => report.schema(&self.key("version"), "is required and must be 1"),
        }
    }
}

pub(crate) fn text(report: &mut Report<'_>, value: &Value, path: &str) -> Option<String> {
    match value.as_str() {
        Some(text) if !text.is_empty() => Some(text.to_string()),
        Some(_) => {
            report.schema(path, "must not be empty");
            None
        }
        None => {
            report.schema(path, format!("must be a string, not {}", kind(value)));
            None
        }
    }
}

pub(crate) fn texts(report: &mut Report<'_>, value: &Value, path: &str) -> Option<Vec<String>> {
    let items = seq(report, value, path)?;
    let mut out = Vec::new();
    let mut ok = true;
    for (i, item) in items.iter().enumerate() {
        match text(report, item, &index(path, i)) {
            Some(item) => out.push(item),
            None => ok = false,
        }
    }
    ok.then_some(out)
}

pub(crate) fn seq<'v>(report: &mut Report<'_>, value: &'v Value, path: &str) -> Option<&'v [Value]> {
    match value.as_sequence() {
        Some(items) => Some(items.as_slice()),
        None => {
            report.schema(path, format!("must be a list, not {}", kind(value)));
            None
        }
    }
}

pub(crate) fn positive(report: &mut Report<'_>, value: &Value, path: &str) -> Option<u64> {
    match value.as_u64() {
        Some(n) if n >= 1 => Some(n),
        _ => {
            report.schema(path, format!("must be a whole number of at least 1, not {}", render(value)));
            None
        }
    }
}

pub(crate) fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a list",
        Value::Mapping(_) => "a mapping",
        Value::Tagged(_) => "a tagged value",
    }
}

pub(crate) fn render(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(text) => format!("{text:?}"),
        other => kind(other).to_string(),
    }
}

pub(crate) fn to_json(value: &Value) -> Result<serde_json::Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}
