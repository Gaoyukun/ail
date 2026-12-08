use std::fs;
use std::path::Path;

use tempfile::TempDir;

pub const DEFAULT_DESK_TOML: &str =
    "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";

pub struct Scratch {
    dir: TempDir,
}

impl Scratch {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(windows)]
        clear_readonly(self.dir.path());
    }
}

pub fn temp_dir() -> Scratch {
    let dir = tempfile::Builder::new()
        .prefix("ail-test-")
        .tempdir()
        .expect("create a temporary directory");
    Scratch { dir }
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_dir() {
            clear_readonly(&path);
            continue;
        }
        let mut permissions = meta.permissions();
        if !permissions.readonly() {
            continue;
        }
        permissions.set_readonly(false);
        if let Err(err) = fs::set_permissions(&path, permissions) {
            eprintln!(
                "ail-testkit: {} stays read-only and will not be cleaned up: {err}",
                path.display()
            );
        }
    }
}

pub fn write_desk_toml(dir: &Path, text: &str) {
    fs::create_dir_all(dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
    let path = dir.join("desk.toml");
    fs::write(&path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

pub fn write_marker(dir: &Path, marker: &serde_json::Value) {
    fs::create_dir_all(dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
    let path = dir.join("ail-data.json");
    let body = serde_json::to_vec_pretty(marker).expect("encode marker");
    fs::write(&path, body).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

pub fn yaml_to_toml(value: &serde_yaml::Value) -> String {
    toml::to_string(value).unwrap_or_else(|e| panic!("convert {value:?} to TOML: {e}"))
}
