use std::fmt;

use ail_proto::PROTO_DECODE_ERROR;
use ail_proto::fam::tool::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const ELIDED: &str = " … ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOutput {
    pub content: Vec<ContentBlock>,
}

impl ToolOutput {
    pub fn text(text: impl Into<String>) -> ToolOutput {
        ToolOutput {
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub code: String,
    pub message: String,
}

impl ToolError {
    pub fn new(code: &str, message: impl Into<String>) -> ToolError {
        ToolError {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn bounded(mut self, max_bytes: usize) -> ToolError {
        let room = max_bytes - self.code.len() - 2;
        if self.message.len() <= room {
            return self;
        }
        let keep = room - ELIDED.len();
        let mut head = keep / 4;
        while !self.message.is_char_boundary(head) {
            head -= 1;
        }
        let mut tail = self.message.len() - (keep - head);
        while !self.message.is_char_boundary(tail) {
            tail += 1;
        }
        self.message = format!("{}{ELIDED}{}", &self.message[..head], &self.message[tail..]);
        self
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ToolError {}

pub fn tool_result(outcome: Result<ToolOutput, ToolError>) -> ToolResult {
    match outcome {
        Ok(output) => ToolResult {
            content: output
                .content
                .into_iter()
                .map(|block| serde_json::to_value(block).expect("a content block encodes"))
                .collect(),
            is_error: false,
        },
        Err(err) => ToolResult {
            content: vec![json!({ "type": "text", "text": err.to_string() })],
            is_error: true,
        },
    }
}

pub fn tool_outcome(result: ToolResult, tool: &str, from: &str) -> Result<ToolOutput, ToolError> {
    let content: Vec<ContentBlock> = serde_json::from_value(Value::Array(result.content)).map_err(|e| {
        ToolError::new(
            PROTO_DECODE_ERROR,
            format!("{from} answered {tool} with unreadable content: {e}"),
        )
    })?;
    if !result.is_error {
        return Ok(ToolOutput { content });
    }
    let text = match content.as_slice() {
        [ContentBlock::Text { text }] => text,
        other => {
            return Err(ToolError::new(
                PROTO_DECODE_ERROR,
                format!("{from} failed {tool} without one text block: {other:?}"),
            ));
        }
    };
    let (code, message) = text.split_once(": ").ok_or_else(|| {
        ToolError::new(
            PROTO_DECODE_ERROR,
            format!("{from} failed {tool} without an error code: {text}"),
        )
    })?;
    Err(ToolError::new(code, message))
}
