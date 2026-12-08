use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use crate::output::ToolOutput;
use anyhow::{Context, Result, bail};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use serde::Deserialize;

use super::{display, invalid, read, resolve};

pub(super) fn encoding(label: &str) -> Result<&'static Encoding> {
    Encoding::for_label_no_replacement(label.as_bytes())
        .ok_or_else(|| invalid(format!("unknown encoding {label:?}")))
}

pub(super) struct Document {
    pub text: String,
    encoding: &'static Encoding,
    bom: Vec<u8>,
    eol: &'static str,
}

impl Document {
    pub fn decode(bytes: &[u8], requested: Option<&'static Encoding>) -> Option<Self> {
        let bom = Encoding::for_bom(bytes);
        let encoding = requested
            .or_else(|| bom.map(|(encoding, _)| encoding))
            .unwrap_or_else(|| {
                if std::str::from_utf8(bytes).is_ok() {
                    UTF_8
                } else {
                    let mut detector = chardetng::EncodingDetector::new();
                    detector.feed(bytes, true);
                    detector.guess(None, true)
                }
            });
        let bom_len = bom
            .filter(|(detected, _)| *detected == encoding)
            .map_or(0, |(_, len)| len);
        let text =
            encoding.decode_without_bom_handling_and_without_replacement(&bytes[bom_len..])?;
        if text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t' | '\x0c'))
        {
            return None;
        }
        let crlf = text.matches("\r\n").count();
        let lf = text.bytes().filter(|&byte| byte == b'\n').count() - crlf;
        Some(Self {
            text: text.into_owned(),
            encoding,
            bom: bytes[..bom_len].to_vec(),
            eol: if crlf > lf { "\r\n" } else { "\n" },
        })
    }

    fn normalize(&self, text: &str) -> String {
        let lf = text.replace("\r\n", "\n");
        if self.eol == "\r\n" {
            lf.replace('\n', "\r\n")
        } else {
            lf
        }
    }

    fn encode(&self, text: &str, name: &str) -> Result<Vec<u8>> {
        let mut bytes = self.bom.clone();
        if self.encoding == UTF_16LE || self.encoding == UTF_16BE {
            for unit in text.encode_utf16() {
                let encoded = if self.encoding == UTF_16LE {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                };
                bytes.extend_from_slice(&encoded);
            }
        } else {
            let (encoded, _, unmappable) = self.encoding.encode(text);
            if unmappable {
                bail!(
                    "text for {name:?} is not representable in {}",
                    self.encoding.name()
                );
            }
            bytes.extend_from_slice(&encoded);
        }
        Ok(bytes)
    }
}

pub(super) fn decode(
    bytes: &[u8],
    encoding: Option<&'static Encoding>,
    name: &str,
) -> Result<Document> {
    Document::decode(bytes, encoding).with_context(|| {
        format!(
            "{name:?} is binary or cannot be decoded as text ({} bytes)",
            bytes.len()
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    path: String,
    old_text: String,
    new_text: String,
    #[serde(default)]
    replace_all: bool,
}

pub(super) fn edit(cwd: &Path, args: Edit) -> Result<ToolOutput> {
    if args.old_text.is_empty() {
        return Err(invalid("old_text must not be empty"));
    }
    let path = resolve(cwd, &args.path)?;
    let name = display(cwd, &path);
    let original = read(&path, &name)?;
    let doc = decode(&original, None, &name)?;
    let needle = doc.normalize(&args.old_text);
    let replacement = doc.normalize(&args.new_text);
    let mut matches = doc.text.match_indices(&needle);
    let mut locations = Vec::new();
    let mut line = 1;
    let mut previous = 0;
    for (index, _) in matches.by_ref().take(10) {
        line += doc.text.as_bytes()[previous..index]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count();
        locations.push(line);
        previous = index;
    }
    let count = locations.len() + matches.count();
    if count == 0 || (count > 1 && !args.replace_all) {
        return Err(invalid(format!(
            "{name:?}: old_text matched {count} times (lines {locations:?}); expected exactly one match"
        )));
    }
    let new_text = doc.text.replace(&needle, &replacement);
    install(&path, &name, &doc.encode(&new_text, &name)?)?;
    Ok(ToolOutput::text(format!(
        "Updated {name:?}: replaced {count} occurrence(s), first at line {}.",
        locations[0]
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteFile {
    path: String,
    content: String,
}

pub(super) fn write(cwd: &Path, mut args: WriteFile) -> Result<ToolOutput> {
    let path = resolve(cwd, &args.path)?;
    let name = display(cwd, &path);
    let (action, bytes) = match read(&path, &name) {
        Ok(original) => {
            let doc = decode(&original, None, &name)?;
            args.content = doc.normalize(&args.content);
            ("Updated", doc.encode(&args.content, &name)?)
        }
        Err(error) if super::is_not_found(&error) => {
            let parent = parent(&path, &name)?;
            fs::create_dir_all(parent)
                .with_context(|| format!("creating parent directory for {name:?}"))?;
            ("Created", args.content.as_bytes().to_vec())
        }
        Err(error) => return Err(error),
    };
    install(&path, &name, &bytes)?;
    Ok(ToolOutput::text(format!(
        "{action} {name:?}: {} bytes, {} lines.",
        bytes.len(),
        args.content.lines().count()
    )))
}

fn parent<'a>(path: &'a Path, name: &str) -> Result<&'a Path> {
    path.parent()
        .ok_or_else(|| invalid(format!("{name:?} has no parent directory")))
}

fn install(path: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error).with_context(|| format!("resolving {name:?} for writing")),
    };
    let permissions = match fs::metadata(&target) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("checking {name:?}")),
    };
    let directory = parent(&target, name)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".ail-write-")
        .suffix(".tmp")
        .tempfile_in(directory)
        .with_context(|| format!("staging {name:?}"))?;
    staged
        .write_all(bytes)
        .with_context(|| format!("writing staged {name:?}"))?;
    if let Some(permissions) = permissions {
        staged
            .as_file()
            .set_permissions(permissions)
            .with_context(|| format!("preserving permissions of {name:?}"))?;
    }
    staged
        .persist(&target)
        .map_err(|error| error.error)
        .with_context(|| format!("replacing {name:?}"))?;
    Ok(())
}

