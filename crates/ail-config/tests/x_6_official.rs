mod support;

use std::collections::BTreeSet;

use ail_config::{BindingScope, CfgRecords, Column, Executor, HarnessBinding, Permission, check_cfg};
use ail_testkit::contract_yaml;

use support::official;

fn matrix_from_contract() -> BTreeSet<(String, String)> {
    let doc = contract_yaml("engine/permission-matrix.yaml");
    let columns: Vec<String> = doc["columns"]
        .as_sequence()
        .expect("columns")
        .iter()
        .map(|c| c.as_str().expect("column name").to_string())
        .collect();
    let mut allowed = BTreeSet::new();
    for (permission, cells) in doc["matrix"].as_mapping().expect("matrix") {
        let permission = permission.as_str().expect("permission name");
        let cells = cells.as_sequence().expect("matrix row");
        assert_eq!(cells.len(), columns.len(), "row {permission}");
        for (column, cell) in columns.iter().zip(cells) {
            match cell.as_str() {
                Some("allow") => {
                    allowed.insert((permission.to_string(), column.clone()));
                }
                Some("forbid") => {}
                other => panic!("{permission}/{column}: unexpected cell {other:?}"),
            }
        }
    }
    allowed
}

#[test]
fn x_6_permission_matrix_matches_contract() {
    let contract = matrix_from_contract();
    let mut rust = BTreeSet::new();
    for permission in Permission::ALL {
        for column in Column::ALL {
            if permission.allowed_in(column) {
                rust.insert((permission.name().to_string(), column.name().to_string()));
            }
        }
    }
    let names: BTreeSet<&str> = Permission::ALL.iter().map(|p| p.name()).collect();
    let doc = contract_yaml("engine/permission-matrix.yaml");
    let contract_names: BTreeSet<&str> = doc["matrix"]
        .as_mapping()
        .expect("matrix")
        .keys()
        .map(|k| k.as_str().expect("permission"))
        .collect();
    assert_eq!(names, contract_names);
    assert_eq!(rust, contract);
}

fn contract_harnesses() -> BTreeSet<String> {
    contract_yaml("harness/defs.yaml")["harnesses"]
        .as_mapping()
        .expect("harnesses")
        .keys()
        .map(|k| k.as_str().expect("harness name").to_string())
        .collect()
}

fn chained_roles(official: &ail_config::Official) -> BTreeSet<String> {
    official
        .workflows()
        .flat_map(|w| w.chain.iter().map(|node| node.role.to_string()))
        .collect()
}

#[test]
fn x_6_embedded_official_loads() {
    let official = official();
    let harnesses: BTreeSet<String> = official.harnesses().map(|h| h.name.clone()).collect();
    assert_eq!(harnesses, contract_harnesses(), "official defines exactly the five contract harnesses");
    for (role, template) in [("implement", "implement"), ("architect", "architect"), ("module-owner", "module-owner")] {
        assert!(official.roles().any(|r| r.name == role), "official role {role}");
        assert_eq!(official.intents()[template].to_string(), format!("official/{template}"), "intent {template}");
    }
    assert!(official.roles().any(|r| r.name == "router"), "official role router");
    for role in official.roles() {
        let Executor::Llm { prompt, .. } = &role.executor else {
            panic!("official role {} is not an LLM role", role.name);
        };
        let text = official
            .files()
            .get(prompt)
            .unwrap_or_else(|| panic!("role {} prompt {prompt} is embedded", role.name));
        assert!(!text.is_empty(), "role {} prompt {prompt} is not empty", role.name);
    }
}

#[test]
fn x_6_official_presets_fit_session_and_callers() {
    let official = official();
    let allowed = matrix_from_contract();
    let chained = chained_roles(&official);
    let presets: Vec<_> = official
        .roles()
        .filter(|r| r.name != "router" && !chained.contains(&r.reference().to_string()))
        .collect();
    let names: BTreeSet<&str> = presets.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["brief", "media", "reporter"]), "roles off every chain are the assistant_call presets");
    for preset in &presets {
        for permission in &preset.permissions {
            assert!(
                allowed.contains(&(permission.name().to_string(), "session".to_string())),
                "preset {} permission {} is forbidden in column session",
                preset.name,
                permission.name()
            );
        }
        for caller in official.roles().filter(|r| r.permissions.contains(&Permission::AssistantCall)) {
            for permission in &preset.permissions {
                assert!(
                    caller.permissions.contains(permission),
                    "role {} may call preset {}, which holds {} that the caller lacks",
                    caller.name,
                    preset.name,
                    permission.name()
                );
            }
        }
    }
}

#[test]
fn x_6_official_default_bindings() {
    let official = official();
    let text = official.files().get("bindings.yaml").expect("official/bindings.yaml is embedded");
    let doc: serde_yaml::Value = serde_yaml::from_slice(text).expect("bindings.yaml parses");
    let bindings: Vec<HarnessBinding> =
        serde_yaml::from_value(doc["items"].clone()).expect("bindings.yaml items are PUT /api/cfg/harness-bindings items");
    let errors = check_cfg(
        &official,
        &CfgRecords {
            bindings: bindings.clone(),
            ..CfgRecords::default()
        },
        &[],
        &[],
    );
    assert!(errors.is_empty(), "{errors:#?}");
    let roles: BTreeSet<String> = official.roles().map(|r| r.reference().to_string()).collect();
    let bound: BTreeSet<String> = bindings.iter().map(|b| b.key.clone()).collect();
    assert_eq!(bound.len(), bindings.len(), "one binding per role");
    for binding in &bindings {
        assert_eq!(binding.scope, BindingScope::Role, "{binding:?}");
    }
    assert_eq!(bound, roles, "every official role has exactly one default binding");
    let used: BTreeSet<String> = bindings.iter().map(|b| b.harness.clone()).collect();
    assert!(used.is_subset(&contract_harnesses()), "bound harnesses {used:?} are among the five definitions");
    for harness in ["antigravity", "claude", "codex", "devin"] {
        assert!(used.contains(harness), "the default bindings use {harness}");
    }
}

#[test]
fn x_6_official_role_permissions_within_matrix() {
    let official = official();
    let allowed = matrix_from_contract();
    for workflow in official.workflows() {
        let column = workflow.role_class.column().name();
        for node in &workflow.chain {
            let role = official
                .roles()
                .find(|r| r.reference() == node.role)
                .unwrap_or_else(|| panic!("{}: role {} missing", workflow.name, node.role));
            for permission in &role.permissions {
                assert!(
                    allowed.contains(&(permission.name().to_string(), column.to_string())),
                    "workflow {} node {} role {} permission {} is forbidden in column {column}",
                    workflow.name,
                    node.node,
                    role.name,
                    permission.name()
                );
            }
        }
    }
    let router = official
        .roles()
        .find(|r| r.name == "router")
        .expect("official role router");
    for permission in &router.permissions {
        assert!(
            allowed.contains(&(permission.name().to_string(), "server".to_string())),
            "role router permission {} is forbidden in column server",
            permission.name()
        );
    }
}

#[test]
fn x_6_official_templates_pass_load_validation() {
    let official = official();
    let reloaded = ail_config::Official::from_files(official.files().clone())
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    let workflows: Vec<String> = reloaded.workflows().map(|w| w.reference().to_string()).collect();
    assert!(!workflows.is_empty());
    for (intent, target) in official.intents() {
        assert!(
            official.workflows().any(|w| &w.reference() == target),
            "intent {intent} points at {target}, which is not an official workflow"
        );
    }
}
