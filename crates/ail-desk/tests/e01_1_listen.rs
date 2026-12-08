mod support;

use std::net::TcpListener;

use ail_desk::{DeskConfig, Plane};
use ail_testkit::{free_loopback_port, http_get, temp_dir, write_desk_toml};

use support::{config, data_dir, listen_toml, planes_json, refused, start};

#[tokio::test(flavor = "multi_thread")]
async fn e01_1_wildcard_on_control_or_share_is_refused_before_touching_the_data_dir() {
    for (plane, addr) in [
        ("control", "0.0.0.0:0"),
        ("control", "[::]:0"),
        ("share", "0.0.0.0:0"),
        ("share", "[::]:0"),
    ] {
        let mut planes = vec![("control", "127.0.0.1:0"), ("join", "127.0.0.1:0")];
        match plane {
            "control" => planes[0] = (plane, addr),
            _ => planes.push((plane, addr)),
        }
        let root = temp_dir();
        let err = refused(config(
            root.path(),
            "dev-e011-wildcard",
            &listen_toml(&planes),
        ))
        .await;
        assert_eq!(
            err.code(),
            "WILDCARD_BIND_FORBIDDEN",
            "{plane} {addr}: {err}"
        );
        assert!(
            !data_dir(root.path()).join("ail-data.json").exists(),
            "{plane} {addr}: refused before the data directory was claimed"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_1_one_address_on_two_planes_is_refused() {
    let port = free_loopback_port();
    let shared = format!("127.0.0.1:{port}");
    let cases = [
        vec![
            ("control", shared.as_str()),
            ("join", "127.0.0.1:0"),
            ("readonly", shared.as_str()),
        ],
        vec![
            ("control", "127.0.0.1:0"),
            ("join", shared.as_str()),
            ("share", shared.as_str()),
        ],
        vec![("control", shared.as_str()), ("join", shared.as_str())],
    ];
    for planes in cases {
        let root = temp_dir();
        let err = refused(config(
            root.path(),
            "dev-e011-conflict",
            &listen_toml(&planes),
        ))
        .await;
        assert_eq!(err.code(), "LISTENER_ADDRESS_CONFLICT", "{planes:?}: {err}");
        assert!(
            !data_dir(root.path()).join("ail-data.json").exists(),
            "{planes:?}: refused before the data directory was claimed"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_1_address_in_use_is_refused_and_releases_the_data_dir() {
    let blocker = TcpListener::bind("127.0.0.1:0").expect("occupy a loopback port");
    let taken = blocker.local_addr().expect("blocker address").to_string();
    let root = temp_dir();
    let instance = "dev-e011-in-use";
    let err = refused(config(
        root.path(),
        instance,
        &listen_toml(&[("control", &taken), ("join", "127.0.0.1:0")]),
    ))
    .await;
    assert_eq!(err.code(), "LISTENER_ADDRESS_CONFLICT", "{err}");

    let handle = start(config(
        root.path(),
        instance,
        &listen_toml(&[("control", "127.0.0.1:0"), ("join", "127.0.0.1:0")]),
    ))
    .await;
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test(flavor = "multi_thread")]
async fn e01_1_port_zero_binds_and_health_reports_the_actual_addresses() {
    let root = temp_dir();
    let handle = start(config(
        root.path(),
        "dev-e011-port-zero",
        &listen_toml(&[
            ("control", "127.0.0.1:0"),
            ("readonly", "127.0.0.1:0"),
            ("share", "127.0.0.1:0"),
            ("join", "127.0.0.1:0"),
        ]),
    ))
    .await;
    for plane in [Plane::Control, Plane::Readonly, Plane::Share, Plane::Join] {
        let addrs = handle.addrs(plane);
        assert_eq!(addrs.len(), 1, "{plane:?}");
        assert_ne!(
            addrs[0].port(),
            0,
            "{plane:?} reports the port the system assigned"
        );
    }
    let health = http_get(handle.addrs(Plane::Control)[0], "/api/health").await;
    assert_eq!(health.status, 200, "{}", health.body);
    assert_eq!(health.json()["planes"], planes_json(&handle));
    handle.shutdown().await.expect("shutdown");
}

#[test]
fn e01_1_desk_toml_is_checked_when_loaded() {
    let root = temp_dir();
    let data = data_dir(root.path());
    let missing = DeskConfig::load(&data, "dev-e011-toml").expect_err("no desk.toml");
    assert_eq!(missing.code(), "CONFIG_MISSING", "{missing}");

    let cases = [
        ("[listen\ncontrol = [", "CONFIG_PARSE"),
        ("[listen]\ncontrol = [\"127.0.0.1:0\"]\n", "CONFIG_SCHEMA"),
        (
            "[listen]\ncontrol = []\njoin = [\"127.0.0.1:0\"]\n",
            "CONFIG_SCHEMA",
        ),
        (
            "[listen]\ncontrol = [\"localhost:80\"]\njoin = [\"127.0.0.1:0\"]\n",
            "CONFIG_SCHEMA",
        ),
        (
            "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\nadmin = [\"127.0.0.1:0\"]\n",
            "CONFIG_SCHEMA",
        ),
        (
            "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n[allow]\ncontrol = [\"not-a-cidr\"]\n",
            "CONFIG_SCHEMA",
        ),
        (
            "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n[tls]\nmode = \"off\"\n",
            "CONFIG_SCHEMA",
        ),
    ];
    for (text, code) in cases {
        write_desk_toml(&data, text);
        let err = DeskConfig::load(&data, "dev-e011-toml").expect_err(text);
        assert_eq!(err.code(), code, "{text}: {err}");
    }

    write_desk_toml(
        &data,
        "[listen]\ncontrol = [\"127.0.0.1:0\", \"[::1]:0\"]\njoin = [\"127.0.0.1:0\"]\n\
         [allow]\ncontrol = [\"127.0.0.1/32\", \"100.64.0.0/10\"]\nreadonly = [\"10.0.0.0/8\"]\n",
    );
    let loaded = DeskConfig::load(&data, "dev-e011-toml").expect("valid desk.toml");
    assert_eq!(loaded.listen[&Plane::Control].len(), 2);
    assert!(
        !loaded.listen.contains_key(&Plane::Readonly),
        "unset optional planes stay absent"
    );
    assert_eq!(loaded.allow[&Plane::Control].len(), 2);
    assert_eq!(loaded.allow[&Plane::Readonly].len(), 1);
}
