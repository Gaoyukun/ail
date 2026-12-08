mod support;

use ail_desk::Plane;
use ail_testkit::{route_contracts, temp_dir};

use support::{HTTP_PLANES, config, config_with_ui, data_dir, four_planes_toml, request, start};

#[tokio::test(flavor = "multi_thread")]
async fn e01_4_routes_exist_only_on_the_planes_routes_yaml_declares() {
    let root = temp_dir();
    let handle = start(config_with_ui(
        root.path(),
        "dev-e014-planes",
        &four_planes_toml(&[]),
    ))
    .await;
    let routes = route_contracts();
    for plane in HTTP_PLANES {
        let addr = handle.addrs(plane)[0];
        let absent: &[u16] = match plane {
            Plane::Share => &[404],
            _ => &[404, 405],
        };
        for route in routes.iter().filter(|route| !route.on(plane.name())) {
            let response = request(addr, &route.method, &route.sample_path()).await;
            assert!(
                absent.contains(&response.status),
                "{route} is not declared on {} but answered {}: {}",
                plane.name(),
                response.status,
                response.body
            );
        }
    }

    let share = handle.addrs(Plane::Share)[0];
    let health = request(share, "GET", "/api/health").await;
    assert_eq!(
        health.status, 404,
        "share has no /api/health: {}",
        health.body
    );
    let shell_static = request(share, "GET", "/plugins/shell/static/sdk.js").await;
    assert_eq!(shell_static.status, 200, "share serves the shell's static files: {}", shell_static.body);
    for path in [
        "/plugins/other/static/skin.css".to_string(),
        "/".to_string(),
        "/api/ui/plugins".to_string(),
    ] {
        let response = request(share, "GET", &path).await;
        assert_eq!(response.status, 404, "share has no {path}: {}", response.body);
    }
    let control = handle.addrs(Plane::Control)[0];
    for (method, path) in [("GET", "/link"), ("POST", "/pair")] {
        let response = request(control, method, path).await;
        assert_eq!(response.status, 404, "control has no {method} {path}");
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_4_share_page_shows_only_the_shared_version() {
    let root = temp_dir();
    let instance = "dev-e014-share";
    let toml = four_planes_toml(&[]);
    let token = "e014e014e014e014e014ab";
    let handle = start(config(root.path(), instance, &toml)).await;
    let unknown = request(handle.addrs(Plane::Share)[0], "GET", &format!("/s/{token}")).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    handle.shutdown().await.expect("shutdown");

    let data = data_dir(root.path());
    for (version, text) in [(1, "the shared one"), (2, "the private one")] {
        let dir = data.join("reports").join(format!("r_e014-{version}"));
        std::fs::create_dir_all(&dir).expect("create a version directory");
        std::fs::write(dir.join("index.html"), format!("<main>{text}</main>")).expect("write a page");
    }
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO reports (id, session_id, kind, created_at) VALUES ('r_e014', 's_e014', 'P', 0);
         INSERT INTO report_versions (report_id, version, kind, title, html_path, entry, share_token, created_at)
           VALUES ('r_e014', 1, 'P', 'shared', 'reports/r_e014-1', 'index.html', '{token}', 0),
                  ('r_e014', 2, 'P', 'private', 'reports/r_e014-2', 'index.html', NULL, 1);"
    ))
    .expect("insert a shared and a private report version");
    drop(db);

    let handle = start(config(root.path(), instance, &toml)).await;
    let share = handle.addrs(Plane::Share)[0];
    let landing = request(share, "GET", &format!("/s/{token}")).await;
    assert_eq!(landing.status, 302, "{}", landing.body);
    assert_eq!(landing.header("location"), Some(format!("/s/{token}/index.html").as_str()));
    let page = request(share, "GET", &format!("/s/{token}/index.html")).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("the shared one"), "{}", page.body);
    for path in [
        format!("/s/{token}/../r_e014-2/index.html"),
        format!("/s/{token}/%2E%2E/r_e014-2/index.html"),
        format!("/s/{token}-other"),
        "/s/e014e014e014e014e014ac/index.html".to_string(),
        "/api/reports/r_e014/versions/2/files/index.html".to_string(),
        "/api/reports".to_string(),
    ] {
        let response = request(share, "GET", &path).await;
        assert_eq!(response.status, 404, "{path}: {}", response.body);
        assert!(!response.body.contains("the private one"), "{path}");
    }
    handle.shutdown().await.expect("shutdown");
}
