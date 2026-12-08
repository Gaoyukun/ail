mod support;

use std::fs;
use std::path::{Path, PathBuf};

use ail_testkit::{http_get, temp_dir};
use serde_json::{Value, json};

use support::world::{World, result_text};

const PERMISSIONS: &[&str] = &["report_review", "report_present"];
const SDK: &str = r#"<script src="/plugins/shell/static/sdk.js"></script>"#;
const REVIEW_CSS: &str = r#"<link rel="stylesheet" href="/plugins/shell/static/kit/review.css">"#;
const REVIEW_KIT: &str = r#"<script src="/plugins/shell/static/kit/review.js"></script>"#;
const PRESENT_CSS: &str = r#"<link rel="stylesheet" href="/plugins/shell/static/kit/present.css">"#;
const PRESENT_KIT: &str = r#"<script src="/plugins/shell/static/kit/present.js"></script>"#;

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a file has a parent")).expect("create the parent directory");
    fs::write(path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

async fn session_cwd(world: &World, session: &str) -> PathBuf {
    let (status, detail) = world.get(&format!("/api/sessions/{session}")).await;
    assert_eq!(status, 200, "{detail}");
    PathBuf::from(detail["cwd"].as_str().expect("a session cwd"))
}

async fn pushed(world: &World, session: &str, tool: &str, args: Value) -> Value {
    let result = world.call(session, tool, args.clone()).await;
    assert_eq!(result["isError"], json!(false), "{tool} {args}: {result}");
    serde_json::from_str(result_text(&result)).expect("the tool answers JSON")
}

async fn refused(world: &World, session: &str, tool: &str, args: Value) -> String {
    let result = world.call(session, tool, args.clone()).await;
    assert_eq!(result["isError"], json!(true), "{tool} {args}: {result}");
    let text = result_text(&result);
    text.strip_prefix("INVALID_ARGUMENT: ")
        .unwrap_or_else(|| panic!("{tool} {args}: {text}"))
        .to_string()
}

fn staged(desk: &Path) -> Vec<String> {
    let reports = desk.join("reports");
    if !reports.exists() {
        return Vec::new();
    }
    fs::read_dir(&reports)
        .unwrap_or_else(|e| panic!("read {}: {e}", reports.display()))
        .map(|entry| entry.expect("a directory entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".staging-"))
        .collect()
}

async fn served(world: &World, report_id: &str, version: i64, file: &str) -> String {
    let path = format!("/api/reports/{report_id}/versions/{version}/files/{file}");
    let response = http_get(world.control(), &path).await;
    assert_eq!(response.status, 200, "{path}: {}", response.body);
    response.body
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_report_present_pulls_a_directory_or_one_page_from_the_session_home() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-mcp-report-pull", &["m1"]).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    put(&cwd.join("deck/index.html"), &format!("{PRESENT_CSS}{PRESENT_KIT}<main>first totals</main>"));
    put(&cwd.join("deck/data/numbers.json"), r#"{"total": 41}"#);
    put(&cwd.join("deck/more/appendix.html"), &format!("{PRESENT_CSS}{PRESENT_KIT}<main>appendix</main>"));
    put(&cwd.join("solo.html"), &format!("{PRESENT_CSS}{PRESENT_KIT}<main>solo</main>"));

    let first = pushed(&world, &session, "report_present", json!({ "path": "deck", "title": "Totals" })).await;
    let report_id = first["report_id"].as_str().expect("report_id").to_string();
    assert_eq!((&first["version"], &first["dedup_hit"]), (&json!(1), &json!(false)));
    assert!(served(&world, &report_id, 1, "index.html").await.contains("first totals"));
    assert_eq!(served(&world, &report_id, 1, "data/numbers.json").await, r#"{"total": 41}"#);
    assert!(served(&world, &report_id, 1, "more/appendix.html").await.contains("appendix"));

    let again = pushed(&world, &session, "report_present", json!({ "path": "deck", "title": "Totals" })).await;
    assert_eq!(again, json!({ "report_id": report_id, "version": 1, "dedup_hit": true }), "the same files push no new version");

    let entry = json!({ "path": "deck", "title": "Totals", "entry": "more/appendix.html" });
    let picked = pushed(&world, &session, "report_present", entry).await;
    assert_eq!((&picked["version"], &picked["dedup_hit"]), (&json!(2), &json!(false)));
    let solo = pushed(&world, &session, "report_present", json!({ "path": "solo.html", "title": "Solo" })).await;
    assert_eq!(solo["version"], json!(3));
    assert!(served(&world, &report_id, 3, "solo.html").await.contains("solo"));

    let (status, detail) = world.get(&format!("/api/reports/{report_id}")).await;
    assert_eq!(status, 200, "{detail}");
    let entries: Vec<&Value> = detail["versions"].as_array().expect("versions").iter().map(|version| &version["entry"]).collect();
    assert_eq!(entries, [&json!("index.html"), &json!("more/appendix.html"), &json!("solo.html")]);

    let missing = json!({ "path": "deck", "title": "Totals", "entry": "nope.html" });
    let message = refused(&world, &session, "report_present", missing).await;
    assert_eq!(message, "entry nope.html is not one of the HTML files pushed: index.html, more/appendix.html");
    put(&cwd.join("two/a.html"), &format!("{PRESENT_CSS}{PRESENT_KIT}"));
    put(&cwd.join("two/b.html"), &format!("{PRESENT_CSS}{PRESENT_KIT}"));
    let message = refused(&world, &session, "report_present", json!({ "path": "two", "title": "Two" })).await;
    assert_eq!(message, "The report has no index.html but 2 HTML files (a.html, b.html); name the entry with entry");
    put(&cwd.join("plain/notes.txt"), "no page");
    let message = refused(&world, &session, "report_present", json!({ "path": "plain", "title": "Plain" })).await;
    assert_eq!(message, "The report has no HTML file to open");
    let message = refused(&world, &session, "report_present", json!({ "path": "deck", "title": "T", "kind": "x" })).await;
    assert!(message.starts_with("unknown parameter \"kind\""), "{message}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_report_pages_load_the_components_by_path_before_they_run() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-mcp-report-components", &["m1"]).await;
    let session = world.chat("m1", PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;
    let mut n = 0;
    let mut page = |html: String| {
        n += 1;
        put(&cwd.join(format!("p{n}/index.html")), &html);
        format!("p{n}")
    };

    let review_late = "Review Report 的入口页 index.html 要在 /plugins/shell/static/kit/review.js 之前用不带 async、defer 的 <script src> 加载页面接口 /plugins/shell/static/sdk.js：组件一开始就要用它";
    let present_late = "Presentation Report 的入口页 index.html 要在 /plugins/shell/static/kit/present.js 之前用不带 async、defer 的 <script src> 加载页面接口 /plugins/shell/static/sdk.js：组件一开始就要用它";
    let feedback = "<main class=deck><section class=slide data-feedback></section></main>";
    let full = |text: &str| text.replace("\"/plugins/", "\"http://127.0.0.1:18940/plugins/");
    let mut cases: Vec<(&str, String, String)> = vec![
        (
            "report_review",
            page(format!("{REVIEW_CSS}{REVIEW_KIT}")),
            "Review Report 的入口页 index.html 要加载页面接口和评审组件，缺：/plugins/shell/static/sdk.js".to_string(),
        ),
        ("report_review", page(format!("{REVIEW_CSS}{REVIEW_KIT}{SDK}")), review_late.to_string()),
        (
            "report_review",
            page(full(&format!("{REVIEW_CSS}{SDK}{REVIEW_KIT}"))),
            "Review Report 的入口页 index.html 要加载页面接口和评审组件，缺：/plugins/shell/static/sdk.js、/plugins/shell/static/kit/review.js、/plugins/shell/static/kit/review.css".to_string(),
        ),
        (
            "report_review",
            page(format!(r#"{REVIEW_CSS}{SDK}<script src="../../../plugins/shell/static/kit/review.js"></script>"#)),
            "Review Report 的入口页 index.html 要加载页面接口和评审组件，缺：/plugins/shell/static/kit/review.js".to_string(),
        ),
        (
            "report_present",
            page(format!("{PRESENT_CSS}{PRESENT_KIT}{feedback}")),
            "Presentation Report 的入口页 index.html 要加载页面接口和展示组件（它有意见页），缺：/plugins/shell/static/sdk.js".to_string(),
        ),
        (
            "report_present",
            page(String::new()),
            "Presentation Report 的入口页 index.html 要加载展示组件，缺：/plugins/shell/static/kit/present.js、/plugins/shell/static/kit/present.css".to_string(),
        ),
        ("report_present", page(format!("{PRESENT_CSS}{PRESENT_KIT}{SDK}{feedback}")), present_late.to_string()),
    ];
    for attribute in ["async", "defer", "type=\"module\""] {
        let sdk = format!(r#"<script {attribute} src="/plugins/shell/static/sdk.js"></script>"#);
        cases.push(("report_present", page(format!("{PRESENT_CSS}{sdk}{PRESENT_KIT}{feedback}")), present_late.to_string()));
    }
    for (tool, dir, message) in cases {
        let args = json!({ "path": dir, "title": "components" });
        assert_eq!(refused(&world, &session, tool, args).await, message, "{tool} {dir}");
        assert_eq!(staged(&root.path().join("desk")), Vec::<String>::new(), "a refused push leaves no staging behind");
    }

    let deck = page(format!("{PRESENT_CSS}{SDK}{PRESENT_KIT}{feedback}"));
    pushed(&world, &session, "report_present", json!({ "path": deck, "title": "with feedback" })).await;
    let plain = page(format!(r#"{PRESENT_CSS}<script async src="/plugins/shell/static/sdk.js"></script>{PRESENT_KIT}"#));
    pushed(&world, &session, "report_present", json!({ "path": plain, "title": "no feedback slide" })).await;
    let review = page(format!("{REVIEW_CSS}{SDK}{REVIEW_KIT}<main>pick one</main>"));
    let result = pushed(&world, &session, "report_review", json!({ "path": review, "title": "pick one" })).await;
    let report_id = result["report_id"].as_str().expect("report_id");
    assert!(served(&world, report_id, 1, "index.html").await.contains("pick one"));
    world.close().await;
}
