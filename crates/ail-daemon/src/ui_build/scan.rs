use std::collections::BTreeMap;

const EXTERNAL: [&str; 5] = ["react", "react/jsx-runtime", "react-dom", "react-dom/client", "@ail/ui-sdk"];
const REACT_RUNTIME: [&str; 9] = [
    "__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE",
    "__DOM_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE",
    "__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED",
    "react.production",
    "react.development",
    "react-dom.production",
    "react-dom.development",
    "react-dom-client.production",
    "react-dom-client.development",
];
const SDK_RUNTIME: &str = "__AIL_UI_SDK_RUNTIME__";
const REGEX_AFTER: [&str; 13] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
];

pub fn check_built(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let mut hits = Vec::new();
    for (path, bytes) in files.iter().filter(|(path, _)| path.ends_with(".js") || path.ends_with(".mjs")) {
        let text = String::from_utf8_lossy(bytes);
        for mark in REACT_RUNTIME {
            if text.contains(mark) {
                hits.push(format!("{path} carries the React runtime ({mark})"));
            }
        }
        if text.contains(SDK_RUNTIME) {
            hits.push(format!("{path} carries the @ail/ui-sdk runtime ({SDK_RUNTIME})"));
        }
        for specifier in imports(&text) {
            if !(specifier.starts_with("./") || specifier.starts_with("../") || EXTERNAL.contains(&specifier.as_str())) {
                hits.push(format!("{path} imports {specifier:?}"));
            }
        }
    }
    if hits.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{}; a built UI plugin imports only relative paths and {} from the shell",
        hits.join("; "),
        EXTERNAL.join(", ")
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    Import,
    ImportCall,
    From,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    Operator,
    Operand,
    Dot,
}

fn imports(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut braces: Vec<bool> = Vec::new();
    let mut pending = Pending::None;
    let mut last = Last::Operator;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && next == Some(b'/') {
            i = bytes[i..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |p| i + p);
        } else if c == b'/' && next == Some(b'*') {
            i = source[i + 2..].find("*/").map_or(bytes.len(), |p| i + 2 + p + 2);
        } else if c == b'"' || c == b'\'' {
            let (content_end, end) = string_end(bytes, i);
            if matches!(pending, Pending::Import | Pending::ImportCall | Pending::From) {
                found.push(source[i + 1..content_end].to_string());
            }
            pending = Pending::None;
            last = Last::Operand;
            i = end;
        } else if c == b'`' {
            i = template_end(bytes, i + 1, &mut braces);
            pending = Pending::None;
            last = Last::Operand;
        } else if c == b'}' && braces.last() == Some(&true) {
            braces.pop();
            i = template_end(bytes, i + 1, &mut braces);
            pending = Pending::None;
            last = Last::Operand;
        } else if c == b'/' && last == Last::Operator {
            let end = regex_end(bytes, i);
            pending = Pending::None;
            last = if end == i + 1 { Last::Operator } else { Last::Operand };
            i = end;
        } else if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$') || bytes[i] >= 0x80) {
                i += 1;
            }
            let word = &source[start..i];
            pending = match (last, word) {
                (Last::Dot, _) => Pending::None,
                (_, "import") => Pending::Import,
                (_, "from") => Pending::From,
                _ => Pending::None,
            };
            last = if last != Last::Dot && REGEX_AFTER.contains(&word) {
                Last::Operator
            } else {
                Last::Operand
            };
        } else if c.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_')) {
                i += 1;
            }
            pending = Pending::None;
            last = Last::Operand;
        } else {
            pending = if c == b'(' && pending == Pending::Import {
                Pending::ImportCall
            } else {
                Pending::None
            };
            match c {
                b'{' => braces.push(false),
                b'}' => {
                    braces.pop();
                }
                _ => {}
            }
            last = match c {
                b'.' => Last::Dot,
                b')' | b']' => Last::Operand,
                _ => Last::Operator,
            };
            i += 1;
        }
    }
    found
}

fn string_end(bytes: &[u8], start: usize) -> (usize, usize) {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' => return (i, i),
            b if b == quote => return (i, i + 1),
            _ => i += 1,
        }
    }
    (bytes.len(), bytes.len())
}

fn template_end(bytes: &[u8], from: usize, braces: &mut Vec<bool>) -> usize {
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                braces.push(true);
                return i + 2;
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn regex_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' => return start + 1,
            b'[' => {
                class = true;
                i += 1;
            }
            b']' => {
                class = false;
                i += 1;
            }
            b'/' if !class => {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                    i += 1;
                }
                return i;
            }
            _ => i += 1,
        }
    }
    start + 1
}
