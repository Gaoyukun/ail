use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use encoding_rs::Encoding;
use serde::Deserialize;

use super::media::{self, MediaFile};
use super::{display, document, invalid, limit, resolve, spill_text, truncate};
use crate::host::MediaReader;
use crate::output::{ContentBlock, ToolOutput};

pub(crate) const IMAGE_LIMIT: usize = 5 * 1024 * 1024;
const LINE_LIMIT: usize = 2_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct View {
    path: Option<String>,
    paths: Option<Vec<String>>,
    offset: Option<usize>,
    limit: Option<usize>,
    encoding: Option<String>,
}

pub(super) fn run(cwd: &Path, args: View, budget: usize, media: Option<&MediaReader>) -> Result<ToolOutput> {
    let text_limit = budget;
    let offset = args.offset.unwrap_or(1);
    if offset == 0 {
        return Err(invalid("offset must be at least 1"));
    }
    let encoding = args
        .encoding
        .as_deref()
        .map(document::encoding)
        .transpose()?;
    let options = Options {
        offset,
        limit: limit(args.limit, usize::MAX)?,
        encoding,
        media,
    };
    match (args.path, args.paths) {
        (Some(path), None) => one(cwd, &path, &options, budget, true),
        (None, Some(paths)) if (1..=16).contains(&paths.len()) => {
            let mut output = String::new();
            let mut omitted = Vec::new();
            for (index, path) in paths.iter().enumerate() {
                let heading = format!("--- {} ---\n", path.replace('\\', "/"));
                let available = budget.saturating_sub(heading.len() + 1);
                if available < LINE_LIMIT + 180 || output.len() > budget - heading.len() {
                    omitted.push(index);
                    continue;
                }
                let result = one(cwd, path, &options, available - 150, false)?;
                let [ContentBlock::Text { text }] = result.content.as_slice() else {
                    unreachable!("batch view returns only text")
                };
                if output.len() + text.len() > available {
                    omitted.push(index);
                    continue;
                }
                output.push_str(&heading);
                output.push_str(text);
                output.push('\n');
            }
            if !omitted.is_empty() {
                output.push_str("\nOmitted paths. Call view again for these entries:\n");
                let name_budget = (text_limit - output.len()) / omitted.len() - 5;
                for index in omitted {
                    let name = paths[index].replace('\\', "/");
                    output.push_str(&format!(
                        "#{} {}\n",
                        index + 1,
                        truncate(&name, name_budget)
                    ));
                }
            }
            Ok(ToolOutput::text(output))
        }
        _ => Err(invalid(
            "provide exactly one of path or paths (1 to 16 paths)",
        )),
    }
}

struct Options<'a> {
    offset: usize,
    limit: usize,
    encoding: Option<&'static Encoding>,
    media: Option<&'a MediaReader>,
}

