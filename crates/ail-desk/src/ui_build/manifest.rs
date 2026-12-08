use std::collections::{BTreeMap, BTreeSet};

use ail_store::content_hash;
use serde::Deserialize;
use serde_json::Value;

use super::{MANIFEST, SHELL};

const SCHEMA_VERSION: u64 = 1;
const ID_MAX: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manifest {
    schema_version: u64,
    id: String,
    name: String,
    version: String,
    host_api_version: String,
    entry: String,
    #[serde(default)]
    styles: Vec<String>,
    contributes: Contributes,
    files: BTreeMap<String, Listed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Contributes {
    #[serde(default)]
    views: Vec<View>,
    #[serde(default)]
    themes: Vec<Theme>,
    #[serde(default)]
    shell_slots: Vec<ShellSlot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    #[serde(rename = "zh")]
    _zh: String,
    #[serde(rename = "en")]
    _en: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    id: String,
    #[serde(rename = "title")]
    _title: Text,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Skin,
    World,
    Custom,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Theme {
    id: String,
    #[serde(rename = "label")]
    _label: Text,
    #[serde(rename = "layout")]
    _layout: Layout,
    stylesheet: String,
}

#[derive(Deserialize)]
enum Slot {
    #[serde(rename = "left.section")]
    LeftSection,
    #[serde(rename = "right.panel")]
    RightPanel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellSlot {
    id: String,
    #[serde(rename = "slot")]
    _slot: Slot,
    #[serde(rename = "title")]
    _title: Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    sha256: String,
    bytes: u64,
}

pub(crate) struct Checked {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) host_api: i64,
    pub(crate) manifest: Value,
}

fn bad(field: &str, why: impl std::fmt::Display) -> String {
    format!("{MANIFEST} {field}: {why}")
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= ID_MAX
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn plain(path: &str) -> bool {
    !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn host_api_major(range: &str) -> Option<i64> {
    let parts: Vec<&str> = range.strip_prefix('^').unwrap_or(range).split('.').collect();
    let numbers: Vec<i64> = parts
        .iter()
        .filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|part| part.parse::<u32>().ok().map(i64::from))
        .collect();
    (parts.len() == 3 && numbers.len() == 3).then(|| numbers[0])
}

fn packed(files: &BTreeMap<String, Vec<u8>>, field: &str, path: &str, extensions: &[&str]) -> Result<(), String> {
    if !plain(path) {
        return Err(bad(
            field,
            format!("{path:?} is not a relative path without a leading /, \\, empty, . or .. segments"),
        ));
    }
    if !extensions.iter().any(|extension| path.ends_with(extension)) {
        return Err(bad(field, format!("{path} is not a {} file", extensions.join(" or "))));
    }
    if path == MANIFEST || !files.contains_key(path) {
        return Err(bad(field, format!("the bundle has no {path}")));
    }
    Ok(())
}

fn unique<'a>(field: &str, values: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for value in values {
        if value.is_empty() {
            return Err(bad(field, "an entry is empty"));
        }
        if !seen.insert(value) {
            return Err(bad(field, format!("{value:?} is listed twice")));
        }
    }
    Ok(())
}

pub(crate) fn check_bundle(plugin: &str, files: &BTreeMap<String, Vec<u8>>) -> Result<Checked, String> {
    let text = files
        .get(MANIFEST)
        .ok_or_else(|| format!("the bundle has no {MANIFEST} at its root"))?;
    let raw: Value = serde_json::from_slice(text).map_err(|e| format!("{MANIFEST} is not JSON: {e}"))?;
    let manifest: Manifest = serde_json::from_slice(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(bad(
            "schemaVersion",
            format!("{} is not supported; it is {SCHEMA_VERSION}", manifest.schema_version),
        ));
    }
    if !valid_id(&manifest.id) {
        return Err(bad(
            "id",
            format!(
                "{:?} is not 1-{ID_MAX} characters matching ^[A-Za-z0-9][A-Za-z0-9_.-]*$",
                manifest.id
            ),
        ));
    }
    if manifest.id == SHELL {
        return Err(bad("id", format!("{SHELL} is the embedded web shell, not an uploaded plugin")));
    }
    if manifest.id != plugin {
        return Err(bad("id", format!("{:?} is not the plugin {plugin:?} of the address", manifest.id)));
    }
    if manifest.name.trim().is_empty() {
        return Err(bad("name", "is empty"));
    }
    if manifest.version.is_empty() || manifest.version.contains(|c: char| c == '+' || c.is_whitespace()) {
        return Err(bad(
            "version",
            format!("{:?} is empty or holds + or whitespace", manifest.version),
        ));
    }
    let host_api = host_api_major(&manifest.host_api_version).ok_or_else(|| {
        bad(
            "hostApiVersion",
            format!(
                "{:?} is not ^MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH in decimal numbers",
                manifest.host_api_version
            ),
        )
    })?;
    for path in files.keys().filter(|path| *path != MANIFEST) {
        if !manifest.files.contains_key(path) {
            return Err(bad("files", format!("{path} is in the bundle but not listed")));
        }
    }
    for (path, listed) in &manifest.files {
        let bytes = files
            .get(path)
            .filter(|_| path != MANIFEST)
            .ok_or_else(|| bad("files", format!("{path} is listed but not in the bundle")))?;
        if listed.bytes != bytes.len() as u64 {
            return Err(bad(
                "files",
                format!("{path} is {} bytes, not the listed {}", bytes.len(), listed.bytes),
            ));
        }
        let sha256 = content_hash(bytes);
        if listed.sha256 != sha256 {
            return Err(bad(
                "files",
                format!("{path} has SHA-256 {sha256}, not the listed {}", listed.sha256),
            ));
        }
    }
    packed(files, "entry", &manifest.entry, &[".js", ".mjs"])?;
    for style in &manifest.styles {
        packed(files, "styles", style, &[".css"])?;
    }
    unique("styles", manifest.styles.iter().map(String::as_str))?;
    let contributes = &manifest.contributes;
    if contributes.views.is_empty() && contributes.themes.is_empty() && contributes.shell_slots.is_empty() {
        return Err(bad("contributes", "views, themes and shellSlots are all empty"));
    }
    unique("contributes.views", contributes.views.iter().map(|view| view.id.as_str()))?;
    unique("contributes.themes", contributes.themes.iter().map(|theme| theme.id.as_str()))?;
    unique(
        "contributes.shellSlots",
        contributes.shell_slots.iter().map(|slot| slot.id.as_str()),
    )?;
    for theme in &contributes.themes {
        packed(files, "contributes.themes[].stylesheet", &theme.stylesheet, &[".css"])?;
    }
    Ok(Checked {
        id: manifest.id,
        version: manifest.version,
        host_api,
        manifest: raw,
    })
}
