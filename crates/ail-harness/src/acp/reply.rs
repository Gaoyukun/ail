use ail_proto::fam::session::{ChatBlock, ChatBlockKind};
use serde_json::{Value, json};

const REPORT_FENCE: &str = "```ail-report";
const FENCE: &str = "```";

pub(super) struct Reply {
    pub(super) blocks: Vec<ChatBlock>,
    pub(super) report: Option<Value>,
    pub(super) fence: Option<Result<String, String>>,
}

fn trailing_fence(raw: &str) -> Option<(usize, &str)> {
    let trimmed = raw.trim_end();
    let open = trimmed.rfind(REPORT_FENCE)?;
    if open > 0 && !trimmed[..open].ends_with('\n') {
        return None;
    }
    let inner = trimmed[open + REPORT_FENCE.len()..].strip_suffix(FENCE)?;
    let inner = inner.strip_prefix("\r\n").or_else(|| inner.strip_prefix('\n'))?;
    if inner.lines().any(|line| line.trim_start().starts_with(FENCE)) {
        return None;
    }
    Some((open, inner))
}

fn state_of(report: &Value) -> String {
    match report.get("state") {
        Some(Value::String(state)) => state.clone(),
        Some(other) => other.to_string(),
        None => "(no state)".to_string(),
    }
}

pub(super) fn split(raw: &str, summary: fn(&str) -> String) -> Reply {
    let (body, fence) = match trailing_fence(raw) {
        Some((open, inner)) => (raw[..open].trim_end(), Some((raw[open..].trim_end(), inner))),
        None => (raw, None),
    };
    let mut blocks = Vec::new();
    if !body.trim().is_empty() {
        blocks.push(ChatBlock {
            kind: ChatBlockKind::AssistantMessage,
            summary: summary(body),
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
