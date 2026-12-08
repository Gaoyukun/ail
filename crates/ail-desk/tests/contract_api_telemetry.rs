mod support;

use std::net::SocketAddr;
use std::path::Path;

use ail_desk::Plane;
use ail_testkit::{RouteContract, route_contracts, temp_dir};
use serde_json::json;

use support::{HTTP_PLANES, config, data_dir, four_planes_toml, request, seed_session, start};

const MINUTE_MS: i64 = 60_000;
const GOAL_ID: &str = "g_1-1767000000000";
const WORKFLOW_ID: &str = "w_2-1767000000001";
const SESSION_ID: &str = "s_3-1767000000002";

fn telemetry_routes() -> Vec<RouteContract> {
    let routes: Vec<RouteContract> = route_contracts()
        .into_iter()
        .filter(|route| route.path.starts_with("/api/telemetry/"))
        .collect();
    assert!(!routes.is_empty(), "routes.yaml lists the /api/telemetry/ routes");
    routes
}

fn valid_request(route: &RouteContract) -> String {
    let query = match route.path.as_str() {
        "/api/telemetry/panel" => "?from=0&to=3600000&bucket_ms=60000&goal_id=g_1-1767000000000&include_postmortem=true",
        "/api/telemetry/goals/{id}/waterfall" => "",
        "/api/telemetry/sessions/{id}/calls" => "?after_seq=0&limit=10",
        "/api/telemetry/top-slow" => "?from=0&to=3600000&limit=10",
        "/api/telemetry/anomalies" => "?from=0&to=3600000",
        "/api/telemetry/diagnose/{target}" => "",
        other => panic!("routes.yaml has the telemetry route {other} that this test does not know how to call"),
    };
    let path = route
        .path
        .replace("goals/{id}", &format!("goals/{GOAL_ID}"))
        .replace("sessions/{id}", &format!("sessions/{SESSION_ID}"))
        .replace("{target}", WORKFLOW_ID);
    format!("{path}{query}")
}

async fn expect_error(addr: SocketAddr, path: &str, status: u16, code: &str) {
    let response = request(addr, "GET", path).await;
    assert_eq!(response.status, status, "GET {path} on {addr}: {}", response.body);
    let body = response.json();
    assert_eq!(body["code"], code, "GET {path} on {addr}: {body}");
    assert!(body["message"].as_str().is_some_and(|message| !message.is_empty()), "{body}");
    let keys: Vec<&String> = body.as_object().expect("an error body is an object").keys().collect();
    assert!(
        keys.iter().all(|key| ["code", "message", "details"].contains(&key.as_str())),
        "the error body is {{code, message, details?}}: {body}"
    );
}

async fn expect_ok(addr: SocketAddr, path: &str) -> serde_json::Value {
    let response = request(addr, "GET", path).await;
    assert_eq!(response.status, 200, "GET {path} on {addr}: {}", response.body);
    response.json()
}

