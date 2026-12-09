mod support;

use std::collections::BTreeSet;

use ail_config::{HarnessDef, Official};
use ail_testkit::contract_yaml;
use serde_json::Value as Json;
use serde_yaml::{Mapping, Value};

use support::{official, strings};

fn json_contains(have: &Json, want: &Json) -> bool {
    match (have, want) {
        (Json::Object(have), Json::Object(want)) => want
            .iter()
            .all(|(key, value)| have.get(key).is_some_and(|h| json_contains(h, value))),
        _ => have == want,
    }
}

fn dotted<'a>(value: &'a Json, path: &str) -> Option<&'a Json> {
    path.split('.').try_fold(value, |node, part| node.get(part))
}

fn check_key(def: &HarnessDef, have: &Json, key: &str, want: &Json) -> Result<(), String> {
    let ok = if let Some(field) = key.strip_suffix("_absent") {
        let present: Vec<&str> = want
            .as_array()
            .expect("an *_absent list")
            .iter()
            .map(|path| path.as_str().expect("a dotted path"))
            .filter(|path| dotted(&have[field], path).is_some())
            .collect();
        present.is_empty()
    } else {
        match key {
            "args_contains" => want
                .as_array()
                .expect("args_contains list")
                .iter()
                .all(|arg| def.args.iter().any(|have| Some(have.as_str()) == arg.as_str())),
            "session_new_meta" | "env" | "env_json" => json_contains(&have[key], want),
            "prep_steps" => {
                let notes: Vec<Json> = def.prep.iter().map(|step| Json::from(step.note.clone())).collect();
                Json::Array(notes) == *want
            }
            "session_files" => {
                let want = want.as_array().expect("session_files list");
                let paths: Vec<&str> = def.session_files.iter().map(|file| file.path.as_str()).collect();
                let want_paths: Vec<&str> = want.iter().map(|file| file["path"].as_str().expect("path")).collect();
                paths == want_paths
                    && want.iter().zip(&def.session_files).all(|(want, file)| {
                        want["contains"]
                            .as_array()
                            .expect("contains list")
                            .iter()
                            .all(|piece| file.content.contains(piece.as_str().expect("a fragment")))
                    })
            }
            _ => {
                assert!(have.get(key).is_some(), "{}: the contract key {key} is not a definition field", def.name);
                have[key] == *want
            }
        }
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{}.{key}: want {want}, have {}", def.name, have.get(key.trim_end_matches("_absent")).unwrap_or(&Json::Null)))
    }
}

#[test]
fn contract_harness_defs_official() {
    let doc = contract_yaml("harness/defs.yaml");
    let official = official();
    let globals = &doc["globals"];
    assert_eq!(
        Some(official.idle_close_minutes()),
        globals["idle_close_minutes"].as_u64(),
        "globals.idle_close_minutes"
    );
    assert_eq!(official.quota_rules(), strings(&globals["quota_rules"]), "globals.quota_rules");
    assert_eq!(
        official.policy_refusal_rules(),
        strings(&globals["policy_refusal_rules"]),
        "globals.policy_refusal_rules"
    );

    let harnesses = doc["harnesses"].as_mapping().expect("harnesses mapping");
    let want: BTreeSet<&str> = harnesses.keys().map(|name| name.as_str().expect("harness name")).collect();
    let have: BTreeSet<&str> = official.harnesses().map(|def| def.name.as_str()).collect();
    assert_eq!(have, want, "the embedded official defines exactly the contract's Harnesses");

    let mut failures = Vec::new();
    for (name, keys) in harnesses {
        let def = official.harness(name.as_str().expect("harness name")).expect("checked above");
        let have = serde_json::to_value(def).expect("encode the definition");
        for (key, value) in keys.as_mapping().expect("harness keys") {
            let key = key.as_str().expect("key");
            let want: Json = serde_json::to_value(value).expect("contract value as JSON");
            if let Err(why) = check_key(def, &have, key, &want) {
                failures.push(why);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn contract_official_quota_rules_cover_claude_codex_antigravity_and_overload() {
    let official = official();
    let compiled: Vec<regex::Regex> = official
        .quota_rules()
        .iter()
        .map(|rule| regex::Regex::new(rule).expect("valid quota regex"))
        .collect();
    let matches = |line: &str| compiled.iter().any(|re| re.is_match(line));

    assert!(matches("You've hit your usage limit · resets 5pm"));
    assert!(matches("You’ve reached your weekly limit"));
    assert!(matches(r#"RPC -32603: {"codexErrorInfo":"usageLimitExceeded"}"#));
    assert!(matches("error: usage_limit_exceeded on current plan"));
    assert!(matches("Individual quota reached for gemini-4-neon"));
    assert!(matches("status: RESOURCE_EXHAUSTED (429)"));
    assert!(matches(r#"{"type":"error","error":{"type":"rate_limit_error"}}"#));
    assert!(matches(r#"{"type":"error","error":{"type":"overloaded_error"}}"#));
    assert!(matches("API Error: 529 Overloaded"));
    assert!(!matches("normal build completed in 12s with 0 warnings"));
}

#[test]
fn contract_official_policy_refusal_rules_cover_safety_false_positives() {
    let official = official();
    let compiled: Vec<regex::Regex> = official
        .policy_refusal_rules()
        .iter()
        .map(|rule| regex::Regex::new(rule).expect("valid policy refusal regex"))
        .collect();
    let matches = |line: &str| compiled.iter().any(|re| re.is_match(line));

    assert!(matches("error: blocked by cyber_policy on low-level packet parser analysis"));
    assert!(matches("I'm sorry, but I cannot assist with reverse engineering binary protocols."));
    assert!(matches("This request violates OpenAI usage policies."));
    assert!(matches("Codex 触发安全策略，拒绝继续执行该任务"));
    assert!(!matches("implemented challenge-response auth handler and unit tests"));
}

#[test]
fn contract_harness_defs_invalid_cases() {
    let doc = contract_yaml("harness/defs.yaml");
    let base = official();
    let file = "harnesses/invalid.yaml";
    let mut failures = Vec::new();
    for case in doc["invalid_cases"].as_sequence().expect("invalid_cases list") {
        let id = case["id"].as_str().expect("case id");
        let mut def = Mapping::new();
        def.insert("version".into(), 1.into());
        def.insert("program".into(), "x".into());
        def.insert("args".into(), Value::Sequence(Vec::new()));
        for (key, value) in case["def"].as_mapping().expect("def mapping") {
            def.insert(key.clone(), value.clone());
        }
        let mut files = base.files().clone();
        files.insert(
            file.to_string(),
            serde_yaml::to_string(&def).expect("encode the definition").into_bytes(),
        );
        let want_key = case["expect"]["key"].as_str().expect("expect.key");
        let want_code = case["expect"]["code"].as_str().expect("expect.code");
        match Official::from_files(files) {
            Ok(_) => failures.push(format!("{id}: accepted")),
            Err(errors) => {
                let hit = errors
                    .iter()
                    .any(|e| e.file == format!("official/{file}") && e.key == want_key && e.code == want_code);
                if !hit {
                    failures.push(format!("{id}: want {want_code} at {want_key}, got {errors:#?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
