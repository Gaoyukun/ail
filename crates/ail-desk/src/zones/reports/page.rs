use ail_tools::ToolError;

use super::{File, INVALID_ARGUMENT, Kind};

const SDK: &str = "/plugins/shell/static/sdk.js";

fn components(kind: Kind) -> (&'static [&'static str], &'static [&'static str]) {
    match kind {
        Kind::Review => (
            &[SDK, "/plugins/shell/static/kit/review.js"],
            &["/plugins/shell/static/kit/review.css"],
        ),
        Kind::Presentation => (
            &["/plugins/shell/static/kit/present.js"],
            &["/plugins/shell/static/kit/present.css"],
        ),
    }
}

pub(super) fn entry(files: &[File], entry: Option<&str>) -> Result<String, ToolError> {
    let mut pages: Vec<&str> = files
        .iter()
        .map(|file| file.path.as_str())
        .filter(|path| {
            let lower = path.to_ascii_lowercase();
            lower.ends_with(".html") || lower.ends_with(".htm")
        })
        .collect();
    pages.sort_unstable();
    let listed = if pages.is_empty() {
        "(none)".to_owned()
    } else {
        pages.join(", ")
    };
    if let Some(entry) = entry {
        if !pages.contains(&entry) {
            return Err(ToolError::new(
                INVALID_ARGUMENT,
                format!("entry {entry} is not one of the HTML files pushed: {listed}"),
            ));
        }
        return Ok(entry.to_owned());
    }
    match pages.as_slice() {
        _ if pages.contains(&"index.html") => Ok("index.html".into()),
        [page] => Ok((*page).to_owned()),
        [] => Err(ToolError::new(
            INVALID_ARGUMENT,
            "The report has no HTML file to open",
        )),
        _ => Err(ToolError::new(
            INVALID_ARGUMENT,
            format!(
                "The report has no index.html but {} HTML files ({listed}); name the entry with entry",
                pages.len()
            ),
        )),
    }
}

pub(super) fn check(kind: Kind, page: &str, entry: &str, origin: &str) -> Result<(), ToolError> {
    let loaded = loads(page, entry, origin);
    let feedback = kind == Kind::Presentation && loaded.feedback;
    let (scripts, stylesheets) = components(kind);
    let needs_sdk = kind == Kind::Review || feedback;
    let kit = *scripts.last().expect("every kind has its component");
    let scripts = feedback
        .then_some(SDK)
        .into_iter()
        .chain(scripts.iter().copied());
    let missing: Vec<&str> = scripts
        .filter(|url| !loaded.scripts.iter().any(|loaded| loaded.path == *url))
        .chain(
            stylesheets
                .iter()
                .copied()
                .filter(|url| !loaded.stylesheets.iter().any(|loaded| loaded == url)),
        )
        .collect();
    if missing.is_empty() {
        let position = |url: &str, blocking: bool| {
            loaded
                .scripts
                .iter()
                .position(|script| script.path == url && (script.blocking || !blocking))
        };
        return match (position(SDK, true), position(kit, false)) {
            (Some(sdk), Some(kit)) if sdk < kit => Ok(()),
            _ if !needs_sdk => Ok(()),
            _ => Err(ToolError::new(
                INVALID_ARGUMENT,
                format!(
                    "{} 的入口页 {entry} 要在 {kit} 之前用不带 async、defer 的 <script src> 加载页面接口 {SDK}：组件一开始就要用它",
                    kind.title()
                ),
            )),
        };
    }
    let what = match (kind, feedback) {
        (Kind::Review, _) => "页面接口和评审组件",
        (Kind::Presentation, true) => "页面接口和展示组件（它有意见页）",
        (Kind::Presentation, false) => "展示组件",
    };
    Err(ToolError::new(
        INVALID_ARGUMENT,
        format!(
            "{} 的入口页 {entry} 要加载{what}，缺：{}",
            kind.title(),
            missing.join("、")
        ),
    ))
}

