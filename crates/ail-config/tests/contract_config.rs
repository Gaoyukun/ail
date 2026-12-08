mod support;

use std::collections::BTreeSet;

use ail_config::{Catalog, CfgRecords, ConfigError, ConfigSnapshot, resolve_binding};
use ail_testkit::contract_yaml;
use serde_yaml::Value;

use support::{bindings, official, strings};

fn case_snapshot(case: &Value) -> ConfigSnapshot {
    let files = case["files"].as_mapping().expect("files mapping");
    let main_project = files
        .keys()
        .filter_map(|path| path.as_str()?.strip_suffix("/.ail/main.yaml"))
        .next()
        .expect("a case has <main>/.ail/main.yaml")
        .to_string();
    ConfigSnapshot {
        main_project,
        main_client: case["main_client"].as_str().expect("main_client").to_string(),
        commits: Default::default(),
        files: files
            .iter()
            .map(|(path, text)| {
                (
                    path.as_str().expect("file path").to_string(),
                    text.as_str().expect("file text").as_bytes().to_vec(),
                )
            })
            .collect(),
    }
}

fn triples(errors: &[ConfigError]) -> BTreeSet<(String, String, String)> {
    errors
        .iter()
        .map(|e| (e.file.clone(), e.key.clone(), e.code.clone()))
        .collect()
}

fn check_case(case: &Value) -> Result<(), String> {
    let clients = strings(&case["clients"]);
    let cfg = CfgRecords {
        bindings: bindings(&case["bindings"]),
        ..CfgRecords::default()
    };
    let built = Catalog::build(&official(), case_snapshot(case), cfg, &clients);
    let expect = &case["expect"];
    if expect.as_str() == Some("ok") {
        return match built {
            Ok(_) => Ok(()),
            Err(errors) => Err(format!("expected ok, got {errors:#?}")),
        };
    }
    let errors = match built {
        Ok(_) => return Err("expected errors, the catalog was built".to_string()),
        Err(errors) => errors,
    };
    if let Some(code) = expect["errors_include_code"].as_str() {
        let prefix = expect["errors_key_prefix"].as_str().expect("errors_key_prefix");
        let hit = errors
            .iter()
            .any(|e| e.code == code && e.key.starts_with(prefix));
        return if hit {
            Ok(())
        } else {
            Err(format!("no {code} error with a key starting {prefix:?}: {errors:#?}"))
        };
    }
    let want: BTreeSet<(String, String, String)> = expect["errors"]
        .as_sequence()
        .expect("errors list")
        .iter()
        .map(|e| {
            (
                e["file"].as_str().expect("file").to_string(),
                e["key"].as_str().expect("key").to_string(),
                e["code"].as_str().expect("code").to_string(),
            )
        })
        .collect();
    let got = triples(&errors);
    if got == want {
        Ok(())
    } else {
        Err(format!("want {want:?}\n got {got:?}\n full {errors:#?}"))
    }
}

#[test]
fn contract_config_cases() {
    let doc = contract_yaml("config/cases.yaml");
    let cases = doc["cases"].as_sequence().expect("cases list");
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        if let Err(why) = check_case(case) {
            failures.push(format!("{id}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn contract_config_binding_cases() {
    let doc = contract_yaml("config/cases.yaml");
    let cases = doc["binding_cases"].as_sequence().expect("binding_cases list");
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let project = case["project"].as_str().expect("project");
        let role = case["role"].as_str().expect("role");
        let tier = case["role_tier"].as_str();
        let resolved = resolve_binding(&bindings(&case["bindings"]), project, role, tier);
        let expect = &case["expect"];
        let outcome = match (expect["harness"].as_str(), expect["error"].as_str(), resolved) {
            (Some(harness), None, Ok(binding)) if binding.harness == harness => Ok(()),
            (None, Some(code), Err(err)) if err.code == code => Ok(()),
            (_, _, other) => Err(format!("got {other:?}, want {expect:?}")),
        };
        if let Err(why) = outcome {
            failures.push(format!("binding case {i}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
