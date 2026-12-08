mod support;

use std::net::SocketAddr;

use ail_desk::{DeskHandle, Plane};
use ail_engine::zones::reports::{ReportsCommand, ReportsReply};
use ail_engine::{Actor, Command, Reply};
use ail_testkit::{Scratch, http_get, temp_dir};
use serde_json::{Value, json};

use support::{config, data_dir, four_planes_toml, seed_session, start};

async fn present(handle: &DeskHandle, session: &str, dir: &str, title: &str) -> (String, i64) {
    let command = ReportsCommand::Present {
        title: title.to_string(),
        html_path: format!("reports/{dir}"),
        entry: "index.html".to_string(),
    };
    let reply = handle
        .apply(Actor::Session(session.to_string()), Command::Reports(command))
        .await
        .expect("push a presentation version");
    let Reply::Reports(ReportsReply::Pushed { report_id, version, .. }) = reply else {
        panic!("not a pushed report: {reply:?}");
    };
    (report_id, version)
}

async fn page(control: SocketAddr, path: &str) -> Value {
    let response = http_get(control, path).await;
    assert_eq!(response.status, 200, "{path}: {}", response.body);
    assert!(response.body.len() <= 64 * 1024, "{path} answered {} bytes", response.body.len());
    response.json()
}

async fn refused(control: SocketAddr, path: &str) -> (Value, String) {
    let response = http_get(control, path).await;
    assert_eq!(response.status, 400, "{path}: {}", response.body);
    let body = response.json();
    let message = body["message"].as_str().expect("a message").to_string();
    (body["code"].clone(), message)
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["id"].as_str().expect("id").to_string())
        .collect()
}

fn numbers(page: &Value) -> Vec<i64> {
    page["versions"]
        .as_array()
        .expect("versions")
        .iter()
        .map(|version| version["version"].as_i64().expect("version"))
        .collect()
}

async fn desk(instance: &str, sessions: &[&str]) -> (DeskHandle, SocketAddr, Scratch) {
    let root = temp_dir();
    let toml = four_planes_toml(&[]);
    start(config(root.path(), instance, &toml)).await.shutdown().await.expect("shutdown");
    for session in sessions {
        seed_session(&data_dir(root.path()), session);
    }
    let handle = start(config(root.path(), instance, &toml)).await;
    let control = handle.addrs(Plane::Control)[0];
    (handle, control, root)
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_5_report_list_pages_by_seq() {
    let (handle, control, _root) = desk("dev-e01-5-report-list", &["s_a", "s_b", "s_c"]).await;
    let (a, _) = present(&handle, "s_a", "deck-a", "a").await;
    let (b, _) = present(&handle, "s_b", "deck-b", "b").await;
    let (c, _) = present(&handle, "s_c", "deck-c", "c").await;

    let newest = page(control, "/api/reports?limit=2").await;
    assert_eq!((ids(&newest), &newest["has_more"]), (vec![b.clone(), c.clone()], &json!(true)));
    let before = newest["items"][0]["seq"].as_i64().expect("seq");
    let older = page(control, &format!("/api/reports?limit=2&before_seq={before}")).await;
    assert_eq!((ids(&older), &older["has_more"]), (vec![a.clone()], &json!(false)));
    let after = older["items"][0]["seq"].as_i64().expect("seq");
    let later = page(control, &format!("/api/reports?after_seq={after}")).await;
    assert_eq!((ids(&later), &later["has_more"]), (vec![b, c], &json!(false)));
    assert_eq!(newest["items"][1]["latest"]["title"], json!("c"));

    let (code, message) = refused(control, "/api/reports?limit=201").await;
    assert_eq!((code, message.as_str()), (json!("PAGE_LIMIT_EXCEEDED"), "limit 201 exceeds 200"));
    let (code, _) = refused(control, "/api/reports?before_seq=3&after_seq=1").await;
    assert_eq!(code, json!("INVALID_ARGUMENT"));
    let (code, _) = refused(control, "/api/reports?tail=true&before_seq=3").await;
    assert_eq!(code, json!("INVALID_ARGUMENT"));
    let (code, _) = refused(control, "/api/reports?cursor=3").await;
    assert_eq!(code, json!("INVALID_ARGUMENT"));
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_5_report_versions_page_by_version_within_the_byte_cap() {
    let (handle, control, _root) = desk("dev-e01-5-report-versions", &["s_v"]).await;
    let mut pushed = Vec::new();
    for n in 1..=5 {
        pushed.push(present(&handle, "s_v", &format!("deck-{n}"), &format!("v{n}")).await);
    }
    let report = pushed[0].0.clone();
    assert_eq!(pushed, (1..=5).map(|n| (report.clone(), n)).collect::<Vec<_>>());
    let detail = |query: &str| format!("/api/reports/{report}{query}");

    let newest = page(control, &detail("?limit=2")).await;
    assert_eq!((numbers(&newest), &newest["has_more"]), (vec![4, 5], &json!(true)));
    assert_eq!((&newest["id"], &newest["kind"]), (&json!(report), &json!("presentation")));
    let older = page(control, &detail("?limit=2&before_seq=4")).await;
    assert_eq!((numbers(&older), &older["has_more"]), (vec![2, 3], &json!(true)));
    let oldest = page(control, &detail("?limit=2&before_seq=2")).await;
    assert_eq!((numbers(&oldest), &oldest["has_more"]), (vec![1], &json!(false)));
    let later = page(control, &detail("?after_seq=3")).await;
    assert_eq!((numbers(&later), &later["has_more"]), (vec![4, 5], &json!(false)));

    present(&handle, "s_v", "deck-6", &"6".repeat(40_000)).await;
    present(&handle, "s_v", "deck-7", &"7".repeat(40_000)).await;
    let cut = page(control, &detail("")).await;
    assert_eq!((numbers(&cut), &cut["has_more"]), (vec![7], &json!(true)), "two 40 kB versions take more than a page");
    let rest = page(control, &detail("?before_seq=7")).await;
    assert_eq!((numbers(&rest), &rest["has_more"]), (vec![1, 2, 3, 4, 5, 6], &json!(false)));
    let listed = page(control, "/api/reports").await;
    assert_eq!((&listed["items"][0]["version_count"], &listed["items"][0]["latest"]["version"]), (&json!(7), &json!(7)));

    present(&handle, "s_v", "deck-8", &"8".repeat(70_000)).await;
    let (code, message) = refused(control, &detail("")).await;
    assert_eq!(code, json!("PAGE_LIMIT_EXCEEDED"));
    assert!(message.starts_with(&format!("report {report} version 8 takes ")), "{message}");
    assert!(message.ends_with("more than the 65536-byte page"), "{message}");
    let (code, message) = refused(control, "/api/reports").await;
    assert_eq!(code, json!("PAGE_LIMIT_EXCEEDED"));
    assert!(message.starts_with(&format!("report \"{report}\" takes ")), "{message}");
    let (code, _) = refused(control, &detail("?limit=0")).await;
    assert_eq!(code, json!("INVALID_ARGUMENT"));
    handle.shutdown().await.expect("shutdown");
}
