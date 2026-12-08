mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use ail_daemon::{CONFIG_FILE, IDENTITY_DIR};
use ail_desk::{ChangeKind, DeskHandle, Push, Received};
use ail_proto::{
    CLIENT_UNKNOWN, Checkout, Identity, Msg, PAIR_PATH, cert_from_pem, client_config,
    key_from_pem, pairing_config, server_name,
};
use ail_testkit::{HttpResponse, RouteContract, http_put, http_request, route_contracts, temp_dir};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use support::{clients, control, delete_client, issue_code, join, join_addr, start_desk};

const NAME: &str = "c1";

async fn over_tls(desk: &DeskHandle, tls: &TlsConnector, method: &str, path: &str) -> HttpResponse {
    let addr = join_addr(desk);
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect join {addr}: {e}"));
    let stream = tls
        .connect(server_name(), tcp)
        .await
        .unwrap_or_else(|e| panic!("TLS to {addr}: {e}"));
    http_request(stream, "ail-desk", method, path, &[]).await
}

fn identity(state_dir: &Path, desk_dir: &Path) -> Identity {
    let read = |path: &Path| {
        fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    };
    let identity_dir = state_dir.join(IDENTITY_DIR);
    Identity {
        cert: cert_from_pem(&read(&identity_dir.join("client.pem"))).expect("client cert"),
        key: key_from_pem(&read(&identity_dir.join("client.key"))).expect("client key"),
        ca: cert_from_pem(&read(&desk_dir.join("tls").join("ca.pem"))).expect("desk CA"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_4_join_plane_serves_only_its_routes_and_only_to_valid_certificates() {
    let root = temp_dir();
    let instance = "dev-e014-join";
    let desk_dir = root.path().join("desk");
    let desk = start_desk(&desk_dir, instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root.path(), instance)
        .await
        .expect("join the desk");
    let identity = identity(&state_dir, &desk_dir);
    let certified = TlsConnector::from(client_config(&identity).expect("client TLS config"));
    let (config, _pinned) = pairing_config(desk.ca_fingerprint()).expect("pairing TLS config");
    let anonymous = TlsConnector::from(config);

    let routes = route_contracts();
    for route in routes.iter().filter(|route| !route.on("join")) {
        for (who, tls) in [("certified", &certified), ("anonymous", &anonymous)] {
            let response = over_tls(&desk, tls, &route.method, &route.sample_path()).await;
            assert_eq!(
                response.status, 404,
                "{route} is not a join route ({who}): {}",
                response.body
            );
        }
    }

    let mut registered = Vec::new();
    for route in routes.iter().filter(|route| route.on("join")) {
        let path = route.sample_path();
        let with_cert = over_tls(&desk, &certified, &route.method, &path).await;
        let without = over_tls(&desk, &anonymous, &route.method, &path).await;
        if with_cert.status == 404 {
            assert_eq!(without.status, 404, "{route} is not registered yet");
            continue;
        }
        assert_ne!(with_cert.status, 401, "{route} admits a valid certificate");
        registered.push(route.clone());
        if route.path == PAIR_PATH {
            assert_ne!(
                without.status, 401,
                "{route} needs no certificate: {}",
                without.body
            );
        } else {
            assert_eq!(without.status, 401, "{route} without a certificate");
            assert_eq!(without.json()["code"], json!("LINK_CERT_REQUIRED"));
        }
    }
    let paths: Vec<&str> = registered.iter().map(|route| route.path.as_str()).collect();
    assert!(
        paths.contains(&"/link") && paths.contains(&PAIR_PATH),
        "{paths:?}"
    );
    desk.shutdown().await.expect("shut down the desk");

    let db = rusqlite::Connection::open(desk_dir.join("desk.db")).expect("open desk.db");
    let revoked = db
        .execute("UPDATE clients SET state = 'left' WHERE name = ?1", [NAME])
        .expect("revoke the client");
    assert_eq!(revoked, 1);
    drop(db);

    let desk = start_desk(&desk_dir, instance).await;
    let certified = TlsConnector::from(client_config(&identity).expect("client TLS config"));
    for route in &registered {
        let response = over_tls(&desk, &certified, &route.method, &route.sample_path()).await;
        assert_eq!(
            response.status, 401,
            "{route} with a revoked certificate: {}",
            response.body
        );
        assert_eq!(response.json()["code"], json!("CLIENT_UNKNOWN"));
    }
    desk.shutdown().await.expect("shut down the desk");
}

async fn join_routes_admitting(desk: &DeskHandle, certified: &TlsConnector) -> Vec<RouteContract> {
    let mut admitted = Vec::new();
    for route in route_contracts().into_iter().filter(|route| route.on("join")) {
        let response = over_tls(desk, certified, &route.method, &route.sample_path()).await;
        if response.status == 404 {
            continue;
        }
        assert_ne!(response.status, 401, "{route} admits a joined certificate: {}", response.body);
        admitted.push(route);
    }
    let paths: Vec<&str> = admitted.iter().map(|route| route.path.as_str()).collect();
    assert!(paths.contains(&"/link") && paths.contains(&PAIR_PATH), "{paths:?}");
    admitted
}

async fn assert_revoked(desk: &DeskHandle, certified: &TlsConnector, routes: &[RouteContract]) {
    for route in routes {
        let response = over_tls(desk, certified, &route.method, &route.sample_path()).await;
        assert_eq!(response.status, 401, "{route} with a revoked certificate: {}", response.body);
        assert_eq!(response.json()["code"], json!(CLIENT_UNKNOWN), "{route}");
    }
}

async fn client_row(desk: &DeskHandle, name: &str) -> Value {
    clients(desk)
        .await
        .into_iter()
        .find(|item| item["name"] == json!(name))
        .unwrap_or_else(|| panic!("GET /api/clients lists {name}"))
}

async fn register_main(desk: &DeskHandle, client: &str) {
    let response = http_put(control(desk), "/api/main-repo", &json!({ "client": client, "name": "main" })).await;
    assert_eq!(response.status, 200, "{}", response.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_4_delete_client_revokes_its_certificate() {
    let root = temp_dir();
    let instance = "dev-e014-delete";
    let desk_dir = root.path().join("desk");
    let desk = start_desk(&desk_dir, instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root.path(), instance)
        .await
        .expect("join the desk");
    let certified = TlsConnector::from(
        client_config(&identity(&state_dir, &desk_dir)).expect("client TLS config"),
    );
    let routes = join_routes_admitting(&desk, &certified).await;

    let mut pushes = desk.push_port().subscribe();
    let checkout = Msg::new(
        "project",
        "checkout",
        Checkout {
            effect_id: "fx_e014_queued".to_string(),
            project: "app".to_string(),
            kind: "repo".to_string(),
            branch: None,
            remote: None,
        },
    )
    .expect("a checkout message");
    let removal = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        delete_client(&desk, NAME).await
    };
    let (queued, removed) = tokio::time::timeout(
        Duration::from_secs(30),
        async { tokio::join!(desk.request(NAME, checkout), removal) },
    )
    .await
    .expect("the queued effect ends once its client leaves");
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(removed.json(), json!({ "name": NAME, "state": "left" }));
    let err = queued.expect_err("an effect for a removed client fails");
    assert_eq!(err.code, CLIENT_UNKNOWN, "{err}");

    let pushed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match pushes.next().await {
                Some(Received::Push(Push::Changed { kind: ChangeKind::Clients, id })) if id.as_deref() == Some(NAME) => {
                    return;
                }
                Some(_) => {}
                None => panic!("the push port closed"),
            }
        }
    })
    .await;
    assert!(pushed.is_ok(), "DELETE pushes changed{{kind: clients, id: {NAME}}}");
    let row = client_row(&desk, NAME).await;
    assert_eq!((&row["state"], &row["online"]), (&json!("left"), &json!(false)), "{row}");
    assert_revoked(&desk, &certified, &routes).await;

    let again = delete_client(&desk, NAME).await;
    assert_eq!((again.status, &again.json()["code"]), (404, &json!(CLIENT_UNKNOWN)), "{}", again.body);
    let unknown = delete_client(&desk, "nobody").await;
    assert_eq!((unknown.status, &unknown.json()["code"]), (404, &json!(CLIENT_UNKNOWN)), "{}", unknown.body);

    let code = issue_code(&desk).await;
    join(&desk, &code, "main-pc", root.path(), instance)
        .await
        .expect("join the main client");
    register_main(&desk, "main-pc").await;
    let refused = delete_client(&desk, "main-pc").await;
    assert_eq!(
        (refused.status, &refused.json()["code"]),
        (409, &json!("MAIN_LOCK_VIOLATION")),
        "{}",
        refused.body
    );
    assert!(refused.json()["message"].as_str().is_some_and(|text| text.contains("main client")), "{}", refused.body);
    assert_ne!(client_row(&desk, "main-pc").await["state"], json!("left"));
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_4_link_leave_revokes_its_certificate() {
    let root = temp_dir();
    let instance = "dev-e014-leave";
    let desk_dir = root.path().join("desk");
    let desk = start_desk(&desk_dir, instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root.path(), instance)
        .await
        .expect("join the desk");
    let certified = TlsConnector::from(
        client_config(&identity(&state_dir, &desk_dir)).expect("client TLS config"),
    );
    let routes = join_routes_admitting(&desk, &certified).await;

    let left = ail_daemon::leave(&state_dir, instance)
        .await
        .expect("leave over link.leave");
    assert_eq!((left.client_name.as_str(), left.already_revoked), (NAME, false));
    assert!(!state_dir.join(IDENTITY_DIR).exists(), "identity/ is removed");
    assert!(!state_dir.join(CONFIG_FILE).exists(), "daemon.toml is removed");
    let row = client_row(&desk, NAME).await;
    assert_eq!((&row["state"], &row["online"]), (&json!("left"), &json!(false)), "{row}");
    assert_revoked(&desk, &certified, &routes).await;

    let code = issue_code(&desk).await;
    let main_dir = join(&desk, &code, "main-pc", root.path(), instance)
        .await
        .expect("join the main client");
    register_main(&desk, "main-pc").await;
    let err = match ail_daemon::leave(&main_dir, instance).await {
        Ok(_) => panic!("the main client cannot leave"),
        Err(err) => err,
    };
    assert_eq!(err.code(), "MAIN_LOCK_VIOLATION", "{err}");
    assert!(main_dir.join(IDENTITY_DIR).exists() && main_dir.join(CONFIG_FILE).exists(), "a refused leave keeps the identity");
    assert_ne!(client_row(&desk, "main-pc").await["state"], json!("left"));
    desk.shutdown().await.expect("shut down the desk");
}
