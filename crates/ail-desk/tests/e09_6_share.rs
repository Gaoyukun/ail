mod support;

use std::fs;
use std::net::SocketAddr;
use std::path::Path;

use ail_desk::{DeskHandle, Plane};
use ail_engine::zones::reports::{ReportsCommand, ReportsReply};
use ail_engine::{Actor, Command, Reply};
use ail_testkit::{HttpResponse, http_get, http_put, temp_dir};
use serde_json::{Value, json};

use support::{config, data_dir, four_planes_toml, request, seed_session, start};

const SESSION: &str = "s_e096";

fn deck(text: &str) -> String {
    format!(
        "<!doctype html><link rel=\"stylesheet\" href=\"/plugins/shell/static/kit/present.css\">\
         <script src=\"/plugins/shell/static/kit/present.js\"></script><main>{text}</main>"
    )
}

async fn present(handle: &DeskHandle, data: &Path, dir: &str, text: &str) -> (String, i64) {
    let root = data.join("reports").join(dir);
    fs::create_dir_all(root.join("data")).expect("create the version directory");
    fs::write(root.join("index.html"), deck(text)).expect("write the entry page");
    fs::write(root.join("data").join("numbers.json"), json!({ "text": text }).to_string()).expect("write a data file");
    let command = ReportsCommand::Present {
        title: "billing totals".to_string(),
        html_path: format!("reports/{dir}"),
        entry: "index.html".to_string(),
    };
    let reply = handle
        .apply(Actor::Session(SESSION.to_string()), Command::Reports(command))
        .await
        .expect("push a presentation version");
    let Reply::Reports(ReportsReply::Pushed { report_id, version, .. }) = reply else {
        panic!("not a pushed report: {reply:?}");
    };
    (report_id, version)
}

async fn share(control: SocketAddr, report_id: &str, version: i64, shared: bool) -> Value {
    let response = http_put(
        control,
        &format!("/api/reports/{report_id}/versions/{version}/share"),
        &json!({ "shared": shared }),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!((&body["report_id"], &body["version"], &body["shared"]), (&json!(report_id), &json!(version), &json!(shared)));
    body
}

async fn shares(control: SocketAddr, report_id: &str) -> Vec<Value> {
    let detail = http_get(control, &format!("/api/reports/{report_id}")).await;
    assert_eq!(detail.status, 200, "{}", detail.body);
    detail.json()["versions"]
        .as_array()
        .expect("versions")
        .iter()
        .map(|version| version["share"].clone())
        .collect()
}

fn link_path(url: &str, share: SocketAddr) -> String {
    let path = url
        .strip_prefix(&format!("http://{share}"))
        .unwrap_or_else(|| panic!("{url} is not on the share plane {share}"));
    path.to_string()
}

async fn opened(share: SocketAddr, link: &str) -> HttpResponse {
    let landing = request(share, "GET", link).await;
    assert_eq!(landing.status, 302, "{}", landing.body);
    let location = landing.header("location").expect("a redirect").to_string();
    assert_eq!(location, format!("{link}/index.html"));
    assert_eq!(landing.header("referrer-policy"), Some("no-referrer"));
    let page = request(share, "GET", &location).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("x-frame-options"), Some("SAMEORIGIN"));
    page
}

