mod support;

use ail_desk::Plane;
use ail_testkit::{http_get, route_contracts, temp_dir};
use serde_json::json;

use support::{config, four_planes_toml, note_fields, planes_json, request, route_note, start};

#[tokio::test(flavor = "multi_thread")]
async fn e01_2_every_write_route_is_absent_on_readonly() {
    let root = temp_dir();
    let handle = start(config(
        root.path(),
        "dev-e012-writes",
        &four_planes_toml(&[]),
    ))
    .await;
    let readonly = handle.addrs(Plane::Readonly)[0];
    let writes: Vec<_> = route_contracts()
        .into_iter()
        .filter(|route| route.write)
        .collect();
    assert!(!writes.is_empty(), "routes.yaml lists write routes");
    for route in &writes {
        assert!(
            !route.on("readonly"),
            "routes.yaml declares the write route {route} on readonly"
        );
        let response = request(readonly, &route.method, &route.sample_path()).await;
        assert!(
            matches!(response.status, 404 | 405),
            "{route} on readonly answered {}: {}",
            response.status,
            response.body
        );
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_2_readonly_shares_the_read_handlers_and_answers_access_mode_readonly() {
    let root = temp_dir();
    let instance = "dev-e012-reads";
    let handle = start(config(root.path(), instance, &four_planes_toml(&[]))).await;
    let fields = note_fields(&route_note("GET", "/api/capabilities"));
    for plane in [Plane::Control, Plane::Readonly] {
        let addr = handle.addrs(plane)[0];
        let capabilities = http_get(addr, "/api/capabilities").await;
        assert_eq!(capabilities.status, 200, "{}", capabilities.body);
        let body = capabilities.json();
        assert_eq!(
            body.as_object().expect("object").len(),
            fields.len(),
            "{body}"
        );
        for (key, values) in &fields {
            let allowed: Vec<&str> = values.split('|').map(str::trim).collect();
            assert!(allowed.contains(&plane.name()), "{key}: {values}");
            assert_eq!(
                body[key],
                json!(plane.name()),
                "{} plane answers {key} = {}",
                plane.name(),
                plane.name()
            );
        }

        let health = http_get(addr, "/api/health").await;
        assert_eq!(health.status, 200, "{}", health.body);
        assert_eq!(health.json()["instance"], json!(instance));
        assert_eq!(health.json()["planes"], planes_json(&handle));

        let clients = http_get(addr, "/api/clients").await;
        assert_eq!(clients.status, 200, "{}", clients.body);
        assert_eq!(clients.json(), json!({ "items": [] }));
    }
    handle.shutdown().await.expect("shutdown");
}
