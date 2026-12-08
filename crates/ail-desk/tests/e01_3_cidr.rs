mod support;

use std::net::IpAddr;

use ail_desk::{DeskHandle, Plane};
use ail_testkit::{HttpResponse, temp_dir};
use serde_json::json;

use support::{
    HTTP_PLANES, LOOPBACK, OTHER_LOOPBACK, config, four_planes_toml, join_request_from,
    request_from, start,
};

const FORGED_AS_LOOPBACK: [(&str, &str); 3] = [
    ("X-Forwarded-For", "127.0.0.1"),
    ("X-Real-IP", "127.0.0.1"),
    ("Forwarded", "for=127.0.0.1"),
];

const PATHS: [&str; 4] = [
    "/api/health",
    "/api/capabilities",
    "/s/sample-token",
    "/no-such-route",
];

fn assert_forbidden(response: &HttpResponse, what: &str) {
    assert_eq!(response.status, 403, "{what}: {}", response.body);
    assert_eq!(response.json()["code"], json!("CIDR_FORBIDDEN"), "{what}");
}

async fn plane_request(
    handle: &DeskHandle,
    plane: Plane,
    local: IpAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> HttpResponse {
    if plane == Plane::Join {
        return join_request_from(local, handle, method, path, headers).await;
    }
    request_from(local, handle.addrs(plane)[0], method, path, headers).await
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_3_a_peer_outside_the_allow_list_is_refused_whatever_forwarded_headers_claim() {
    let root = temp_dir();
    let allow = [
        ("control", "127.0.0.1/32"),
        ("readonly", "127.0.0.1/32"),
        ("share", "127.0.0.1/32"),
        ("join", "127.0.0.1/32"),
    ];
    let handle = start(config(
        root.path(),
        "dev-e013-other-loopback",
        &four_planes_toml(&allow),
    ))
    .await;
    for plane in HTTP_PLANES.into_iter().chain([Plane::Join]) {
        for path in PATHS.into_iter().chain(["/link", "/pair"]) {
            for method in ["GET", "POST"] {
                let response = plane_request(
                    &handle,
                    plane,
                    OTHER_LOOPBACK,
                    method,
                    path,
                    &FORGED_AS_LOOPBACK,
                )
                .await;
                assert_forbidden(&response, &format!("{method} {path} on {}", plane.name()));
            }
        }
    }

    let forged_as_outsider = [("X-Forwarded-For", "127.0.0.2"), ("X-Real-IP", "127.0.0.2")];
    for (plane, path, status) in [
        (Plane::Control, "/api/health", 200),
        (Plane::Readonly, "/api/health", 200),
        (Plane::Share, "/s/sample-token", 404),
        (Plane::Join, "/link", 401),
    ] {
        let response =
            plane_request(&handle, plane, LOOPBACK, "GET", path, &forged_as_outsider).await;
        assert_eq!(
            response.status,
            status,
            "GET {path} on {} from 127.0.0.1: {}",
            plane.name(),
            response.body
        );
    }
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_3_forwarded_headers_naming_an_allowed_network_do_not_admit_the_peer() {
    let root = temp_dir();
    let handle = start(config(
        root.path(),
        "dev-e013-forged-allowed",
        &four_planes_toml(&[("control", "10.0.0.0/8"), ("join", "10.0.0.0/8")]),
    ))
    .await;
    let forged = [
        ("X-Forwarded-For", "10.1.2.3"),
        ("X-Real-IP", "10.1.2.3"),
        ("Forwarded", "for=10.1.2.3"),
    ];
    for plane in [Plane::Control, Plane::Join] {
        let response = plane_request(&handle, plane, LOOPBACK, "GET", "/api/health", &forged).await;
        assert_forbidden(&response, &format!("GET /api/health on {}", plane.name()));
    }
    let readonly = request_from(
        LOOPBACK,
        handle.addrs(Plane::Readonly)[0],
        "GET",
        "/api/health",
        &forged,
    )
    .await;
    assert_eq!(
        readonly.status, 200,
        "a plane without [allow] admits every peer: {}",
        readonly.body
    );
    handle.shutdown().await.expect("shutdown");
}
