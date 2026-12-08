#[path = "../check.rs"]
mod check;

const MAP: &str = r#"<script type="importmap">{"imports":{"react":"/assets/react.js","react/jsx-runtime":"/assets/jsx.js","react-dom":"/assets/dom.js","react-dom/client":"/assets/client.js","@ail/ui-sdk":"/assets/sdk.js"}}</script>"#;
const MODULE: &str = r#"<script type="module" crossorigin src="/assets/index.js"></script>"#;
const PRELOAD: &str = r#"<link rel="modulepreload" crossorigin href="/assets/react-runtime.js">"#;
const PATHS: [&str; 3] = ["index.html", "static/sdk.js", "assets/index.js"];

fn page(head: &str, body: &str) -> String {
    format!("<!doctype html>\n<html lang=\"zh\">\n  <head>\n    <meta charset=\"utf-8\" />\n{head}\n  </head>\n  <body>{body}</body>\n</html>\n")
}

fn checked(html: &str) -> Result<(), String> {
    check::check_shell(&PATHS, Some(html.as_bytes()))
}

#[test]
fn x_4_a_shell_whose_import_map_leads_its_head_passes() {
    for html in [
        page(&format!("{MAP}\n{MODULE}\n{PRELOAD}"), ""),
        page(&format!("<!-- {MODULE} -->\n{MAP}\n{MODULE}"), ""),
        page(
            &format!("<script>const fake = '<script type=\"module\" src=\"/x.js\"></script>';</script>\n{MAP}\n{MODULE}"),
            "",
        ),
        page(&format!("<link rel=\"icon\" href=\"/i.png\">\n{MAP}\n{MODULE}"), "")
            .replace("type=\"importmap\"", "TYPE='importmap'")
            .replace("<head>", "<HEAD>"),
    ] {
        assert_eq!(checked(&html), Ok(()), "{html}");
    }
}

#[test]
fn x_4_a_shell_build_without_a_leading_import_map_fails() {
    let empty_map = r#"<script type="importmap">   </script>"#;
    let linked_map = r#"<script type="importmap" src="/assets/map.json">{"imports":{}}</script>"#;
    let missing_sdk = MAP.replace(r#","@ail/ui-sdk":"/assets/sdk.js""#, "");
    for (name, html, reason) in [
        (
            "no import map",
            page(MODULE, ""),
            "index.html: it has no <script type=\"importmap\">",
        ),
        (
            "commented-out import map",
            page(&format!("<!-- {MAP} -->\n{MODULE}"), ""),
            "index.html: it has no <script type=\"importmap\">",
        ),
        (
            "two import maps",
            page(&format!("{MAP}\n{MAP}\n{MODULE}"), ""),
            "index.html: it has 2 <script type=\"importmap\"> elements; exactly one is allowed",
        ),
        (
            "import map with src",
            page(&format!("{linked_map}\n{MODULE}"), ""),
            "index.html: its <script type=\"importmap\"> has a src attribute; the import map is written inline",
        ),
        (
            "empty import map",
            page(&format!("{empty_map}\n{MODULE}"), ""),
            "index.html: its <script type=\"importmap\"> is empty",
        ),
        (
            "module script first",
            page(&format!("{MODULE}\n{MAP}"), ""),
            "index.html: a <script type=\"module\"> comes before the <script type=\"importmap\">; the import map precedes every module script and modulepreload link",
        ),
        (
            "modulepreload first",
            page(&format!("{PRELOAD}\n{MAP}\n{MODULE}"), ""),
            "index.html: a <link rel=\"modulepreload\"> comes before the <script type=\"importmap\">; the import map precedes every module script and modulepreload link",
        ),
        (
            "import map in the body",
            page(MODULE, MAP),
            "index.html: its <script type=\"importmap\"> is not inside <head>",
        ),
        (
            "a bare name missing",
            page(&format!("{missing_sdk}\n{MODULE}"), ""),
            "index.html: its import map does not map @ail/ui-sdk; it maps all of react, react/jsx-runtime, react-dom, react-dom/client, @ail/ui-sdk",
        ),
        (
            "unclosed comment",
            page(&format!("{MAP}\n<!-- {MODULE}"), ""),
            "index.html: an HTML comment <!-- is never closed",
        ),
    ] {
        assert_eq!(checked(&html), Err(reason.to_string()), "{name}: {html}");
    }
}

#[test]
fn x_4_a_shell_build_without_its_files_fails() {
    let html = page(&format!("{MAP}\n{MODULE}"), "");
    for (name, paths, index, reason) in [
        ("no index.html", vec!["static/sdk.js", "assets/index.js"], None, "it has no index.html"),
        ("no sdk.js", vec!["index.html", "assets/index.js"], Some(html.as_bytes()), "it has no static/sdk.js"),
        (
            "no assets script",
            vec!["index.html", "static/sdk.js", "assets/deep/index.js", "assets/index.css"],
            Some(html.as_bytes()),
            "it has no assets/*.js",
        ),
    ] {
        assert_eq!(check::check_shell(&paths, index), Err(reason.to_string()), "{name}");
    }
}
