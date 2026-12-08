use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ail_desk::{Desk, DeskConfig, Plane};
use ail_proto::{FAMILIES, types};
use ail_testkit::{contract_yaml, http_get, repo_root, temp_dir, write_desk_toml};
use regex::Regex;
use serde_json::Value;

const DESK_TOML: &str = "[listen]\ncontrol = [\"127.0.0.1:0\"]\njoin = [\"127.0.0.1:0\"]\n";
const SHARED: [&str; 5] = ["react", "react/jsx-runtime", "react-dom", "react-dom/client", "@ail/ui-sdk"];

fn architecture_families() -> Vec<String> {
    let path = repo_root().join(".ail").join("spec").join("architecture.md");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let section = text
        .split("\n## ")
        .find(|part| part.starts_with("4. "))
        .expect("architecture.md section 4");
    let row = Regex::new(r"(?m)^\| `([a-z_]+)` ").expect("row regex");
    row.captures_iter(section).map(|caps| caps[1].to_string()).collect()
}

#[test]
fn g5_top_level_families_are_exactly_the_six_of_architecture_section_4() {
    let documented = architecture_families();
    assert_eq!(documented.len(), 6, "{documented:?}");
    assert_eq!(FAMILIES.to_vec(), documented, "ail-proto registers the documented families");
    let contract = contract_yaml("proto/families.yaml");
    let listed: Vec<&str> = contract["families"]
        .as_mapping()
        .expect("families map")
        .keys()
        .map(|key| key.as_str().expect("family name"))
        .collect();
    assert_eq!(listed, FAMILIES.to_vec(), "families.yaml lists the same six");
    let used: BTreeSet<&str> = types().map(|ty| ty.fam).collect();
    let six: BTreeSet<&str> = FAMILIES.into_iter().collect();
    assert_eq!(used, six, "every registered type belongs to one of the six");
}

fn external(reference: &str) -> bool {
    let lower = reference.to_ascii_lowercase();
    lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("//")
}

fn resolve(base: &str, reference: &str) -> Option<String> {
    let reference = reference.split(['?', '#']).next().unwrap_or_default();
    if reference.is_empty() || reference.starts_with("data:") || reference.starts_with("blob:") {
        return None;
    }
    if reference.starts_with('/') {
        return Some(reference.to_string());
    }
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for part in reference.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

struct Scanners {
    html: Regex,
    css: Regex,
    js: Regex,
    json: Regex,
}

impl Scanners {
    fn new() -> Scanners {
        Scanners {
            html: Regex::new(r#"(?i)\b(?:src|href)\s*=\s*["']([^"']+)["']"#).expect("html regex"),
            css: Regex::new(r#"url\(\s*["']?([^"')]+)["']?\s*\)|@import\s+["']([^"']+)["']"#).expect("css regex"),
            js: Regex::new(r#"(?:\bimport\s*\(\s*|\bfrom\s*|\bimport\s+)["']([^"']+)["']"#).expect("js regex"),
            json: Regex::new(r#""src"\s*:\s*"([^"]+)""#).expect("json regex"),
        }
    }

    fn references(&self, path: &str, body: &str) -> Vec<(String, bool)> {
        let (regex, kind) = match path.rsplit('.').next() {
            Some("css") => (&self.css, "css"),
            Some("js") | Some("mjs") => (&self.js, "js"),
            Some("json") | Some("webmanifest") => (&self.json, "json"),
            _ if path == "/" || path.ends_with(".html") => (&self.html, "html"),
            _ => return Vec::new(),
        };
        regex
            .captures_iter(body)
            .filter_map(|caps| caps.iter().skip(1).flatten().next().map(|m| m.as_str().to_string()))
            .map(|reference| {
                let local = reference.starts_with('/') || reference.starts_with("./") || reference.starts_with("../");
                let followed = kind != "js" || local;
                (reference, followed)
            })
            .collect()
    }
}

fn import_map(index: &str) -> BTreeMap<String, String> {
    let script = Regex::new(r#"(?s)<script type="importmap">(.*?)</script>"#).expect("import map regex");
    let maps: Vec<&str> = script.captures_iter(index).map(|caps| caps.get(1).expect("body").as_str()).collect();
    assert_eq!(maps.len(), 1, "index.html has one import map: {index}");
    let map: Value = serde_json::from_str(maps[0]).unwrap_or_else(|e| panic!("the import map is not JSON ({e}): {}", maps[0]));
    let imports = map["imports"].as_object().unwrap_or_else(|| panic!("the import map has no imports: {map}"));
    imports
        .iter()
        .map(|(name, target)| (name.clone(), target.as_str().unwrap_or_else(|| panic!("{name} maps to {target}")).to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn g5_embedded_shell_references_only_resources_served_from_the_binary() {
    let root = temp_dir();
    let desk_dir = root.path().join("desk");
    write_desk_toml(&desk_dir, DESK_TOML);
    let mut config = DeskConfig::load(&desk_dir, "dev-g5-offline").expect("load desk.toml");
    let ui = ail_cli::embedded_ui();
    let kit: Vec<String> = ui
        .shell
        .as_ref()
        .expect("the embedded shell")
        .keys()
        .filter(|path| path.starts_with("static/kit/"))
        .map(|path| format!("/plugins/shell/{path}"))
        .collect();
    assert!(!kit.is_empty(), "the shell embeds the report kit under static/kit/");
    config.ui = ui;
    let desk = Desk::start(config).await.expect("start the desk");
    let addr = desk.addrs(Plane::Control)[0];
    let scanners = Scanners::new();

    let index = http_get(addr, "/").await;
    assert_eq!(index.status, 200, "{}", index.body);
    let mapped = import_map(&index.body);
    let names: Vec<&str> = mapped.keys().map(String::as_str).collect();
    for name in SHARED {
        assert!(names.contains(&name), "the import map maps {name}: {mapped:?}");
    }
    for (name, target) in &mapped {
        assert!(
            target.starts_with('/') && !target.starts_with("//"),
            "{name} maps to {target}, not a path of this origin"
        );
    }

    let mut queue: VecDeque<String> = ["/".to_string(), "/plugins/shell/static/sdk.js".to_string()]
        .into_iter()
        .chain(mapped.into_values())
        .chain(kit)
        .collect();
    let mut seen: BTreeSet<String> = queue.iter().cloned().collect();
    let mut externals = Vec::new();
    let mut missing = Vec::new();
    while let Some(path) = queue.pop_front() {
        let response = http_get(addr, &path).await;
        if response.status != 200 {
            missing.push(format!("{path} -> {}", response.status));
            continue;
        }
        for (reference, followed) in scanners.references(&path, &response.body) {
            if external(&reference) {
                externals.push(format!("{path} references {reference}"));
                continue;
            }
            let Some(target) = resolve(if path == "/" { "/index.html" } else { &path }, &reference).filter(|_| followed) else {
                continue;
            };
            if seen.insert(target.clone()) {
                queue.push_back(target);
            }
        }
    }
    assert!(externals.is_empty(), "the embedded shell references outside addresses: {externals:#?}");
    assert!(missing.is_empty(), "referenced resources the binary does not serve: {missing:#?}");
    assert!(seen.iter().any(|path| path.starts_with("/assets/") && path.ends_with(".js")), "{seen:?}");
    assert!(seen.iter().any(|path| path.ends_with(".css")), "{seen:?}");
    desk.shutdown().await.expect("shut down the desk");
}
