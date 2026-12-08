mod support;

use ail_desk::Plane;
use ail_testkit::{assert_event_contract, capture, http_get, temp_dir};
use serde_json::json;

use support::{config, four_planes_toml, start};

#[tokio::test(flavor = "multi_thread")]
async fn x_2_page_limit_rejected_is_logged_with_its_fields() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x2-page-limit";
    let handle = start(config(root.path(), instance, &four_planes_toml(&[]))).await;
    let control = handle.addrs(Plane::Control)[0];
    let readonly = handle.addrs(Plane::Readonly)[0];
    let refused = [
        (control, "/api/clients"),
        (readonly, "/api/clients"),
        (control, "/api/artifacts"),
    ];

    for (addr, route) in refused {
        let at_max = http_get(addr, &format!("{route}?limit=200")).await;
        assert_eq!(at_max.status, 200, "{route}?limit=200 at {addr}: {}", at_max.body);
        let over = http_get(addr, &format!("{route}?limit=201")).await;
        assert_eq!(over.status, 400, "{route}?limit=201 at {addr}: {}", over.body);
        assert_eq!(over.json()["code"], json!("PAGE_LIMIT_EXCEEDED"));
    }

    let rejected = logs.named(instance, "http.page_limit_rejected");
    assert_eq!(rejected.len(), refused.len(), "one event per refused request: {rejected:?}");
    for (record, (_, route)) in rejected.iter().zip(refused) {
        assert_event_contract(record, "http.page_limit_rejected");
        assert_eq!(record["route"], json!(route), "{record:?}");
        assert_eq!(record["requested"], json!(201), "{record:?}");
        assert_eq!(record["limit"], json!(200), "{record:?}");
    }
    handle.shutdown().await.expect("shut down the desk");
}
