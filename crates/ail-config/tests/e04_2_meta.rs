mod support;

use ail_config::{HarnessBinding, UNKNOWN_TEMPLATE};

const MAIN: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: linux, intents: {lint: tools/lint-gate}}
  - {name: app-docs, kind: repo, client: linux, meta: app}
";

const TOOLS: &str = "version: 1
roles:
  - name: lint
    executor: script
    script: {mode: exit_code, argv: [sh, '{plugin}/scripts/lint.sh'], timeout_s: 60}
    permissions: []
workflows:
  - name: lint-gate
    role_class: worker
    graph: execute
    closing_mode: none
    chain:
      - {node: check, role: lint}
";

fn default_binding() -> Vec<HarnessBinding> {
    serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml")
}

#[test]
fn e04_2_meta_project_does_not_inherit_intents() {
    let catalog = support::build(
        &["pc", "linux"],
        "pc",
        default_binding(),
        &[
            ("main/.ail/main.yaml", MAIN),
            ("tools/.ail/plugin.yaml", TOOLS),
            ("tools/.ail/scripts/lint.sh", "exit 0"),
        ],
    )
    .unwrap_or_else(|errors| panic!("{errors:#?}"));

    assert_eq!(catalog.project("app-docs").and_then(|p| p.meta.as_deref()), Some("app"));
    let own = catalog.resolve_intent("app", "lint").expect("app's own intent");
    assert_eq!(own.reference().to_string(), "tools/lint-gate");

    let err = catalog
        .resolve_intent("app-docs", "lint")
        .expect_err("a meta link does not carry the intent over");
    assert_eq!(err.code, UNKNOWN_TEMPLATE);

    let shared = catalog.resolve_intent("app-docs", "implement").expect("official intent");
    assert_eq!(shared.reference().to_string(), "official/implement");
}
