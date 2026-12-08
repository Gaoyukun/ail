use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use ail_cli::Cli;
use ail_daemon::Daemon;
use ail_desk::Desk;
use ail_store::{Store, StoreConfig};
use ail_testkit::{contract_text, contract_yaml, temp_dir};
use ail_tools::tool_specs;
use clap::CommandFactory;
use rusqlite::{Connection, OpenFlags};
use serde_yaml::Value;

const ZONES: [&str; 11] = [
    "link",
    "config",
    "web",
    "sessions",
    "orchestration",
    "harness",
    "tools",
    "worktree",
    "reports",
    "clients",
    "telemetry",
];
const KINDS: [&str; 3] = ["commands", "messages", "tools"];
const LINK_LAYER: [(&str, &str); 3] = [("link", "hello"), ("link", "ping"), ("link", "bye")];

type Entries = BTreeMap<String, String>;
type Lists = BTreeMap<&'static str, BTreeMap<String, &'static str>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Opt {
    name: String,
    value: bool,
    required: bool,
    positional: bool,
}

fn lists_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/g1_unimplemented")
}

fn text(value: &Value, what: &str) -> String {
    value.as_str().unwrap_or_else(|| panic!("{what} is not text: {value:?}")).to_string()
}

fn path_key(value: &Value, what: &str) -> String {
    value
        .as_sequence()
        .unwrap_or_else(|| panic!("{what} is not a list: {value:?}"))
        .iter()
        .map(|part| text(part, what))
        .collect::<Vec<_>>()
        .join(" ")
}

fn contract_commands() -> (Entries, BTreeMap<String, BTreeSet<Opt>>) {
    let doc = contract_yaml("cli/commands.yaml");
    let mut stages = Entries::new();
    let mut options = BTreeMap::new();
    for command in doc["commands"].as_sequence().expect("commands list") {
        let key = path_key(&command["path"], "a command path");
        let opts = command["options"]
            .as_sequence()
            .unwrap_or_else(|| panic!("{key}: options list"))
            .iter()
            .map(|opt| Opt {
                name: text(&opt["name"], "an option name"),
                value: opt["value"].as_bool() == Some(true),
                required: opt["required"].as_bool() == Some(true),
                positional: opt["positional"].as_bool() == Some(true),
            })
            .collect();
        stages.insert(key.clone(), text(&command["stage"], "a command stage"));
        options.insert(key, opts);
    }
    (stages, options)
}

fn contract_messages() -> (Entries, Vec<Value>) {
    let doc = contract_yaml("proto/families.yaml");
    let mut stages = Entries::new();
    let mut entries = Vec::new();
    for (fam, types) in doc["families"].as_mapping().expect("families map") {
        let fam = text(fam, "a family name");
        for entry in types.as_sequence().expect("a family's types") {
            let t = text(&entry["t"], "a type name");
            stages.insert(format!("{fam} {t}"), text(&entry["stage"], "a type stage"));
            let mut entry = entry.clone();
            entry["fam"] = Value::String(fam.clone());
            entries.push(entry);
        }
    }
    (stages, entries)
}

fn contract_tools() -> Entries {
    contract_yaml("mcp/tools.yaml")["tools"]
        .as_sequence()
        .expect("tools list")
        .iter()
        .map(|tool| (text(&tool["name"], "a tool name"), text(&tool["stage"], "a tool stage")))
        .collect()
}

