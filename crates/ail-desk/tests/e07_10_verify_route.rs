mod support;

use ail_desk::Plane;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{config, four_planes_toml, request, start};

const VERIFY: &str = "/api/workflows/w_missing/verify";

#[tokio::test(flavor = "multi_thread")]
async fn e07_10_verify_route_lives_on_the_control_plane_only() {
    let root = temp_dir();
    let handle = start(config(root.path(), "dev-e07-10-verify-route", &four_planes_toml(&[]))).await;
    let control = request(handle.addrs(Plane::Control)[0], "POST", VERIFY).await;
    assert_eq!(control.status, 404, "{}", control.body);
    assert_eq!(control.json()["code"], json!("NOT_FOUND"), "the engine answers on control: {}", control.body);
    assert!(control.body.contains("no workflow w_missing"), "{}", control.body);
    for plane in [Plane::Readonly, Plane::Share] {
        let response = request(handle.addrs(plane)[0], "POST", VERIFY).await;
        assert!(
            matches!(response.status, 404 | 405),
            "{} answered {}: {}",
            plane.name(),
            response.status,
            response.body
        );
        assert!(!response.body.contains("no workflow"), "{} never reaches the engine: {}", plane.name(), response.body);
    }
    handle.shutdown().await.expect("shutdown");
}
