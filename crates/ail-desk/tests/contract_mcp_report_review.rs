mod support;

use std::collections::BTreeSet;

use ail_desk::{DeskHandle, Plane};
use ail_testkit::{Scratch, http_get, temp_dir};
use ail_tools::{MachineDir, MachineSet, ToolCtx, ToolError};
use serde_json::{Value, json};

use support::{config, data_dir, four_planes_toml, seed_session, start};

const SESSION: &str = "s_mcp_review";

fn ctx() -> ToolCtx {
    let home = MachineDir {
        name: "c1".to_string(),
        cwd: ".".to_string(),
    };
    ToolCtx {
        session_id: SESSION.to_string(),
        machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
        permissions: BTreeSet::from(["report_review".to_string()]),
    }
}

async fn ask(handle: &DeskHandle, question: Value) -> Result<Value, ToolError> {
    let args = json!({ "question": question }).as_object().expect("object").clone();
    let out = handle.call_tool(&ctx(), "report_review", args).await?;
    let out = serde_json::to_value(out).expect("tool output is JSON");
    Ok(serde_json::from_str(out["content"][0]["text"].as_str().expect("text content")).expect("the tool answers JSON"))
}

fn valid() -> Value {
    json!({
        "title": "导出格式", "ask": "要你定导出用哪种格式；定下后我实现导出。", "question": "导出用哪种格式？",
        "options": [{"name": "CSV", "effect": "Excel 直接打开"}, {"name": "JSON", "effect": "保留嵌套"}],
        "recommend": "CSV", "reason": "使用方都用 Excel。",
        "fields": [{"name": "文件名前缀", "example": "例如 export_"}, {"name": "备注", "example": ""}],
        "evidence": ["近 30 天 41 次导出"],
    })
}

fn with(changes: Value) -> Value {
    let mut question = valid();
    for (key, value) in changes.as_object().expect("changes are an object") {
        if value.is_null() {
            question.as_object_mut().expect("object").remove(key);
        } else {
            question[key] = value.clone();
        }
    }
    question
}

async fn desk(instance: &str) -> (Scratch, DeskHandle) {
    let root = temp_dir();
    let toml = four_planes_toml(&[]);
    start(config(root.path(), instance, &toml)).await.shutdown().await.expect("shutdown");
    seed_session(&data_dir(root.path()), SESSION);
    let handle = start(config(root.path(), instance, &toml)).await;
    (root, handle)
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_report_review_refuses_a_question_breaking_any_rule() {
    let (_root, handle) = desk("dev-mcp-review-rules").await;
    let broken: Vec<(&str, Value, &str)> = vec![
        ("an unknown key", with(json!({"thread": "x"})), "unknown keys thread"),
        ("a missing key", json!({"title": "t", "ask": "a"}), "missing question"),
        ("an empty title", with(json!({"title": " "})), "title must be a nonempty string"),
        ("a title of two lines", with(json!({"title": "a\nb"})), "title must be one line"),
        ("a title over 200 characters", with(json!({"title": "长".repeat(201)})), "title must be at most 200 characters"),
        ("an empty ask", with(json!({"ask": ""})), "ask must be a nonempty string"),
        ("a question of two lines", with(json!({"question": "a\r\nb"})), "question must be one line"),
        ("options not a list", with(json!({"options": {"name": "CSV"}})), "options must be a list"),
        ("an option without its effect", with(json!({"options": [{"name": "CSV"}]})), "options[1]: missing effect"),
        (
            "an option with another key",
            with(json!({"options": [{"name": "CSV", "effect": "e", "value": "csv"}]})),
            "options[1]: unknown keys value",
        ),
        (
            "an option name of two lines",
            with(json!({"recommend": null, "reason": null, "options": [{"name": "a\nb", "effect": "e"}]})),
            "options[1].name must be one line",
        ),
        (
            "two options of one name",
            with(json!({"options": [{"name": "CSV", "effect": "a"}, {"name": "CSV", "effect": "b"}]})),
            r#"options[2].name: duplicate name "CSV""#,
        ),
        ("an empty effect", with(json!({"options": [{"name": "CSV", "effect": ""}]})), "options[1].effect must be a nonempty string"),
        ("recommend without reason", with(json!({"reason": null})), "recommend and reason must be given together"),
        ("reason without recommend", with(json!({"recommend": null})), "recommend and reason must be given together"),
        ("a recommend of two lines", with(json!({"recommend": "CSV\n"})), "recommend must be one line"),
        ("a recommend naming no option", with(json!({"recommend": "XML"})), r#"recommend "XML" must name an option"#),
        ("an empty reason", with(json!({"reason": " "})), "reason must be a nonempty string"),
        ("a field without its name", with(json!({"fields": [{"example": "x"}]})), "fields[1]: missing name"),
        ("a field example not text", with(json!({"fields": [{"name": "前缀", "example": 3}]})), "fields[1].example must be a string"),
        ("two fields of one name", with(json!({"fields": [{"name": "前缀"}, {"name": "前缀"}]})), r#"fields[2].name: duplicate name "前缀""#),
        ("evidence not a list", with(json!({"evidence": "41 次"})), "evidence must be a list"),
        ("an empty evidence item", with(json!({"evidence": ["41 次", ""]})), "evidence[2] must be a nonempty string"),
    ];
    for (rule, question, message) in broken {
        let refused = ask(&handle, question).await.err().unwrap_or_else(|| panic!("{rule} was accepted"));
        assert_eq!(refused.code, "INVALID_ARGUMENT", "{rule}");
        assert!(refused.message.starts_with("Question JSON: "), "{rule}: {}", refused.message);
        assert!(refused.message.contains(message), "{rule}: {}", refused.message);
    }
    let refused = ask(&handle, json!([])).await.expect_err("a list is not a question");
    assert_eq!(refused.code, "INVALID_ARGUMENT");
    assert!(refused.message.contains("question must be a JSON object"), "{}", refused.message);
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_report_review_takes_a_full_question_and_an_open_one() {
    let (_root, handle) = desk("dev-mcp-review-open").await;
    let control = handle.addrs(Plane::Control)[0];
    let page = |id: String, version: i64| async move {
        let response = http_get(control, &format!("/api/reports/{id}/versions/{version}/files/index.html")).await;
        assert_eq!(response.status, 200, "{}", response.body);
        response.body
    };

    let full = ask(&handle, valid()).await.expect("a full question");
    let id = full["report_id"].as_str().expect("report_id").to_string();
    let shown = page(id.clone(), 1).await;
    assert!(shown.contains(r#"class="choices""#) && shown.contains("data-answer"), "{shown}");
    assert!(shown.contains("使用方都用 Excel。"), "{shown}");

    let open = ask(&handle, json!({"title": "服务名", "ask": "要你给服务起名。", "question": "服务叫什么？"})).await.expect("an open question");
    assert_eq!((&open["report_id"], &open["version"]), (&json!(id), &json!(2)));
    let shown = page(id.clone(), 2).await;
    assert!(shown.contains("服务叫什么？"), "{shown}");
    assert!(!shown.contains(r#"class="choices""#), "{shown}");
    assert!(!shown.contains("data-answer"), "{shown}");
    let detail = http_get(control, &format!("/api/reports/{id}")).await.json();
    assert_eq!(detail["versions"][0]["title"], json!("导出格式"));
    assert_eq!(detail["versions"][1]["title"], json!("服务名"));
    handle.shutdown().await.expect("shutdown");
}