fn one(cwd: &Path, raw: &str, options: &Options, budget: usize, image: bool) -> Result<ToolOutput> {
    let path = resolve(cwd, raw)?;
    let name = display(cwd, &path);
    let metadata = fs::metadata(&path).with_context(|| format!("checking {name:?}"))?;
    let file = metadata
        .is_file()
        .then(|| File::open(&path).with_context(|| format!("opening {name:?}")))
        .transpose()?;
    let Some(mut file) = file else {
        if metadata.is_dir() {
            return directory(&path, &name, options, budget);
        }
        bail!("{name:?} is not a regular file ({} bytes)", metadata.len());
    };
    let mut header = Vec::new();
    (&mut file)
        .take(12)
        .read_to_end(&mut header)
        .with_context(|| format!("reading header of {name:?}"))?;
    if let Some(reader) = options.media
        && let Some(mime) = image_mime(&header).or_else(|| media::audio_video(&path))
    {
        if !image {
            return Ok(ToolOutput::text(media::described(
                truncate(&name, 1024),
                mime,
                metadata.len(),
            )));
        }
        let modified = metadata
            .modified()
            .with_context(|| format!("reading the modification time of {name:?}"))?
            .duration_since(UNIX_EPOCH)
            .with_context(|| format!("modification time of {name:?}"))?;
        let resolved = fs::canonicalize(&path).with_context(|| format!("resolving {name:?}"))?;
        let file = MediaFile {
            name: truncate(&name, 1024).to_owned(),
            path: resolved,
            mime,
            size: metadata.len(),
            modified: u64::try_from(modified.as_nanos())
                .with_context(|| format!("modification time of {name:?}"))?,
        };
        return media::stage(&reader.draft, &file, &reader.tool);
    }
    if let Some(mime) = image_mime(&header) {
        if metadata.len() > IMAGE_LIMIT as u64 {
            bail!("image {name:?} is {} bytes, above 5 MiB", metadata.len());
        }
        let suffix = if image {
            ""
        } else {
            " Use view with path to see the image."
        };
        let message = format!(
            "Image {:?} ({mime}, {} bytes).{suffix}",
            truncate(&name, 1024),
            metadata.len()
        );
        let mut result = ToolOutput::text(message);
        if image {
            (&mut file)
                .take((IMAGE_LIMIT + 1 - header.len()) as u64)
                .read_to_end(&mut header)
                .with_context(|| format!("reading image {name:?}"))?;
            if header.len() > IMAGE_LIMIT {
                bail!("image {name:?} grew beyond 5 MiB while reading it");
            }
            result.content.push(ContentBlock::Image {
                mime_type: mime.into(),
                data: STANDARD.encode(header),
            });
        }
        return Ok(result);
    }
    if header.starts_with(b"%PDF-")
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        file.rewind()
            .with_context(|| format!("rewinding PDF {name:?}"))?;
        let pdf =
            lopdf::Document::load_from(file).with_context(|| format!("loading PDF {name:?}"))?;
        let pages = pdf.get_pages();
        let mut page = Page::new(options, budget);
        for &number in pages.keys().skip(options.offset - 1).take(options.limit) {
            let text = pdf
                .extract_text(&[number])
                .with_context(|| format!("extracting text from {name:?}, page {number}"))?;
            let section = format!("--- Page {number} ---\n{}\n", text.trim());
            if page.shown == 0 && section.len() > budget {
                if image {
                    let path = spill_text(&section).with_context(|| {
                        format!("saving extracted text for {name:?}, page {number}")
                    })?;
                    let note =
                        format!("Page {number} exceeds the text budget. Full page text: {path}\n");
                    page.push(&note);
                } else {
                    page.push(&format!("Page {number} exceeds the remaining batch budget. Continue with view using this path alone and offset={number}.\n"));
                }
                break;
            }
            if !page.push(&section) {
                break;
            }
        }
        return Ok(page.finish(pages.len(), "pages"));
    }
    file.read_to_end(&mut header)
        .with_context(|| format!("reading {name:?}"))?;
    let doc = document::decode(&header, options.encoding, &name)?;
    let mut page = Page::new(options, budget);
    for (index, line) in doc
        .text
        .lines()
        .enumerate()
        .skip(options.offset - 1)
        .take(options.limit)
    {
        let text = if line.len() > LINE_LIMIT {
            format!(
                "{} [line truncated]",
                truncate(line, LINE_LIMIT - " [line truncated]".len())
            )
        } else {
            line.to_owned()
        };
        if !page.push(&format!("{}\t{text}\n", index + 1)) {
            break;
        }
    }
    Ok(page.finish(doc.text.lines().count(), "lines"))
}

fn directory(path: &Path, name: &str, options: &Options, budget: usize) -> Result<ToolOutput> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path).with_context(|| format!("listing {name:?}"))? {
        let entry = entry.with_context(|| format!("reading an entry in {name:?}"))?;
        let path = entry.path();
        let directory = entry
            .file_type()
            .with_context(|| format!("checking {}", path.display()))?
            .is_dir();
        entries.push((!directory, entry.file_name()));
    }
    entries.sort();
    let mut page = Page::new(options, budget);
    for (file, entry) in entries.iter().skip(options.offset - 1).take(options.limit) {
        let suffix = if *file { "" } else { "/" };
        if !page.push(&format!("{}{suffix}\n", entry.to_string_lossy())) {
            break;
        }
    }
    Ok(page.finish(entries.len(), "entries"))
}

struct Page {
    offset: usize,
    budget: usize,
    shown: usize,
    body: String,
}

impl Page {
    fn new(options: &Options, budget: usize) -> Self {
        Self {
            offset: options.offset,
            budget,
            shown: 0,
            body: String::new(),
        }
    }

    fn push(&mut self, item: &str) -> bool {
        if item.len() > self.budget - self.body.len() {
            if self.shown != 0 {
                return false;
            }
            let marker = "\n[item truncated]\n";
            self.body
                .push_str(truncate(item, self.budget - marker.len()));
            self.body.push_str(marker);
        } else {
            self.body.push_str(item);
        }
        self.shown += 1;
        true
    }

    fn finish(mut self, total: usize, unit: &str) -> ToolOutput {
        let end = self.offset - 1 + self.shown;
        if end < total {
            self.body.push_str(&format!("\n(Partial: {unit} {}-{end} of {total}. Continue with offset={} and the same path.)",
                self.offset, end + 1));
        } else {
            self.body
                .push_str(&format!("\n(Complete: {total} {unit}.)"));
        }
        ToolOutput::text(self.body)
    }
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [137, b'P', b'N', b'G', 13, 10, 26, 10, ..] => Some("image/png"),
        [255, 216, 255, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [b'B', b'M', ..] if document::Document::decode(bytes, None).is_none() => Some("image/bmp"),
        _ => None,
    }
}