fn seed_targets(root: &Path) {
    let data = data_dir(root);
    seed_session(&data, SESSION_ID);
    let db = rusqlite::Connection::open(data.join("desk.db")).expect("open desk.db");
    db.execute_batch("PRAGMA foreign_keys = OFF;").expect("foreign keys off");
    db.execute(
        "INSERT INTO goals (id, kind, title, state, created_at) VALUES (?1, 'Epic', 'contract', 'running', 0)",
        [GOAL_ID],
    )
    .expect("insert a goal");
    db.execute(
        "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, budget_exempt, \
         title, request, state, created_at) \
         VALUES (?1, ?2, 'p1', 'worker', 'execute', 'execute', 'execute', 'none', 1, 'contract', 'contract', 'running', 0)",
        [WORKFLOW_ID, GOAL_ID],
    )
    .expect("insert a workflow");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_telemetry_routes_are_mounted_on_their_planes() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-tel-seam-planes", &four_planes_toml(&[]))).await;
    seed_session(&data_dir(root.path()), "sample-id");
    for route in telemetry_routes() {
        for plane in HTTP_PLANES {
            let addr = handle.addrs(plane)[0];
            let response = request(addr, &route.method, &route.sample_path()).await;
            if route.on(plane.name()) {
                assert!(
                    !matches!(response.status, 404 | 405),
                    "{route} is declared on {} but answered {}: {}",
                    plane.name(),
                    response.status,
                    response.body
                );
            } else {
                assert!(
                    matches!(response.status, 404 | 405),
                    "{route} is not declared on {} but answered {}: {}",
                    plane.name(),
                    response.status,
                    response.body
                );
            }
        }
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_telemetry_queries_reach_telemetry_on_both_planes() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-tel-seam-reach", &four_planes_toml(&[]))).await;
    seed_targets(root.path());
    for route in telemetry_routes() {
        for plane in [Plane::Control, Plane::Readonly] {
            assert!(route.on(plane.name()), "{route} is declared on {}", plane.name());
            let addr = handle.addrs(plane)[0];
            let path = valid_request(&route);
            let body = expect_ok(addr, &path).await;
            match route.path.as_str() {
                "/api/telemetry/panel" => {
                    assert_eq!(body["goal_id"], GOAL_ID, "{body}");
                    assert_eq!(body["buckets"].as_array().map(Vec::len), Some(60), "{body}");
                }
                "/api/telemetry/goals/{id}/waterfall" => {
                    assert_eq!(body["goal_id"], GOAL_ID, "{body}");
                    assert_eq!(body["sessions"].as_array().map(Vec::len), Some(0), "{body}");
                }
                "/api/telemetry/sessions/{id}/calls" => {
                    assert_eq!(body, json!({"session_id": SESSION_ID, "items": [], "next_cursor": null}));
                }
                "/api/telemetry/top-slow" => {
                    assert_eq!(
                        body,
                        json!({"window": {"from_ms": 0, "to_ms": 3_600_000}, "limit": 10, "tools": [], "scripts": [],
                               "jobs": [], "queues": [], "tallies": {}})
                    );
                }
                "/api/telemetry/anomalies" => {
                    assert_eq!(
                        body,
                        json!({"window": {"from_ms": 0, "to_ms": 3_600_000}, "bucket_ms": 2 * MINUTE_MS, "points": [],
                               "points_truncated": false, "spikes": [], "outcomes": {}})
                    );
                }
                "/api/telemetry/diagnose/{target}" => {
                    assert_eq!(body["target"], json!({"kind": "workflow", "id": WORKFLOW_ID}), "{body}");
                    assert_eq!(
                        (&body["leaf_share"], &body["bottlenecks"], &body["spikes"], &body["events"]),
                        (&json!(null), &json!([]), &json!([]), &json!({})),
                        "{body}"
                    );
                }
                other => panic!("no expectation for {other}"),
            }
        }
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_telemetry_rejects_out_of_bound_parameters() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-tel-seam-bounds", &four_planes_toml(&[]))).await;
    seed_targets(root.path());
    let bucket = MINUTE_MS;
    let default_bucket = 30 * MINUTE_MS;
    for plane in [Plane::Control, Plane::Readonly] {
        let addr = handle.addrs(plane)[0];
        let panel = |query: String| format!("/api/telemetry/panel?{query}");

        expect_ok(addr, &panel(format!("from=0&to={}&bucket_ms={bucket}", 2000 * bucket))).await;
        expect_error(addr, &panel(format!("from=0&to={}&bucket_ms={bucket}", 2000 * bucket + 1)), 400, "INVALID_ARGUMENT").await;
        expect_ok(addr, &panel(format!("from=0&to={}", 2000 * default_bucket))).await;
        expect_error(addr, &panel(format!("from=0&to={}", 2000 * default_bucket + 1)), 400, "INVALID_ARGUMENT").await;

        expect_ok(addr, &panel(format!("from=0&to={}&bucket_ms={bucket}", 10 * bucket))).await;
        expect_error(addr, &panel(format!("from=0&to={}&bucket_ms={}", 10 * bucket, bucket - 1)), 400, "INVALID_ARGUMENT").await;

        let calls = |limit: u32| format!("/api/telemetry/sessions/{SESSION_ID}/calls?limit={limit}");
        expect_ok(addr, &calls(200)).await;
        expect_error(addr, &calls(201), 400, "PAGE_LIMIT_EXCEEDED").await;
        expect_ok(addr, "/api/telemetry/top-slow?from=0&to=60000&limit=200").await;
        expect_error(addr, "/api/telemetry/top-slow?from=0&to=60000&limit=201", 400, "PAGE_LIMIT_EXCEEDED").await;
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_api_telemetry_diagnose_takes_goal_workflow_and_session_ids() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-tel-seam-targets", &four_planes_toml(&[]))).await;
    seed_targets(root.path());
    for plane in [Plane::Control, Plane::Readonly] {
        let addr = handle.addrs(plane)[0];
        for (id, kind) in [(GOAL_ID, "goal"), (WORKFLOW_ID, "workflow"), (SESSION_ID, "session")] {
            let body = expect_ok(addr, &format!("/api/telemetry/diagnose/{id}")).await;
            assert_eq!(body["target"], json!({"kind": kind, "id": id}), "{body}");
        }
        for id in ["g_9-1767000000000", "w_9-1767000000001", "s_9-1767000000002"] {
            expect_error(addr, &format!("/api/telemetry/diagnose/{id}"), 404, "NOT_FOUND").await;
        }
        expect_error(addr, "/api/telemetry/sessions/s_9-1767000000002/calls", 404, "NOT_FOUND").await;
        for id in ["g1-1767000000000", "x_1-1767000000000", "g_", "gx_1", "goal"] {
            expect_error(addr, &format!("/api/telemetry/diagnose/{id}"), 400, "INVALID_ARGUMENT").await;
        }
    }
    handle.shutdown().await.expect("shutdown");
}
