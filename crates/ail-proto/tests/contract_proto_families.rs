use std::collections::BTreeSet;

use ail_proto::{CAPABILITIES, Dir, FAMILIES, Kind, lookup, types};
use ail_testkit::contract_yaml;

#[test]
fn contract_proto_families_registry_matches_every_entry() {
    let doc = contract_yaml("proto/families.yaml");
    let families = doc["families"].as_mapping().expect("families map");
    let names: Vec<&str> = families
        .keys()
        .map(|name| name.as_str().expect("family name"))
        .collect();
    assert_eq!(names, FAMILIES.to_vec(), "the six top-level families");

    let caps: Vec<&str> = doc["capabilities"]
        .as_sequence()
        .expect("capabilities list")
        .iter()
        .map(|cap| cap["name"].as_str().expect("capability name"))
        .collect();
    assert_eq!(caps, CAPABILITIES.to_vec());

    let mut listed = BTreeSet::new();
    for (fam, entries) in families {
        let fam = fam.as_str().expect("family name");
        for entry in entries.as_sequence().expect("entries list") {
            let t = entry["t"].as_str().expect("type name");
            listed.insert((fam, t));
            let ty = lookup(fam, t).unwrap_or_else(|| panic!("{fam}.{t} is not registered"));
            let dir = match entry["dir"].as_str().expect("dir") {
                "daemon->desk" => Dir::DaemonToDesk,
                "desk->daemon" => Dir::DeskToDaemon,
                "both" => Dir::Both,
                other => panic!("{fam}.{t}: unknown dir {other}"),
            };
            let kind = match entry["kind"].as_str().expect("kind") {
                "request" => Kind::Request,
                "response" => Kind::Response,
                "oneway" => Kind::Oneway,
                other => panic!("{fam}.{t}: unknown kind {other}"),
            };
            let flag = |key: &str| entry.get(key).is_some_and(|v| v.as_bool() == Some(true));
            assert_eq!(ty.dir, dir, "{fam}.{t} dir");
            assert_eq!(ty.kind, kind, "{fam}.{t} kind");
            assert_eq!(ty.reply, entry.get("reply").and_then(|r| r.as_str()), "{fam}.{t} reply");
            assert_eq!(ty.effect, flag("effect"), "{fam}.{t} effect");
            assert_eq!(ty.long, flag("long"), "{fam}.{t} long");
            assert_eq!(ty.cap, entry.get("cap").and_then(|c| c.as_str()), "{fam}.{t} cap");
        }
    }
    let registered: BTreeSet<(&str, &str)> = types().map(|ty| (ty.fam, ty.t)).collect();
    assert_eq!(registered, listed, "registered types equal the contract");
}
