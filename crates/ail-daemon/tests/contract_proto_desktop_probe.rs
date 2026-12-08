use ail_daemon::{DesktopFacts, desktop_capable, probe_capabilities};
use ail_proto::CAPABILITIES;
use ail_testkit::contract_yaml;

#[test]
fn contract_proto_desktop_probe_cases() {
    let doc = contract_yaml("proto/families.yaml");
    let cases = doc["desktop_probe"].as_sequence().expect("desktop_probe list");
    assert!(!cases.is_empty(), "families.yaml lists desktop_probe cases");
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let session_id = case
            .get("session_id")
            .map(|id| u32::try_from(id.as_u64().expect("session_id number")).expect("u32 session"));
        let facts = DesktopFacts {
            os: case["os"].as_str().expect("os"),
            session_id,
            window_station: case.get("window_station").map(|name| name.as_str().expect("window_station text")),
        };
        let want = case["desktop"].as_bool().expect("desktop bool");
        assert_eq!(desktop_capable(facts), want, "{id}: {facts:?}");
    }
}

#[test]
fn contract_proto_desktop_probe_local_probe_reports_registered_caps_and_no_linux_desktop() {
    let capabilities = probe_capabilities("dev-contract-desktop-probe");
    assert!(
        capabilities
            .iter()
            .all(|cap| CAPABILITIES.contains(&cap.as_str())),
        "{capabilities:?}"
    );
    if std::env::consts::OS == "linux" {
        assert!(
            !capabilities.iter().any(|cap| cap == "desktop"),
            "{capabilities:?}"
        );
    }
}
