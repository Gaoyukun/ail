use ail_tools::ToolError;
use serde_json::{Map, Value};

use super::INVALID_ARGUMENT;

pub(super) struct Question {
    pub(super) title: String,
    ask: String,
    question: String,
    options: Vec<(String, String)>,
    recommend: Option<(String, String)>,
    fields: Vec<(String, String)>,
    evidence: Vec<String>,
}

fn bad(message: impl std::fmt::Display) -> ToolError {
    ToolError::new(INVALID_ARGUMENT, format!("Question JSON: {message}"))
}

fn shape<'a>(
    value: &'a Value,
    at: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a Map<String, Value>, ToolError> {
    let Value::Object(record) = value else {
        return Err(bad(format_args!("{at} must be an object")));
    };
    let unknown: Vec<&str> = record
        .keys()
        .map(String::as_str)
        .filter(|key| !required.contains(key) && !optional.contains(key))
        .collect();
    if !unknown.is_empty() {
        let expected: Vec<&str> = required.iter().chain(optional).copied().collect();
        return Err(bad(format_args!(
            "{at}: unknown keys {}; expected {}",
            unknown.join(", "),
            expected.join(", ")
        )));
    }
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|key| !record.contains_key(*key))
        .collect();
    if !missing.is_empty() {
        return Err(bad(format_args!("{at}: missing {}", missing.join(", "))));
    }
    Ok(record)
}

fn text(value: &Value, at: &str, one_line: bool, empty: bool) -> Result<String, ToolError> {
    let text = match value {
        Value::String(text) if empty || !text.trim().is_empty() => text,
        _ => {
            let what = if empty { "a" } else { "a nonempty" };
            return Err(bad(format_args!("{at} must be {what} string")));
        }
    };
    if one_line && text.contains(['\r', '\n']) {
        return Err(bad(format_args!("{at} must be one line")));
    }
    Ok(text.clone())
}

fn list<'a>(value: &'a Value, at: &str) -> Result<&'a [Value], ToolError> {
    match value {
        Value::Array(items) => Ok(items),
        _ => Err(bad(format_args!("{at} must be a list"))),
    }
}

fn named(
    value: &Value,
    at: &str,
    second: &str,
    optional: bool,
) -> Result<Vec<(String, String)>, ToolError> {
    let mut items: Vec<(String, String)> = Vec::new();
    for (index, item) in list(value, at)?.iter().enumerate() {
        let here = format!("{at}[{}]", index + 1);
        let (required, others): (&[&str], &[&str]) = if optional {
            (&["name"], &[second])
        } else {
            (&["name", second], &[])
        };
        let record = shape(item, &here, required, others)?;
        let name = text(&record["name"], &format!("{here}.name"), true, false)?;
        let other = match record.get(second) {
            Some(value) => text(value, &format!("{here}.{second}"), false, optional)?,
            None => String::new(),
        };
        if items.iter().any(|(known, _)| *known == name) {
            return Err(bad(format_args!(
                "{here}.name: duplicate name {}",
                Value::String(name)
            )));
        }
        items.push((name, other));
    }
    Ok(items)
}

