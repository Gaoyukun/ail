mod node;
mod scan;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use node::{Tools, UI_BUILD_FAILED, failure};
pub use node::{BuildError, NodeEnv, node_supported, npm_registry, strip_ansi};
pub(crate) use node::{NODE_RANGE, UI_NODE_NOT_FOUND};
pub use scan::check_built;

use crate::ui_upload::MANIFEST;

const WORK: &str = "ui-build";
const KEPT: &str = "node_modules";
const UI_MANIFEST_INVALID: &str = "UI_MANIFEST_INVALID";
const PLUGIN_INSTALL: [&str; 1] = ["--legacy-peer-deps"];

pub(crate) async fn build(
    state: &Path,
    given: &NodeEnv,
    project: &str,
    files: BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<String, Vec<u8>>, BuildError> {
    if !files.contains_key(MANIFEST) {
        return Err(failure(
            UI_MANIFEST_INVALID,
            format!("the UI source of {project} has no {MANIFEST} at its root"),
        ));
    }
    let work = state.join(WORK).join(project);
    let (src, out) = (work.join("src"), work.join("out"));
    let tools = Tools::find(given, state).await?;
    let placed = src.clone();
    blocking(move || {
        place(&placed, &files).map_err(|error| {
            failure(
                UI_BUILD_FAILED,
                format!("writing the UI source to {}: {error}", placed.display()),
            )
        })
    })
    .await?;
    tools.install(&tools.builder().await?, &[]).await?;
    tools.install(&src, &PLUGIN_INSTALL).await?;
    tools.build(&src, &out).await?;
    let read = out.clone();
    let built = blocking(move || {
        read_tree(&read).map_err(|error| {
            failure(
                UI_BUILD_FAILED,
                format!("reading the build output {}: {error}", read.display()),
            )
        })
    })
    .await?;
    if !built.contains_key(MANIFEST) {
        return Err(failure(
            UI_BUILD_FAILED,
            format!("the UI builder wrote no {MANIFEST} into {}", out.display()),
        ));
    }
    Ok(built)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BuildError> + Send + 'static,
) -> Result<T, BuildError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| failure(UI_BUILD_FAILED, format!("a file step of the UI build: {error}")))?
}

fn place(src: &Path, files: &BTreeMap<String, Vec<u8>>) -> io::Result<()> {
    fs::create_dir_all(src)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_name() == KEPT {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    for (path, bytes) in files {
        let target = src.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, bytes)?;
    }
    Ok(())
}

fn read_tree(root: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                dirs.push((entry.path(), format!("{path}/")));
            } else {
                files.insert(path, fs::read(entry.path())?);
            }
        }
    }
    Ok(files)
}
