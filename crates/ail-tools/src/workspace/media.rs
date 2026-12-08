use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

use super::view::IMAGE_LIMIT;
use crate::output::{ContentBlock, ToolOutput};

pub(crate) const DIRECTORY: &str = "view-media";

const IMAGES: [(&str, &[&str]); 5] = [
    ("image/png", &["png"]),
    ("image/jpeg", &["jpg", "jpeg"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
    ("image/bmp", &["bmp"]),
];

const AUDIO_VIDEO: [(&str, &str); 11] = [
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("wav", "audio/wav"),
    ("ogg", "audio/ogg"),
    ("flac", "audio/flac"),
    ("aac", "audio/aac"),
    ("mp4", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mkv", "video/x-matroska"),
    ("avi", "video/x-msvideo"),
];

pub(crate) fn audio_video(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    AUDIO_VIDEO
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(extension))
        .map(|(_, mime)| *mime)
}

fn extension(mime: &str) -> &'static str {
    match IMAGES.iter().find(|(image, _)| *image == mime) {
        Some((_, extensions)) => extensions[0],
        None => AUDIO_VIDEO
            .iter()
            .find(|(_, known)| *known == mime)
            .map(|(extension, _)| *extension)
            .expect("view recognizes only the listed types"),
    }
}

fn named_for(path: &Path, mime: &str) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    match IMAGES.iter().find(|(image, _)| *image == mime) {
        Some((_, extensions)) => extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension)),
        None => audio_video(path) == Some(mime),
    }
}

pub(crate) fn described(name: &str, mime: &str, size: u64) -> String {
    let (kind, how) = kind(mime);
    format!("{kind} {name:?} ({mime}, {size} bytes). Use view with path to {how}.")
}

fn kind(mime: &str) -> (&'static str, &'static str) {
    match mime.split('/').next() {
        Some("image") => ("Image", "see the image"),
        Some("audio") => ("Audio", "open this media file"),
        _ => ("Video", "open this media file"),
    }
}

pub(crate) struct MediaFile {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) mime: &'static str,
    pub(crate) size: u64,
    pub(crate) modified: u64,
}

pub(crate) fn stage(draft: &Path, file: &MediaFile, tool: &str) -> Result<ToolOutput> {
    let draft = fs::canonicalize(draft)
        .with_context(|| format!("resolving the session draft directory {}", draft.display()))?;
    if named_for(&file.path, file.mime) && file.path.starts_with(&draft) {
        return reply(file, &file.path, tool);
    }
    let destination = draft.join(DIRECTORY).join(staged_name(file)?);
    let current = match fs::metadata(&destination) {
        Ok(existing) => existing.is_file() && existing.len() == file.size,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error).with_context(|| format!("checking {}", destination.display())),
    };
    if !current {
        copy(&file.path, &destination)?;
    }
    reply(file, &destination, tool)
}

fn staged_name(file: &MediaFile) -> Result<String> {
    let file_name = file
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("media file {} has no UTF-8 file name", file.path.display()))?;
    let mut digest = Sha256::new();
    for part in [
        file.path.to_string_lossy().as_bytes(),
        &file.size.to_be_bytes(),
        &file.modified.to_be_bytes(),
    ] {
        digest.update(part);
        digest.update([0]);
    }
    let hash = digest.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let named = Path::new(file_name);
    let (stem, extension) = match named.extension().and_then(|extension| extension.to_str()) {
        Some(known) if named_for(named, file.mime) => (&file_name[..file_name.len() - known.len() - 1], known),
        _ => (file_name, extension(file.mime)),
    };
    let stem = stem
        .chars()
        .take(120)
        .map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
        .collect::<String>();
    Ok(format!("{hash}-{stem}.{extension}"))
}

fn copy(source: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().context("staged media has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let staging = parent.join(format!(
        ".ail-media-{}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .context("staged media has a UTF-8 name")?
    ));
    fs::copy(source, &staging)
        .with_context(|| format!("copying {} to {}", source.display(), staging.display()))?;
    fs::rename(&staging, destination)
        .with_context(|| format!("moving {} to {}", staging.display(), destination.display()))
}

fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.get(..4).is_some_and(|unc| unc.eq_ignore_ascii_case("UNC\\")) => format!(r"\\{}", &rest[4..]),
        Some(rest) => rest.to_string(),
        None => text.into_owned(),
    };
    text.replace('\\', "/")
}

fn reply(file: &MediaFile, staged: &Path, tool: &str) -> Result<ToolOutput> {
    let path = plain(staged);
    let name = &file.name[..file.name.floor_char_boundary(1024)];
    let (mime, size) = (file.mime, file.size);
    let (kind, _) = kind(mime);
    let mut result = if kind != "Image" {
        let action = if kind == "Audio" {
            "listen to this audio file directly"
        } else {
            "watch and listen to this video file directly"
        };
        ToolOutput::text(format!(
            "{kind} {name:?} ({mime}, {size} bytes).\nLocal scratch copy: {path}\nImmediately call `{tool}` on `{path}` to {action}."
        ))
    } else if size > IMAGE_LIMIT as u64 {
        ToolOutput::text(format!(
            "Image {name:?} ({mime}, {size} bytes; exceeds 5 MiB inline limit).\nLocal scratch copy: {path}\nImmediately call `{tool}` on `{path}` to view this image directly."
        ))
    } else {
        ToolOutput::text(format!(
            "Image {name:?} ({mime}, {size} bytes).\nLocal scratch copy: {path}\nIf the inline image is not visible or was offloaded, immediately call `{tool}` on `{path}` (do not read any other offload path) to view it directly."
        ))
    };
    if kind == "Image" && size <= IMAGE_LIMIT as u64 {
        let mut data = Vec::new();
        File::open(staged)
            .with_context(|| format!("opening {}", staged.display()))?
            .take(IMAGE_LIMIT as u64 + 1)
            .read_to_end(&mut data)
            .with_context(|| format!("reading {}", staged.display()))?;
        ensure!(data.len() <= IMAGE_LIMIT, "image {} grew beyond 5 MiB", staged.display());
        result.content.push(ContentBlock::Image {
            mime_type: mime.to_string(),
            data: STANDARD.encode(data),
        });
    }
    Ok(result)
}