pub(super) fn read(source: &str) -> Result<Question, ToolError> {
    let value: Value = serde_json::from_str(source)
        .map_err(|error| bad(format_args!("cannot parse it: {error}")))?;
    let question = shape(
        &value,
        "the question",
        &["title", "ask", "question"],
        &["options", "recommend", "reason", "fields", "evidence"],
    )?;
    let title = text(&question["title"], "title", true, false)?;
    if title.trim().chars().count() > 200 {
        return Err(bad("title must be at most 200 characters"));
    }
    let ask = text(&question["ask"], "ask", false, false)?;
    let asked = text(&question["question"], "question", true, false)?;
    let options = match question.get("options") {
        Some(options) => named(options, "options", "effect", false)?,
        None => Vec::new(),
    };
    let fields = match question.get("fields") {
        Some(fields) => named(fields, "fields", "example", true)?,
        None => Vec::new(),
    };
    let recommend = match (question.get("recommend"), question.get("reason")) {
        (None, None) => None,
        (Some(recommend), Some(reason)) => {
            let recommend = text(recommend, "recommend", true, false)?;
            let reason = text(reason, "reason", false, false)?;
            if !options.iter().any(|(name, _)| *name == recommend) {
                return Err(bad(format_args!(
                    "recommend {} must name an option",
                    Value::String(recommend)
                )));
            }
            Some((recommend, reason))
        }
        _ => return Err(bad("recommend and reason must be given together")),
    };
    let evidence = match question.get("evidence") {
        Some(evidence) => list(evidence, "evidence")?
            .iter()
            .enumerate()
            .map(|(index, item)| text(item, &format!("evidence[{}]", index + 1), false, false))
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    Ok(Question {
        title,
        ask,
        question: asked,
        options,
        recommend,
        fields,
        evidence,
    })
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            c => escaped.push(c),
        }
    }
    escaped
}

pub(super) fn page(question: &Question) -> String {
    let title = escape(&question.title);
    let mut page = vec![
        "<!doctype html>".to_owned(),
        r#"<html lang="zh-CN">"#.into(),
        "<head>".into(),
        r#"<meta charset="utf-8">"#.into(),
        r#"<meta name="viewport" content="width=device-width, initial-scale=1">"#.into(),
        format!("<title>{title}</title>"),
        r#"<link rel="stylesheet" href="/plugins/shell/static/kit/review.css">"#.into(),
        "<style>".into(),
        ".review { overflow-wrap: anywhere; }".into(),
        ".review-ask, .ask-evidence, .ask-reason, .choices small { white-space: pre-line; }".into(),
        ".ask-evidence { padding-left: 1.4em; color: var(--desk-ink-soft); }".into(),
        ".ask-field { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 16px; margin-top: 16px; }".into(),
        ".ask-field input { flex: 1; min-width: 0; }".into(),
        "</style>".into(),
        "</head>".into(),
        "<body>".into(),
        r#"<main class="review">"#.into(),
        format!(
            r#"<header class="review-head"><h1>{title}</h1><p class="review-ask">{}</p></header>"#,
            escape(&question.ask)
        ),
        r#"<section class="question" data-id="ask">"#.into(),
        format!("<h2>{}</h2>", escape(&question.question)),
    ];
    if !question.evidence.is_empty() {
        let items: String = question
            .evidence
            .iter()
            .map(|item| format!("<li>{}</li>", escape(item)))
            .collect();
        page.push(format!(r#"<ul class="ask-evidence">{items}</ul>"#));
    }
    if let Some((recommend, reason)) = &question.recommend {
        page.push(format!(
            r#"<p class="ask-reason">推荐「{}」：{}</p>"#,
            escape(recommend),
            escape(reason)
        ));
    }
    if !question.options.is_empty() {
        page.push(r#"<div class="choices">"#.into());
        for (index, (name, effect)) in question.options.iter().enumerate() {
            let recommended = if question
                .recommend
                .as_ref()
                .is_some_and(|(recommend, _)| recommend == name)
            {
                " data-recommended"
            } else {
                ""
            };
            page.push(format!(
                r#"<label data-value="o{}"{recommended}>{}<small>{}</small></label>"#,
                index + 1,
                escape(name),
                escape(effect)
            ));
        }
        page.push("</div>".into());
    }
    for (name, example) in &question.fields {
        page.push(format!(
            r#"<label class="ask-field">{}<input data-answer="{}" placeholder="{}" autocomplete="off"></label>"#,
            escape(name),
            escape(name),
            escape(example)
        ));
    }
    page.extend(
        [
            "</section>",
            "</main>",
            r#"<script src="/plugins/shell/static/sdk.js"></script>"#,
            r#"<script src="/plugins/shell/static/kit/review.js"></script>"#,
            "</body>",
            "</html>",
            "",
        ]
        .map(String::from),
    );
    page.join("\n")
}