#[derive(Debug, Default, PartialEq)]
struct Loads {
    scripts: Vec<Script>,
    stylesheets: Vec<String>,
    feedback: bool,
}

#[derive(Debug, PartialEq)]
struct Script {
    path: String,
    blocking: bool,
}

const RAW_TEXT: [&str; 8] = [
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes",
];

fn loads(page: &str, entry: &str, origin: &str) -> Loads {
    let base = Url::parse(&format!("{origin}/api/reports/0/versions/0/files/{entry}"))
        .expect("Desk's own address parses");
    let mut found = Loads::default();
    let mut inert = 0usize;
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
            continue;
        }
        if let Some(closing) = rest.strip_prefix("</") {
            let (name, after) = tag_name(closing);
            if matches!(name.as_str(), "template" | "noscript") {
                inert = inert.saturating_sub(1);
            }
            rest = after.find('>').map_or("", |end| &after[end + 1..]);
            continue;
        }
        if !rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            rest = &rest[1..];
            continue;
        }
        let (name, after) = tag_name(&rest[1..]);
        let (attributes, after) = attributes(after);
        rest = after;
        let attribute = |key: &str| {
            attributes
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        if inert == 0 {
            if attribute("data-feedback").is_some() {
                found.feedback = true;
            }
            match (name.as_str(), attribute("src"), attribute("href")) {
                ("script", Some(src), _) => {
                    let kind = attribute("type").unwrap_or("").trim().to_ascii_lowercase();
                    if runs(&kind) && attribute("nomodule").is_none() {
                        let blocking = kind != "module"
                            && attribute("async").is_none()
                            && attribute("defer").is_none();
                        found.scripts.extend(
                            base.same_origin_path(src)
                                .map(|path| Script { path, blocking }),
                        );
                    }
                }
                ("link", _, Some(href)) => {
                    let rel = attribute("rel").unwrap_or("").to_ascii_lowercase();
                    if rel.split_ascii_whitespace().any(|rel| rel == "stylesheet")
                        && attribute("disabled").is_none()
                    {
                        found.stylesheets.extend(base.same_origin_path(href));
                    }
                }
                _ => {}
            }
        }
        if matches!(name.as_str(), "template" | "noscript") {
            inert += 1;
        } else if name == "plaintext" {
            break;
        } else if RAW_TEXT.contains(&name.as_str()) {
            rest = after_end_tag(rest, &name);
        }
    }
    found
}

fn runs(kind: &str) -> bool {
    if kind.is_empty() || kind == "module" {
        return true;
    }
    let Some((family, language)) = kind.split_once('/') else {
        return false;
    };
    let language = language.strip_prefix("x-").unwrap_or(language);
    matches!(family, "text" | "application") && matches!(language, "javascript" | "ecmascript")
}

fn tag_name(text: &str) -> (String, &str) {
    let end = text
        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .unwrap_or(text.len());
    (text[..end].to_ascii_lowercase(), &text[end..])
}

fn attributes(mut text: &str) -> (Vec<(String, String)>, &str) {
    let mut found: Vec<(String, String)> = Vec::new();
    loop {
        text = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if let Some(after) = text.strip_prefix('>') {
            return (found, after);
        }
        if text.is_empty() {
            return (found, text);
        }
        let end = text
            .char_indices()
            .skip(1)
            .find(|&(_, c)| c.is_ascii_whitespace() || matches!(c, '/' | '>' | '='))
            .map_or(text.len(), |(end, _)| end);
        let name = text[..end].to_ascii_lowercase();
        text = text[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
        let mut value = String::new();
        if let Some(after) = text.strip_prefix('=') {
            text = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let (raw, after) = match text.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let inner = &text[1..];
                    match inner.find(quote) {
                        Some(end) => (&inner[..end], &inner[end + 1..]),
                        None => (inner, ""),
                    }
                }
                _ => {
                    let end = text
                        .find(|c: char| c.is_ascii_whitespace() || c == '>')
                        .unwrap_or(text.len());
                    (&text[..end], &text[end..])
                }
            };
            value = decode(raw);
            text = after;
        }
        if !found.iter().any(|(known, _)| *known == name) {
            found.push((name, value));
        }
    }
}

