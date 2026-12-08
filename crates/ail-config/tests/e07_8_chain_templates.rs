mod support;

use ail_config::{ConfigError, INVALID_TEMPLATE};
use ail_testkit::contract_yaml;
use serde_yaml::Value;

use support::{bindings, build, strings};

const MAIN_YAML: &str = "version: 1\nprojects: [{name: main, kind: main}, {name: t, kind: plugin}]\n";

const ROLES: &str = "roles:
  - {name: planner, executor: script, script: {mode: exit_code, argv: [plan], timeout_s: 10}, permissions: [workspace_read, workflow_dispatch, module_dispatch]}
  - {name: owner, executor: script, script: {mode: exit_code, argv: [own], timeout_s: 10}, permissions: [workspace_read, workflow_dispatch]}
  - {name: reviewer, executor: script, script: {mode: exit_code, argv: [review], timeout_s: 10}, permissions: [workspace_read]}
";

fn load(workflows: &str) -> Result<(), Vec<ConfigError>> {
    let plugin = format!("version: 1\n{ROLES}workflows:\n{workflows}");
    build(
        &["pc"],
        "pc",
        bindings(&serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("bindings yaml")),
        &[("main/.ail/main.yaml", MAIN_YAML), ("t/.ail/plugin.yaml", plugin.as_str())],
    )
    .map(|_| ())
}

fn refused_at(workflows: &str) -> Vec<(String, String)> {
    load(workflows)
        .expect_err("the template is refused at load")
        .into_iter()
        .map(|e| (e.key, e.code))
        .collect()
}

#[test]
fn e07_8_chain_templates_contract_cases_refuse_bad_templates() {
    let doc = contract_yaml("config/cases.yaml");
    let cases = doc["cases"].as_sequence().expect("cases list");
    for id in [
        "explore-must-be-plain-worker",
        "budget-exempt-only-verify-like",
        "git-archive-exit-needs-gate",
    ] {
        let case = cases
            .iter()
            .find(|case| case["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("config/cases.yaml has case {id}"));
        let files: Vec<(String, String)> = case["files"]
            .as_mapping()
            .expect("files mapping")
            .iter()
            .map(|(path, text)| {
                (
                    path.as_str().expect("file path").to_string(),
                    text.as_str().expect("file text").to_string(),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
        let clients = strings(&case["clients"]);
        let clients: Vec<&str> = clients.iter().map(String::as_str).collect();
        let errors = build(
            &clients,
            case["main_client"].as_str().expect("main_client"),
            bindings(&case["bindings"]),
            &files,
        )
        .map(|_| ())
        .expect_err(id);
        let want: Vec<(String, String)> = case["expect"]["errors"]
            .as_sequence()
            .expect("errors list")
            .iter()
            .map(|e: &Value| {
                (
                    e["key"].as_str().expect("key").to_string(),
                    e["code"].as_str().expect("code").to_string(),
                )
            })
            .collect();
        let got: Vec<(String, String)> = errors.into_iter().map(|e| (e.key, e.code)).collect();
        assert_eq!(got, want, "{id}");
        assert!(want.iter().all(|(_, code)| code == INVALID_TEMPLATE), "{id}");
    }
}

#[test]
fn e07_8_chain_templates_refuse_a_git_archive_exit_that_is_no_gate() {
    let refused = refused_at(
        "  - name: w
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: plan, role: reviewer}
      - {node: plan-review, role: reviewer, rollback_to: plan, max_rounds: 2}
      - {node: implement, role: reviewer}
",
    );
    assert_eq!(refused, [("workflows[0].chain".to_string(), INVALID_TEMPLATE.to_string())]);
}

#[test]
fn e07_8_chain_templates_refuse_orchestrators_without_exactly_one_dispatcher() {
    for (role_class, chain) in [
        ("architect", "[{node: a, role: reviewer}, {node: b, role: reviewer, rollback_to: a, max_rounds: 1}]"),
        ("architect", "[{node: a, role: planner}, {node: b, role: owner}]"),
        ("module_owner", "[{node: a, role: reviewer}]"),
        ("module_owner", "[{node: a, role: owner}, {node: b, role: owner}]"),
    ] {
        let refused = refused_at(&format!(
            "  - {{name: w, role_class: {role_class}, graph: execute, closing_mode: none, chain: {chain}}}\n"
        ));
        assert_eq!(
            refused,
            [("workflows[0].chain".to_string(), INVALID_TEMPLATE.to_string())],
            "{role_class} {chain}"
        );
    }
}

#[test]
fn e07_8_chain_templates_refuse_explore_and_orchestrator_misfits() {
    for (workflow, key) in [
        (
            "{name: w, role_class: module_owner, graph: explore, closing_mode: none, chain: [{node: a, role: owner}]}",
            "workflows[0].role_class",
        ),
        (
            "{name: w, role_class: worker, graph: explore, closing_mode: none, budget_exempt: true, chain: [{node: a, role: reviewer}]}",
            "workflows[0].budget_exempt",
        ),
        (
            "{name: w, role_class: architect, graph: execute, closing_mode: none, budget_exempt: true, chain: [{node: a, role: planner}]}",
            "workflows[0].budget_exempt",
        ),
        (
            "{name: w, role_class: module_owner, graph: execute, closing_mode: none, budget_exempt: true, chain: [{node: a, role: owner}]}",
            "workflows[0].budget_exempt",
        ),
    ] {
        let refused = refused_at(&format!("  - {workflow}\n"));
        assert_eq!(refused, [(key.to_string(), INVALID_TEMPLATE.to_string())], "{workflow}");
    }
}

#[test]
fn e07_3_chain_templates_load_reviewed_orchestrators_with_closing_none() {
    load(
        "  - name: architect-review
    role_class: architect
    graph: execute
    closing_mode: none
    chain:
      - {node: architect, role: planner}
      - {node: architect-review, role: reviewer, rollback_to: architect, max_rounds: 2}
  - name: module-review
    role_class: module_owner
    graph: execute
    closing_mode: none
    chain:
      - {node: module-owner, role: owner}
      - {node: module-review, role: reviewer, rollback_to: module-owner, max_rounds: 2}
",
    )
    .unwrap_or_else(|errors| panic!("both reviewed orchestrator templates load: {errors:#?}"));
}
