mod support;

use ail_config::{CONFIG_SCHEMA, CapacityOverride, CfgRecords, check_cfg};
use ail_testkit::contract_text;

fn contract_lower_bound() -> i64 {
    let sql = contract_text("storage/cfg.sql");
    let line = sql
        .lines()
        .find(|line| line.trim_start().starts_with("capacity INTEGER"))
        .expect("cfg.sql declares resource_capacity.capacity");
    let (_, rest) = line
        .split_once("capacity >=")
        .unwrap_or_else(|| panic!("cfg.sql bounds capacity with >=: {line}"));
    rest.trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|digits| digits.parse().ok())
        .unwrap_or_else(|| panic!("cfg.sql capacity bound is a number: {line}"))
}

fn codes(capacity: i64) -> Vec<(String, String)> {
    let cfg = CfgRecords {
        capacities: vec![CapacityOverride {
            resource: "core:terminal-pty".to_string(),
            client_name: "c1".to_string(),
            capacity,
        }],
        ..CfgRecords::default()
    };
    check_cfg(&support::official(), &cfg, &["c1".to_string()], &[])
        .into_iter()
        .map(|error| (error.key, error.code))
        .collect()
}

#[test]
fn db_1_capacity_override_accepts_the_cfg_sql_lower_bound() {
    let bound = contract_lower_bound();
    assert_eq!(codes(bound), Vec::new(), "capacity {bound} is allowed by cfg.sql");
}

#[test]
fn db_1_capacity_override_below_the_cfg_sql_bound_is_rejected() {
    let below = contract_lower_bound() - 1;
    let codes = codes(below);
    assert_eq!(codes.len(), 1, "{codes:?}");
    assert_eq!(codes[0].1, CONFIG_SCHEMA, "{codes:?}");
    assert!(codes[0].0.ends_with(".capacity"), "{codes:?}");
}
