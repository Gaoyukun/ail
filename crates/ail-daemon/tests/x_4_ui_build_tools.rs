use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ail_daemon::{check_built, node_supported, npm_registry, strip_ansi};
use serde_json::Value;

const TOOLS: [&str; 2] = ["vite", "@vitejs/plugin-react"];

fn package(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()))
}

#[test]
fn x_4_the_builder_depends_on_vite_alone_at_the_shells_versions() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let builder = package(&crate_dir.join("ui-builder").join("package.json"));
    let web = package(&crate_dir.join("../../web/package.json"));
    let names: Vec<&String> = builder["dependencies"].as_object().expect("dependencies").keys().collect();
    let mut wanted = TOOLS.to_vec();
    wanted.sort_unstable();
    assert_eq!(names, wanted, "crates/ail-daemon/ui-builder/package.json depends on vite and its React plugin only");
    for tool in TOOLS {
        let version = &builder["dependencies"][tool];
        assert!(version.is_string(), "{tool}: {version}");
        assert_eq!(version, &web["devDependencies"][tool], "{tool} is the version web/package.json builds the shell with");
    }
    let lock = package(&crate_dir.join("ui-builder").join("package-lock.json"));
    assert_eq!(lock["packages"][""]["dependencies"], builder["dependencies"], "package-lock.json follows package.json");
    for runtime in ["react", "react-dom"] {
        assert!(lock["packages"][format!("node_modules/{runtime}")].is_null(), "the builder installs no {runtime}");
    }
}

fn built(files: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    files
        .iter()
        .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
        .collect()
}

#[test]
fn x_4_built_plugins_import_only_relative_paths_and_the_five_shared_names() {
    let clean = built(&[
        (
            "entry.js",
            "import { useState } from \"react\";\nimport { jsx } from \"react/jsx-runtime\";\nimport * as dom from 'react-dom';\n\
             import { createRoot } from \"react-dom/client\";\nimport { useWorld } from \"@ail/ui-sdk\";\nimport \"./chunk-a.js\";\n\
             export { helper } from \"../shared/helper.js\";\nconst lazy = () => import(\"./chunk-b.js\");\n\
             const text = \"import from 'Excel' and from \\\"https://example.com\\\"\";\nconst re = /from \"x\"/g;\n\
             // import \"left-pad\";\n/* export * from \"lodash\"; */\nconst quote = `from \"y\" ${import.meta.url}`;\n\
             const ratio = 4 / 2 / 1;\nexport function register() { return { lazy, text, re, quote, ratio, useState, jsx, dom, createRoot, useWorld }; }\n",
        ),
        ("style.css", "@import \"https://example.com/x.css\";"),
        ("chunk-a.js", "export const a = { from: \"left-pad\" };"),
    ]);
    assert_eq!(check_built(&clean), Ok(()));

    for (name, file, text, hits) in [
        (
            "react runtime",
            "entry.js",
            "const internals = React.__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE;",
            vec!["entry.js carries the React runtime (__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE)"],
        ),
        (
            "react-dom runtime",
            "entry.js",
            "var dom = ReactDOM.__DOM_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE;",
            vec!["entry.js carries the React runtime (__DOM_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE)"],
        ),
        (
            "react-dom build",
            "chunk.mjs",
            "//#region node_modules/react-dom/cjs/react-dom-client.production.js\nvar x = 1;",
            vec!["chunk.mjs carries the React runtime (react-dom-client.production)"],
        ),
        (
            "sdk runtime",
            "entry.js",
            "export const __AIL_UI_SDK_RUNTIME__ = true;",
            vec!["entry.js carries the @ail/ui-sdk runtime (__AIL_UI_SDK_RUNTIME__)"],
        ),
        (
            "bare import",
            "entry.js",
            "import pad from \"left-pad\";\nexport * from 'lodash/fp';\nconst later = import ( \"react-dom/server\" );",
            vec![
                "entry.js imports \"left-pad\"",
                "entry.js imports \"lodash/fp\"",
                "entry.js imports \"react-dom/server\"",
            ],
        ),
        (
            "remote import",
            "entry.js",
            "import \"https://cdn.example.com/a.js\";\nimport b from \"http://cdn.example.com/b.js\";\nimport(\"//cdn.example.com/c.js\");",
            vec![
                "entry.js imports \"https://cdn.example.com/a.js\"",
                "entry.js imports \"http://cdn.example.com/b.js\"",
                "entry.js imports \"//cdn.example.com/c.js\"",
            ],
        ),
        (
            "absolute import",
            "entry.js",
            "import \"/assets/react-runtime.js\";",
            vec!["entry.js imports \"/assets/react-runtime.js\""],
        ),
    ] {
        let reason = check_built(&built(&[(file, text)])).expect_err(name);
        for hit in hits {
            assert!(reason.contains(hit), "{name}: {reason}");
        }
        assert!(
            reason.ends_with("a built UI plugin imports only relative paths and react, react/jsx-runtime, react-dom, react-dom/client, @ail/ui-sdk from the shell"),
            "{name}: {reason}"
        );
    }
    assert_eq!(check_built(&built(&[("notes.txt", "import \"left-pad\";")])), Ok(()));
}

#[test]
fn x_4_node_versions_vite_takes() {
    for (version, ok) in [
        ("v18.20.4", false),
        ("v20.18.1", false),
        ("v20.19.0", true),
        ("v21.7.3", false),
        ("v22.11.0", false),
        ("v22.12.0", true),
        ("v24.18.0", true),
        ("", false),
        ("garbage", false),
    ] {
        assert_eq!(node_supported(version), ok, "{version}");
    }
}

#[test]
fn x_4_registries_with_credentials_are_refused_without_them() {
    assert_eq!(npm_registry(None).unwrap(), "https://registry.npmjs.org");
    assert_eq!(
        npm_registry(Some("https://registry.example/npm/".into())).unwrap(),
        "https://registry.example/npm/"
    );
    let refused = npm_registry(Some("https://ail-user:not-a-real-secret@registry.example/npm/".into())).unwrap_err();
    assert_eq!(refused.code, "UI_REGISTRY_INVALID");
    assert_eq!(
        refused.message,
        "npm_config_registry in the Daemon's environment carries credentials (https://…@registry.example); give the address without them"
    );
    assert!(npm_registry(Some("registry.example".into())).is_err());
}

#[test]
fn x_4_colour_codes_are_taken_out() {
    assert_eq!(
        strip_ansi(
            "\u{1b}[31m[builtin:vite-transform] \u{1b}[0m\u{1b}[38;5;246m╭\u{1b}[0m─[ src/index.tsx:62:29 ]\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\"
        ),
        "[builtin:vite-transform] ╭─[ src/index.tsx:62:29 ]link"
    );
}
