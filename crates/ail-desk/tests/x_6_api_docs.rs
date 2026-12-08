mod support;

use std::net::SocketAddr;

use ail_config::Official;
use ail_desk::Plane;
use ail_testkit::temp_dir;
use serde_json::Value;

use support::{config, four_planes_toml, request, start};

async fn get(addr: SocketAddr, path: &str) -> (u16, Value) {
    let response = request(addr, "GET", path).await;
    (response.status, response.json())
}

async fn read_whole(addr: SocketAddr, name: &str) -> String {
    let mut text = String::new();
    let mut since = 0;
    loop {
        let (status, page) = get(addr, &format!("/api/docs?name={name}&since={since}")).await;
        assert_eq!(status, 200, "{name} from {since}: {page}");
        assert_eq!(page["name"], name);
        text.push_str(page["content"].as_str().expect("content"));
        match page["next_since"].as_u64() {
            Some(next) => since = next,
            None => return text,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_6_api_docs_lists_and_reads_the_embedded_official() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-x6-api-docs", &four_planes_toml(&[]))).await;
    let official = Official::embedded().expect("embedded official");
    let wanted: Vec<String> = official.files().keys().map(|path| format!("official/{path}")).collect();
    for plane in [Plane::Control, Plane::Readonly] {
        let addr = handle.addrs(plane)[0];
        let mut listed = Vec::new();
        let mut since = 0;
        loop {
            let (status, page) = get(addr, &format!("/api/docs?limit=7&since={since}")).await;
            assert_eq!(status, 200, "{}: {page}", plane.name());
            let items = page["items"].as_array().expect("items");
            assert!(items.len() <= 7, "{page}");
            listed.extend(items.iter().map(|item| item["name"].as_str().expect("name").to_string()));
            match page["next_since"].as_u64() {
                Some(next) => since = next,
                None => break,
            }
        }
        assert_eq!(listed, wanted, "{} lists every embedded official file once, in order", plane.name());
        for path in ["docs/readme.md", "docs/review-report-template.html", "prompts/router.md"] {
            let expected = String::from_utf8(official.files()[path].clone()).expect("UTF-8");
            assert_eq!(read_whole(addr, &format!("official/{path}")).await, expected, "{path}");
        }
        let (status, found) = get(addr, "/api/docs?query=glossary.md").await;
        assert_eq!(status, 200, "{found}");
        assert!(
            found["items"].as_array().expect("items").iter().any(|item| item["name"] == "official/docs/glossary.md"),
            "{found}"
        );
    }
    let control = handle.addrs(Plane::Control)[0];
    for (path, status, code) in [
        ("/api/docs?name=official/nope.md", 404, "NOT_FOUND"),
        ("/api/docs?limit=201", 400, "PAGE_LIMIT_EXCEEDED"),
        ("/api/docs?limit=0", 400, "INVALID_ARGUMENT"),
        ("/api/docs?until=5", 400, "INVALID_ARGUMENT"),
    ] {
        let (got, body) = get(control, path).await;
        assert_eq!((got, body["code"].as_str()), (status, Some(code)), "{path}: {body}");
    }
    let share = request(handle.addrs(Plane::Share)[0], "GET", "/api/docs").await;
    assert_eq!(share.status, 404, "{}", share.body);
    handle.shutdown().await.expect("shut down the desk");
}
