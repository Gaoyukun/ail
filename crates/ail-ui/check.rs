pub const INDEX: &str = "index.html";
const SDK: &str = "static/sdk.js";
const ASSETS: &str = "assets/";
const BARE_NAMES: [&str; 5] = ["react", "react/jsx-runtime", "react-dom", "react-dom/client", "@ail/ui-sdk"];

struct Tag<'a> {
    at: usize,
    name: String,
    closing: bool,
    attrs: Vec<(String, String)>,
    body: &'a str,
}

impl Tag<'_> {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    fn opens(&self, name: &str) -> bool {
        !self.closing && self.name == name
    }

    fn script_of_type(&self, kind: &str) -> bool {
        self.opens("script") && self.attr("type").is_some_and(|value| value.trim().eq_ignore_ascii_case(kind))
    }

    fn modulepreload(&self) -> bool {
        self.opens("link")
            && self
                .attr("rel")
                .is_some_and(|rel| rel.split_ascii_whitespace().any(|token| token.eq_ignore_ascii_case("modulepreload")))
    }
}

pub fn check_shell(paths: &[&str], index: Option<&[u8]>) -> Result<(), String> {
    let index = index.ok_or_else(|| format!("it has no {INDEX}"))?;
    if !paths.contains(&SDK) {
        return Err(format!("it has no {SDK}"));
    }
    if !paths
        .iter()
        .any(|path| path.strip_prefix(ASSETS).is_some_and(|name| !name.contains('/') && name.ends_with(".js")))
    {
        return Err(format!("it has no {ASSETS}*.js"));
    }
    let html = std::str::from_utf8(index).map_err(|e| format!("{INDEX} is not UTF-8: {e}"))?;
    check_import_map(html).map_err(|e| format!("{INDEX}: {e}"))
}

fn check_import_map(html: &str) -> Result<(), String> {
    let text = strip_comments(html)?;
    let tags = tags(&text);
    let maps: Vec<&Tag<'_>> = tags.iter().filter(|tag| tag.script_of_type("importmap")).collect();
    let map = match maps.as_slice() {
        [] => return Err("it has no <script type=\"importmap\">".to_string()),
        [map] => *map,
        _ => {
            return Err(format!(
                "it has {} <script type=\"importmap\"> elements; exactly one is allowed",
                maps.len()
            ));
        }
    };
    if map.attr("src").is_some() {
        return Err("its <script type=\"importmap\"> has a src attribute; the import map is written inline".to_string());
    }
    if map.body.trim().is_empty() {
        return Err("its <script type=\"importmap\"> is empty".to_string());
    }
    let head = tags.iter().find(|tag| tag.opens("head")).ok_or("it has no <head>")?;
    let head_end = tags
        .iter()
        .find(|tag| tag.closing && tag.name == "head")
        .ok_or("it has no </head>")?;
    if !(head.at < map.at && map.at < head_end.at) {
        return Err("its <script type=\"importmap\"> is not inside <head>".to_string());
    }
    if let Some(early) = tags
        .iter()
        .take_while(|tag| tag.at < map.at)
        .find(|tag| tag.script_of_type("module") || tag.modulepreload())
    {
        let what = if early.modulepreload() {
            "<link rel=\"modulepreload\">"
        } else {
            "<script type=\"module\">"
        };
        return Err(format!(
            "a {what} comes before the <script type=\"importmap\">; the import map precedes every module script and modulepreload link"
        ));
    }
    let missing: Vec<&str> = BARE_NAMES
        .into_iter()
        .filter(|name| !map.body.contains(&format!("\"{name}\"")))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "its import map does not map {}; it maps all of {}",
            missing.join(", "),
            BARE_NAMES.join(", ")
        ));
    }
    Ok(())
}

fn strip_comments(html: &str) -> Result<String, String> {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        text.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        let end = after.find("-->").ok_or("an HTML comment <!-- is never closed")?;
        rest = &after[end + 3..];
    }
    text.push_str(rest);
    Ok(text)
}

fn tags(text: &str) -> Vec<Tag<'_>> {
    let lower = text.to_ascii_lowercase();
    let mut tags = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].find('<') {
        let start = at + offset;
        let closing = text[start + 1..].starts_with('/');
        let name_at = start + 1 + usize::from(closing);
        let name: String = lower[name_at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            at = start + 1;
            continue;
        }
        let (attrs, end) = attributes(text, name_at + name.len());
        let mut tag = Tag {
            at: start,
            name,
            closing,
            attrs,
            body: "",
        };
        at = end;
        if !closing && matches!(tag.name.as_str(), "script" | "style") {
            let close = format!("</{}", tag.name);
            let body_end = lower[end..].find(&close).map_or(text.len(), |i| end + i);
            tag.body = &text[end..body_end];
            at = body_end;
        }
        tags.push(tag);
    }
    tags
}

fn attributes(text: &str, from: usize) -> (Vec<(String, String)>, usize) {
    let bytes = text.as_bytes();
    let mut attrs = Vec::new();
    let mut i = from;
    loop {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            return (attrs, i);
        }
        if bytes[i] == b'>' {
            return (attrs, i + 1);
        }
        let name_at = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let name = text[name_at..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
                let quote = bytes[i];
                let value_at = i + 1;
                let end = bytes[value_at..]
                    .iter()
                    .position(|b| *b == quote)
                    .map_or(bytes.len(), |p| value_at + p);
                value = text[value_at..end].to_string();
                i = (end + 1).min(bytes.len());
            } else {
                let value_at = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = text[value_at..i].to_string();
            }
        }
        attrs.push((name, value));
    }
}
