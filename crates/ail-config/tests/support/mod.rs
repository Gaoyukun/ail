#![allow(dead_code)]

use std::collections::BTreeMap;

use ail_config::{Catalog, CfgRecords, ConfigError, ConfigSnapshot, HarnessBinding, Official};
use serde_yaml::Value;

pub fn official() -> Official {
    Official::embedded().unwrap_or_else(|errors| panic!("embedded official: {errors:#?}"))
}

pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_sequence()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().expect("a string item").to_string())
                .collect()
        })
        .unwrap_or_default()
}

pub fn bindings(value: &Value) -> Vec<HarnessBinding> {
    match value {
        Value::Null => Vec::new(),
        other => serde_yaml::from_value(other.clone()).expect("bindings deserialize"),
    }
}

pub fn snapshot(main_client: &str, files: &[(&str, &str)]) -> ConfigSnapshot {
    let main_project = files
        .iter()
        .find_map(|(path, _)| path.strip_suffix("/.ail/main.yaml"))
        .expect("one file is <main>/.ail/main.yaml")
        .to_string();
    ConfigSnapshot {
        main_project,
        main_client: main_client.to_string(),
        commits: BTreeMap::new(),
        files: files
            .iter()
            .map(|(path, text)| ((*path).to_string(), text.as_bytes().to_vec()))
            .collect(),
    }
}

pub fn build(
    clients: &[&str],
    main_client: &str,
    bindings: Vec<HarnessBinding>,
    files: &[(&str, &str)],
) -> Result<Catalog, Vec<ConfigError>> {
    let clients: Vec<String> = clients.iter().map(|c| c.to_string()).collect();
    Catalog::build(
        &official(),
        snapshot(main_client, files),
        CfgRecords {
            bindings,
            ..CfgRecords::default()
        },
        &clients,
    )
}
