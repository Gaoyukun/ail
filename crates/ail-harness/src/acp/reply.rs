use ail_proto::fam::session::{ChatBlock, ChatBlockKind};
use serde_json::{Value, json};

const REPORT_FENCE: &str = "```ail-report";
const FENCE: &str = "```";
const MAX_TRAILING_SIGNOFF_CHARS: usize = 240;

pub(super) struct Reply {
    pub(super) blocks: Vec<ChatBlock>,
    pub(super) report: Option<Value>,
    pub(super) fence: Option<Result<String, String>>,
}

struct FenceSlice<'a> {
    open: usize,
    close_end: usize,
    fence_text: &'a str,
    inner: &'a str,
    after: &'a str,
}

fn find_report_fence(raw: &str) -> Option<FenceSlice<'_>> {
    let trimmed = raw.trim_end();
    let open = trimmed.rfind(REPORT_FENCE)?;
    if open > 0 && !trimmed[..open].ends_with('\n') {
        return None;
    }
    let after_tag = &trimmed[open + REPORT_FENCE.len()..];
    let (nl_len, body_and_rest) = if let Some(rest) = after_tag.strip_prefix("\r\n") {
        (2, rest)
    } else if let Some(rest) = after_tag.strip_prefix('\n') {
        (1, rest)
    } else {
        return None;
    };
    let inner_offset = open + REPORT_FENCE.len() + nl_len;

    if let Some(inner) = body_and_rest.strip_suffix(FENCE) {
        if !inner.lines().any(|line| line.trim_start().starts_with(FENCE)) {
            return Some(FenceSlice {
                open,
                close_end: trimmed.len(),
                fence_text: &trimmed[open..],
                inner,
                after: "",
            });
        }
    }

    // Tolerate short non-fence trailing sign-off prose after a valid JSON-object ail-report fence.
    let mut cursor = 0usize;
    for line in body_and_rest.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped.trim() == FENCE {
            let inner = &body_and_rest[..cursor];
            if inner.lines().any(|l| l.trim_start().starts_with(FENCE)) {
                return None;
            }
            let close_end = inner_offset + cursor + stripped.len();
            let after = trimmed[close_end..].trim();
            if !after.contains(FENCE)
                && after.chars().count() <= MAX_TRAILING_SIGNOFF_CHARS
                && serde_json::from_str::<Value>(inner).is_ok_and(|v| v.is_object())
            {
                return Some(FenceSlice {
                    open,
                    close_end,
                    fence_text: &trimmed[open..close_end],
                    inner,
                    after,
                });
            }
            return None;
        }
        cursor += line.len();
    }
    None
}

pub(super) fn has_valid_report(raw: &str) -> bool {
    find_report_fence(raw)
        .and_then(|slice| serde_json::from_str::<Value>(slice.inner).ok())
        .and_then(|val| val.as_object().cloned())
        .is_some_and(|obj| obj.get("state").and_then(Value::as_str).is_some())
}

fn state_of(report: &Value) -> String {
    match report.get("state") {
        Some(Value::String(state)) => state.clone(),
        Some(other) => other.to_string(),
        None => "(no state)".to_string(),
    }
}

pub(super) fn split(raw: &str, summary: fn(&str) -> String) -> Reply {
    let (body, fence) = match find_report_fence(raw) {
        Some(slice) => {
            let head = raw[..slice.open].trim_end();
            let combined = match (head.is_empty(), slice.after.is_empty()) {
                (_, true) => head.to_string(),
                (true, false) => slice.after.to_string(),
                (false, false) => format!("{head}\n\n{}", slice.after),
            };
            let _ = slice.close_end;
            (combined, Some((slice.fence_text, slice.inner)))
        }
        None => (raw.to_string(), None),
    };
    let mut blocks = Vec::new();
    if !body.trim().is_empty() {
        blocks.push(ChatBlock {
            kind: ChatBlockKind::AssistantMessage,
            summary: summary(&body),
            content: json!({ "text": body }),
        });
    }
    let Some((text, inner)) = fence else {
        return Reply {
            blocks,
            report: None,
            fence: None,
        };
    };
    let parsed = match serde_json::from_str::<Value>(inner) {
        Ok(report @ Value::Object(_)) => Ok(report),
        Ok(other) => Err(format!("the ail-report block holds {other}, not a JSON object")),
        Err(e) => Err(format!("the ail-report block is not JSON: {e}")),
    };
    let label = match &parsed {
        Ok(report) => state_of(report),
        Err(_) => "invalid".to_string(),
    };
    blocks.push(ChatBlock {
        kind: ChatBlockKind::SystemInfo,
        summary: format!("ail-report: {label}"),
        content: json!({ "text": text }),
    });
    match parsed {
        Ok(report) => Reply {
            blocks,
            report: Some(report),
            fence: Some(Ok(label)),
        },
        Err(error) => Reply {
            blocks,
            report: None,
            fence: Some(Err(error)),
        },
    }
}