fn after_end_tag<'a>(text: &'a str, name: &str) -> &'a str {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("</") {
        let start = from + at + 2;
        if lower[start..].starts_with(name)
            && lower[start + name.len()..]
                .starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        {
            return text[start..]
                .find('>')
                .map_or("", |end| &text[start + end + 1..]);
        }
        from = start;
    }
    ""
}

fn decode(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|&end| end <= 10);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            let code = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "sol" => Some('/'),
                "colon" => Some(':'),
                "period" => Some('.'),
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)
                }
            }?;
            Some((code, end))
        });
        match decoded {
            Some((code, end)) => {
                text.push(code);
                rest = &rest[end + 1..];
            }
            None => {
                text.push('&');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    text
}

struct Url {
    host: String,
    port: u16,
    path: String,
}

impl Url {
    fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("http://")?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, port) = authority(&rest[..end])?;
        let path = rest[end..]
            .split(['?', '#'])
            .next()
            .filter(|path| !path.is_empty())
            .unwrap_or("/");
        Some(Self {
            host,
            port,
            path: normalize(path),
        })
    }

    fn same_origin_path(&self, reference: &str) -> Option<String> {
        let reference: String = reference
            .trim_matches(|c: char| c <= ' ')
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
            .map(|c| if c == '\\' { '/' } else { c })
            .collect();
        let scheme_end = reference.find(':').filter(|&end| {
            reference[..end].starts_with(|c: char| c.is_ascii_alphabetic())
                && reference[..end]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        });
        let relative = match scheme_end {
            Some(end) if reference[..end].eq_ignore_ascii_case("http") => {
                let rest = &reference[end + 1..];
                if rest.starts_with("//") {
                    let resolved = Self::parse(&format!("http:{rest}"))?;
                    return (resolved.host == self.host && resolved.port == self.port)
                        .then_some(resolved.path);
                }
                rest.to_owned()
            }
            Some(_) => return None,
            None => reference,
        };
        if relative.starts_with("//") {
            return self.same_origin_path(&format!("http:{relative}"));
        }
        let path = relative.split(['?', '#']).next().unwrap_or("");
        Some(if path.starts_with('/') {
            normalize(path)
        } else if path.is_empty() {
            self.path.clone()
        } else {
            let directory = &self.path[..=self.path.rfind('/').expect("a path starts with /")];
            normalize(&format!("{directory}{path}"))
        })
    }
}

fn authority(authority: &str) -> Option<(String, u16)> {
    let authority = authority.rsplit('@').next()?;
    let (host, port) = match authority.rfind(':') {
        Some(at) if !authority[at..].contains(']') => (&authority[..at], &authority[at + 1..]),
        _ => (authority, ""),
    };
    let port = if port.is_empty() {
        80
    } else {
        port.parse().ok()?
    };
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

fn normalize(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    for (index, segment) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let lower = segment.to_ascii_lowercase();
        match lower.as_str() {
            "." | "%2e" => {
                if last {
                    segments.push("");
                }
            }
            ".." | ".%2e" | "%2e." | "%2e%2e" => {
                segments.pop();
                if last {
                    segments.push("");
                }
            }
            _ => segments.push(segment),
        }
    }
    format!("/{}", segments.join("/"))
}

pub(super) fn path_url(path: &str) -> String {
    use std::fmt::Write as _;
    let mut url = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()/".contains(&byte) {
            url.push(byte as char);
        } else {
            write!(url, "%{byte:02X}").expect("writing to a String");
        }
    }
    url
}
