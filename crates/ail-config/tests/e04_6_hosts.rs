mod support;

use ail_config::{
    CONFIG_PARSE, CONFIG_SCHEMA, Catalog, CfgRecords, HarnessBinding, MAIN_HOSTS_FILE, is_config_path,
};

const MAIN: &str = "version: 1
projects:
  - {name: main, kind: main}
";
const HOSTS: &str = "# Hosts\n- linux-builder: builds and runs the tests\n- workstation: runs the harnesses\n";

fn default_binding() -> Vec<HarnessBinding> {
    serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml")
}

fn triples(errors: &[ail_config::ConfigError]) -> Vec<(&str, &str, &str)> {
    errors
        .iter()
        .map(|e| (e.file.as_str(), e.key.as_str(), e.code.as_str()))
        .collect()
}

#[test]
fn e04_6_context_injection_lists_the_main_layer_and_the_project_layer_hosts() {
    let plan = Catalog::context_injection();
    assert_eq!(plan.official, ["docs/glossary.md"]);
    assert_eq!(plan.main, [MAIN_HOSTS_FILE]);
    assert_eq!(MAIN_HOSTS_FILE, ".ail/hosts.md");
    assert_eq!(
        plan.project,
        [
            ".ail/spec/glossary.md",
            "REVIEW.md",
            ".ail/spec/review.md",
            "HOSTS.md",
            ".ail/spec/hosts.md",
            "README.md",
            ".ail/spec/index.md",
        ]
    );
    assert_eq!((plan.file_limit, plan.total_limit), (16 * 1024, 48 * 1024));
}

#[test]
fn e04_6_main_hosts_is_optional_configuration_read_back_from_the_catalog() {
    let with = support::build(
        &["pc"],
        "pc",
        default_binding(),
        &[("main/.ail/main.yaml", MAIN), ("main/.ail/hosts.md", HOSTS)],
    )
    .unwrap_or_else(|errors| panic!("a main repository with .ail/hosts.md is accepted: {errors:#?}"));
    assert_eq!(with.main_file(MAIN_HOSTS_FILE), Some(HOSTS.as_bytes()));
    assert_eq!(with.main_file("README.md"), None);

    let without = support::build(&["pc"], "pc", default_binding(), &[("main/.ail/main.yaml", MAIN)])
        .unwrap_or_else(|errors| panic!("a main repository with only .ail/main.yaml is accepted: {errors:#?}"));
    assert_eq!(without.main_file(MAIN_HOSTS_FILE), None);

    assert!(is_config_path("main/.ail/hosts.md"));
    assert!(!is_config_path("main/README.md"));
    assert!(!is_config_path("main/.ail/other.yaml"));
}

#[test]
fn e04_6_main_hosts_that_is_not_utf8_rejects_the_whole_configuration() {
    let mut snapshot = support::snapshot("pc", &[("main/.ail/main.yaml", MAIN)]);
    snapshot
        .files
        .insert("main/.ail/hosts.md".to_string(), b"\xff\xfe not text".to_vec());
    let errors = Catalog::build(
        &support::official(),
        snapshot,
        CfgRecords {
            bindings: default_binding(),
            ..CfgRecords::default()
        },
        &["pc".to_string()],
    )
    .expect_err("a hosts file that is not UTF-8 is refused");
    assert_eq!(triples(&errors), [("main/.ail/hosts.md", "", CONFIG_PARSE)], "{errors:#?}");
    assert!(errors[0].message.contains("not UTF-8"), "{errors:#?}");
}

#[test]
fn e04_6_other_main_repository_files_stay_refused() {
    let errors = support::build(
        &["pc"],
        "pc",
        default_binding(),
        &[
            ("main/.ail/main.yaml", MAIN),
            ("main/.ail/hosts.md", HOSTS),
            ("main/README.md", "main\n"),
            ("main/.ail/other.yaml", "version: 1\n"),
            ("main/hosts.md", HOSTS),
        ],
    )
    .expect_err("files the main repository does not configure are refused");
    let mut got = triples(&errors);
    got.sort();
    assert_eq!(
        got,
        [
            ("main/.ail/other.yaml", "", CONFIG_SCHEMA),
            ("main/README.md", "", CONFIG_SCHEMA),
            ("main/hosts.md", "", CONFIG_SCHEMA),
        ],
        "{errors:#?}"
    );
}