fn read_lists() -> Lists {
    let dir = lists_dir();
    let mut found: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("list {}: {e}", dir.display()))
        .map(|entry| entry.expect("a list file").file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    let mut want: Vec<String> = ZONES.iter().map(|zone| format!("{zone}.yaml")).collect();
    want.sort();
    assert_eq!(found, want, "one unimplemented list per registration zone in {}", dir.display());
    let mut lists: Lists = KINDS.iter().map(|kind| (*kind, BTreeMap::new())).collect();
    for zone in ZONES {
        let path = dir.join(format!("{zone}.yaml"));
        let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let doc: Value = serde_yaml::from_str(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        let keys: Vec<String> = doc
            .as_mapping()
            .unwrap_or_else(|| panic!("{zone}.yaml is not a mapping"))
            .keys()
            .map(|key| text(key, "a list key"))
            .collect();
        assert_eq!(keys, KINDS, "{zone}.yaml has exactly the keys {KINDS:?}");
        for kind in KINDS {
            for item in doc[kind].as_sequence().unwrap_or_else(|| panic!("{zone}.yaml {kind} is not a list")) {
                let key = match kind {
                    "tools" => text(item, "a tool name"),
                    _ => path_key(item, &format!("{zone}.yaml {kind} item")),
                };
                let list = lists.get_mut(kind).expect("a kind");
                if let Some(other) = list.insert(key.clone(), zone) {
                    panic!("{kind} {key:?} is listed in both {other}.yaml and {zone}.yaml");
                }
            }
        }
    }
    lists
}

fn implemented_commands() -> BTreeMap<String, BTreeSet<Opt>> {
    fn walk(command: &clap::Command, path: Vec<String>, found: &mut BTreeMap<String, BTreeSet<Opt>>) {
        let subcommands: Vec<&clap::Command> =
            command.get_subcommands().filter(|sub| sub.get_name() != "help").collect();
        if subcommands.is_empty() {
            let options = command
                .get_arguments()
                .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
                .map(|arg| Opt {
                    name: match arg.get_long() {
                        Some(long) => format!("--{long}"),
                        None => arg
                            .get_value_names()
                            .and_then(|names| names.first())
                            .map(|name| name.to_string())
                            .unwrap_or_else(|| arg.get_id().as_str().to_uppercase()),
                    },
                    value: arg.get_action().takes_values(),
                    required: arg.is_required_set(),
                    positional: arg.is_positional(),
                })
                .collect();
            found.insert(path.join(" "), options);
            return;
        }
        for sub in subcommands {
            let mut next = path.clone();
            next.push(sub.get_name().to_string());
            walk(sub, next, found);
        }
    }
    let mut found = BTreeMap::new();
    walk(&Cli::command(), Vec::new(), &mut found);
    found
}

fn implemented_messages(entries: &[Value]) -> BTreeSet<String> {
    let desk: BTreeSet<(&str, &str)> = Desk::received_messages().into_iter().collect();
    let daemon: BTreeSet<(&str, &str)> = Daemon::received_messages().into_iter().collect();
    let link: BTreeSet<(&str, &str)> = LINK_LAYER.into_iter().collect();
    let entry = |fam: &str, t: &str| {
        entries
            .iter()
            .find(|entry| entry["fam"].as_str() == Some(fam) && entry["t"].as_str() == Some(t))
            .unwrap_or_else(|| panic!("{fam}.{t} is registered but not in proto/families.yaml"))
            .clone()
    };
    for (fam, t) in &desk {
        let dir = text(&entry(fam, t)["dir"], "dir");
        assert!(dir == "daemon->desk" || dir == "both", "the desk registers {fam}.{t}, which goes {dir}");
    }
    for (fam, t) in &daemon {
        let dir = text(&entry(fam, t)["dir"], "dir");
        assert!(dir == "desk->daemon" || dir == "both", "the daemon registers {fam}.{t}, which goes {dir}");
    }
    for (fam, t) in &link {
        entry(fam, t);
    }
    let received: BTreeSet<(String, String)> = entries
        .iter()
        .filter(|entry| entry["kind"].as_str() != Some("response"))
        .filter_map(|entry| {
            let fam = text(&entry["fam"], "fam");
            let t = text(&entry["t"], "t");
            let key = (fam.as_str(), t.as_str());
            let handled = link.contains(&key)
                || match text(&entry["dir"], "dir").as_str() {
                    "daemon->desk" => desk.contains(&key),
                    "desk->daemon" => daemon.contains(&key),
                    _ => desk.contains(&key) || daemon.contains(&key),
                };
            handled.then_some((fam, t))
        })
        .collect();
    let mut implemented: BTreeSet<String> = received.iter().map(|(fam, t)| format!("{fam} {t}")).collect();
    for entry in entries {
        if entry["kind"].as_str() != Some("request") {
            continue;
        }
        let fam = text(&entry["fam"], "fam");
        let t = text(&entry["t"], "t");
        if !received.contains(&(fam.clone(), t)) {
            continue;
        }
        if let Some(reply) = entry["reply"].as_str()
            && reply != "ok"
        {
            implemented.insert(format!("{fam} {reply}"));
        }
    }
    implemented
}

fn tables(conn: &Connection) -> BTreeSet<String> {
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .expect("prepare the table query");
    statement
        .query_map([], |row| row.get(0))
        .expect("query the tables")
        .collect::<Result<_, _>>()
        .expect("read the table names")
}

fn implemented_tables() -> BTreeSet<String> {
    let root = temp_dir();
    let data = root.path().join("data");
    drop(Store::open(StoreConfig::new(&data, "dev-g1-boundary")).expect("open a fresh store"));
    let conn = Connection::open_with_flags(data.join("desk.db"), OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open desk.db");
    tables(&conn)
}

fn contract_tables() -> BTreeSet<String> {
    let conn = Connection::open_in_memory().expect("an in-memory database");
    conn.execute_batch(&contract_text("storage/desk.sql")).expect("run storage/desk.sql");
    tables(&conn)
}

fn check_lists(kind: &str, stages: &Entries, lists: &Lists) -> BTreeSet<String> {
    for (key, zone) in &lists[kind] {
        let stage = stages
            .get(key)
            .unwrap_or_else(|| panic!("{zone}.yaml lists {kind} {key:?}, which the contract does not have"));
        assert_eq!(stage, "rc", "{zone}.yaml lists {kind} {key:?} of stage {stage}; only rc entries may wait");
    }
    stages.keys().filter(|key| !lists[kind].contains_key(*key)).cloned().collect()
}

fn assert_same(kind: &str, implemented: &BTreeSet<String>, want: &BTreeSet<String>) {
    let extra: Vec<&String> = implemented.difference(want).collect();
    let missing: Vec<&String> = want.difference(implemented).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "{kind}: implemented but listed as unimplemented or not in the contract: {extra:?}; \
         in the contract, not listed, but not implemented: {missing:?}"
    );
}

#[test]
fn g1_implemented_surface_equals_contract_minus_zone_lists() {
    let lists = read_lists();

    let (command_stages, command_options) = contract_commands();
    let want = check_lists("commands", &command_stages, &lists);
    let commands = implemented_commands();
    assert_same("commands", &commands.keys().cloned().collect(), &want);
    for key in &want {
        assert_eq!(commands[key], command_options[key], "the options of ail {key}");
    }

    let (message_stages, entries) = contract_messages();
    let want = check_lists("messages", &message_stages, &lists);
    assert_same("messages", &implemented_messages(&entries), &want);

    let want = check_lists("tools", &contract_tools(), &lists);
    let tools: BTreeSet<String> = tool_specs().into_iter().map(|spec| spec.name.to_string()).collect();
    assert_same("tools", &tools, &want);

    assert_same("desk.db tables", &implemented_tables(), &contract_tables());
}

#[test]
fn g1_zone_lists_hold_only_waiting_rc_entries() {
    let lists = read_lists();
    let (command_stages, _) = contract_commands();
    let (message_stages, _) = contract_messages();
    let tool_stages = contract_tools();
    for (kind, stages) in [("commands", &command_stages), ("messages", &message_stages), ("tools", &tool_stages)] {
        let m1: Vec<&String> = stages.iter().filter(|(_, stage)| stage.as_str() == "m1").map(|(key, _)| key).collect();
        for key in m1 {
            assert!(!lists[kind].contains_key(key), "{kind} {key:?} is due in m1 and may not wait in a list");
        }
    }
}