#[tokio::test(flavor = "multi_thread")]
async fn e09_6_each_version_has_its_own_share_switch_and_link() {
    let root = temp_dir();
    let instance = "dev-e09-6-share";
    let toml = four_planes_toml(&[]);
    start(config(root.path(), instance, &toml)).await.shutdown().await.expect("shutdown");
    let data = data_dir(root.path());
    seed_session(&data, SESSION);
    let handle = start(config(root.path(), instance, &toml)).await;
    let control = handle.addrs(Plane::Control)[0];
    let readonly = handle.addrs(Plane::Readonly)[0];
    let share_plane = handle.addrs(Plane::Share)[0];

    let (report_id, first) = present(&handle, &data, "deck-1", "first totals").await;
    assert_eq!(first, 1);
    assert_eq!(shares(control, &report_id).await, [json!({ "shared": false, "url": null })]);

    let one = share(control, &report_id, 1, true).await;
    let [listed] = shares(control, &report_id).await.try_into().expect("one version");
    let l1 = listed["url"].as_str().expect("v1 has a link").to_string();
    let l1 = link_path(&l1, share_plane);
    assert_eq!(one["path"], json!(l1));
    let page = opened(share_plane, &l1).await;
    assert!(page.body.contains("first totals"), "{}", page.body);
    let data_file = request(share_plane, "GET", &format!("{l1}/data/numbers.json")).await;
    assert_eq!((data_file.status, data_file.json()["text"].clone()), (200, json!("first totals")));
    assert_eq!(share(control, &report_id, 1, true).await["path"], json!(l1), "sharing twice keeps the link");

    let (_, second) = present(&handle, &data, "deck-2", "second totals").await;
    assert_eq!(second, 2);
    let listed = shares(control, &report_id).await;
    assert_eq!(listed[0]["url"].as_str().map(|url| link_path(url, share_plane)), Some(l1.clone()));
    assert_eq!(listed[1], json!({ "shared": false, "url": null }), "a new version starts unshared");
    let two = share(control, &report_id, 2, true).await;
    let l2 = two["path"].as_str().expect("v2 has a link").to_string();
    assert_ne!(l1, l2);
    assert!(opened(share_plane, &l1).await.body.contains("first totals"), "L1 still shows v1");
    assert!(opened(share_plane, &l2).await.body.contains("second totals"), "L2 shows v2");

    share(control, &report_id, 1, false).await;
    let gone = request(share_plane, "GET", &l1).await;
    assert_eq!(gone.status, 404, "{}", gone.body);
    assert!(!gone.body.contains("first totals"));
    assert_eq!(request(share_plane, "GET", &format!("{l1}/index.html")).await.status, 404);
    assert!(opened(share_plane, &l2).await.body.contains("second totals"), "closing v1 leaves v2 shared");
    let listed = shares(control, &report_id).await;
    assert_eq!(listed[0], json!({ "shared": false, "url": null }));
    assert_eq!(listed[1]["shared"], json!(true));
    assert_eq!(listed[1]["url"].as_str().map(|url| link_path(url, share_plane)), Some(l2.clone()));
    let again = share(control, &report_id, 1, true).await;
    assert_ne!(again["path"], json!(l1), "sharing again draws a new link");
    share(control, &report_id, 1, false).await;

    for escape in ["/../deck-1/index.html", "/%2e%2e/deck-1/index.html", "/data/../../deck-1/index.html", "/missing.html"] {
        let response = request(share_plane, "GET", &format!("{l2}{escape}")).await;
        assert_eq!(response.status, 404, "{escape}: {}", response.body);
        assert!(!response.body.contains("first totals"), "{escape}");
    }
    let forged = request(share_plane, "GET", "/s/AAAAAAAAAAAAAAAAAAAAAA").await;
    assert_eq!(forged.status, 404, "{}", forged.body);

    let on_readonly = http_put(readonly, &format!("/api/reports/{report_id}/versions/2/share"), &json!({ "shared": false })).await;
    assert!([404, 405].contains(&on_readonly.status), "{}", on_readonly.body);
    let file = http_get(readonly, &format!("/api/reports/{report_id}/versions/1/files/index.html")).await;
    assert_eq!(file.status, 200, "{}", file.body);
    assert!(file.body.contains("first totals"));
    let missing = http_put(control, &format!("/api/reports/{report_id}/versions/9/share"), &json!({ "shared": true })).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let bad = http_put(control, &format!("/api/reports/{report_id}/versions/1/share"), &json!({ "share": true })).await;
    assert_eq!((bad.status, bad.json()["code"].clone()), (400, json!("INVALID_ARGUMENT")));
    handle.shutdown().await.expect("shutdown");
}
