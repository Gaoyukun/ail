mod support;

use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ail_daemon::{CONFIG_FILE, Daemon, DaemonConfig, IDENTITY_DIR, IO, probe_capabilities};
use ail_desk::DeskHandle;
use ail_harness::SESSION_CLOSED;
use ail_proto::{
    Dialer, Identity, JOIN_FINGERPRINT_MISMATCH, LINK_DIAL_FAILED, Msg, WsDialer, WsTransport,
    cert_from_pem, key_from_pem,
};
use ail_testkit::{capture, run_with_timeout, temp_dir};
use serde_json::json;

use support::{
    FaultDialer, get_link_without_cert, issue_code, join, join_addr, join_request, start_desk,
    wait_client, wait_coded,
};

const NAME: &str = "c1";

async fn online_offline_online(instance: &str, dialer: impl FnOnce(&DeskHandle) -> Arc<dyn Dialer>) {
    let root = temp_dir();
    let desk = start_desk(&root.path().join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, NAME, root.path(), instance)
        .await
        .expect("join the desk");
    let fault = FaultDialer::new(dialer(&desk));
    let mut config = DaemonConfig::new(&state_dir, instance);
    config.dialer = fault.clone();
    config.reconnect_min = Duration::from_millis(50);
    config.reconnect_max = Duration::from_millis(400);
    let daemon = Daemon::start(config).await.expect("start the daemon");
    assert_eq!(daemon.client_name(), NAME);

    let online = wait_client(&desk, NAME, true).await;
    let probe_instance = instance.to_string();
    let local = tokio::task::spawn_blocking(move || probe_capabilities(&probe_instance))
        .await
        .expect("probe task");
    assert_eq!(online["capabilities"], json!(local), "{online}");
    assert_eq!(online["os"], json!(std::env::consts::OS));
    assert_eq!(online["arch"], json!(std::env::consts::ARCH));
    assert_eq!(online["version"], json!(env!("CARGO_PKG_VERSION")));

    fault.sever();
    wait_client(&desk, NAME, false).await;
    let effect = Msg::new(
        "session",
        "configure",
        json!({"effect_id": "fx_config_s-offline", "session_id": "s-offline", "config_id": "model", "value": "m2"}),
    )
    .expect("session.configure");
    let reconnect = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fault.restore();
        wait_client(&desk, NAME, true).await
    };
    let (answered, _) = tokio::join!(desk.request(NAME, effect), reconnect);
    let err = answered.expect_err("the daemon holds no session s-offline to configure");
    assert_eq!(err.code, SESSION_CLOSED, "{err}");
    assert!(err.remote, "the queued effect reached the daemon after reconnect: {err}");

    daemon.shutdown().await.expect("shut down the daemon");
    wait_client(&desk, NAME, false).await;
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_1_mem_transport_pairs_goes_online_offline_and_reconnects() {
    online_offline_online("dev-m1-1-mem", |desk| Arc::new(desk.mem_dialer())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_1_ws_transport_pairs_goes_online_offline_and_reconnects() {
    online_offline_online("dev-m1-1-ws", |_| Arc::new(WsDialer)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_1_link_without_or_with_a_foreign_client_cert_is_rejected() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-m1-1-certs";
    let foreign_instance = "dev-m1-1-certs-foreign";
    let desk = start_desk(&root.path().join("desk"), instance).await;
    let foreign = start_desk(&root.path().join("foreign"), foreign_instance).await;

    let answer = get_link_without_cert(&desk).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    assert!(answer.contains("LINK_CERT_REQUIRED"), "{answer}");

    let code = issue_code(&foreign).await;
    let foreign_state = join(&foreign, &code, NAME, root.path(), foreign_instance)
        .await
        .expect("join the foreign desk");
    let identity_dir = foreign_state.join(IDENTITY_DIR);
    let read = |name: &str| {
        fs::read_to_string(identity_dir.join(name))
            .unwrap_or_else(|e| panic!("read {name}: {e}"))
    };
    let desk_ca = fs::read_to_string(root.path().join("desk").join("tls").join("ca.pem"))
        .expect("read the desk CA");
    let identity = Identity {
        cert: cert_from_pem(&read("client.pem")).expect("foreign client cert"),
        key: key_from_pem(&read("client.key")).expect("foreign client key"),
        ca: cert_from_pem(&desk_ca).expect("desk CA"),
    };
    let refused = WsTransport::connect(&join_addr(&desk).to_string(), &identity).await;
    let err = match refused {
        Ok(_) => panic!("the desk accepted a client certificate from another desk"),
        Err(err) => err,
    };
    assert_eq!(err.code, LINK_DIAL_FAILED, "{err}");
    assert!(!err.remote, "{err}");

    wait_coded(&logs, instance, "link.rejected", "LINK_CERT_REQUIRED").await;
    wait_coded(&logs, instance, "link.rejected", "LINK_TLS_REJECTED").await;
    assert!(support::clients(&desk).await.is_empty());

    foreign.shutdown().await.expect("shut down the foreign desk");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_1_join_with_an_uncreatable_projects_dir_keeps_the_code_for_a_retry() {
    let root = temp_dir();
    let instance = "dev-m1-1-projects";
    let desk = start_desk(&root.path().join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let blocker = root.path().join("a-file");
    fs::write(&blocker, b"not a directory").expect("write the blocking file");
    let mut request = join_request(&desk, &code, NAME, root.path(), instance);
    request.projects_dir = blocker.join("projects");
    let state_dir = request.state_dir.clone();

    let err = ail_daemon::join(request)
        .await
        .expect_err("a projects dir below a file cannot be created");
    assert_eq!(err.code(), IO, "{err}");
    assert!(err.message().contains("projects directory"), "{err}");
    assert!(!state_dir.join(IDENTITY_DIR).exists());
    assert!(!state_dir.join(CONFIG_FILE).exists());
    assert!(support::clients(&desk).await.is_empty(), "the desk registered nothing");

    join(&desk, &code, NAME, root.path(), instance)
        .await
        .expect("the untouched code still joins");
    assert!(state_dir.join(CONFIG_FILE).is_file());
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_1_join_refuses_a_fingerprint_mismatch_and_writes_no_identity() {
    let root = temp_dir();
    let instance = "dev-m1-1-pin";
    let desk = start_desk(&root.path().join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let (_, secret) = code.split_once('.').expect("code has fingerprint and secret");
    let tampered = format!("{}.{secret}", "ab".repeat(32));
    let state_dir = root.path().join("s");
    let projects_dir = root.path().join("p");
    let argv = |code: &str| {
        vec![
            "join".to_string(),
            join_addr(&desk).to_string(),
            "--code".to_string(),
            code.to_string(),
            "--name".to_string(),
            NAME.to_string(),
            "--state-dir".to_string(),
            state_dir.display().to_string(),
            "--projects-dir".to_string(),
            projects_dir.display().to_string(),
            "--instance".to_string(),
            instance.to_string(),
        ]
    };
    let run = |args: Vec<String>| {
        tokio::task::spawn_blocking(move || {
            run_with_timeout(
                Command::new(env!("CARGO_BIN_EXE_ail")).args(&args),
                Duration::from_secs(60),
            )
        })
    };

    let refused = run(argv(&tampered)).await.expect("join task");
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        refused.stderr.contains(JOIN_FINGERPRINT_MISMATCH),
        "{}",
        refused.stderr
    );
    assert!(!state_dir.join(IDENTITY_DIR).exists());
    assert!(!state_dir.join(CONFIG_FILE).exists());

    let joined = run(argv(&code)).await.expect("join task");
    assert_eq!(joined.status.code(), Some(0), "{joined:?}");
    assert!(state_dir.join(IDENTITY_DIR).join("client.pem").is_file());
    assert!(state_dir.join(CONFIG_FILE).is_file());

    desk.shutdown().await.expect("shut down the desk");
}
