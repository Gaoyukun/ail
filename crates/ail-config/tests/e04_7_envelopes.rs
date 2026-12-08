mod support;

use ail_config::{
    CFG_FILE, CONFIG_SCHEMA, Catalog, CfgRecords, ConfigError, DUPLICATE_NAME, HarnessBinding, OFFICIAL,
    Permission, PluginEnvelope, Role, TemplateRef, UNKNOWN_PROJECT, check_cfg,
};

const MAIN: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: pc}
";

const TOOLS: &str = "version: 1
roles:
  - {name: writer, prompt: prompts/writer.md, permissions: [workspace_read, workspace_write, report_present]}
";

fn envelope(project: &str, permissions: &[&str]) -> PluginEnvelope {
    PluginEnvelope {
        project: project.to_string(),
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
    }
}

fn build(envelopes: Vec<PluginEnvelope>) -> Result<Catalog, Vec<ConfigError>> {
    let bindings: Vec<HarnessBinding> =
        serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml");
    Catalog::build(
        &support::official(),
        support::snapshot(
            "pc",
            &[
                ("main/.ail/main.yaml", MAIN),
                ("tools/.ail/plugin.yaml", TOOLS),
                ("tools/.ail/prompts/writer.md", "写文档。"),
            ],
        ),
        CfgRecords {
            bindings,
            envelopes,
            ..CfgRecords::default()
        },
        &["pc".to_string()],
    )
}

fn writer(catalog: &Catalog) -> Vec<Permission> {
    catalog
        .role(&TemplateRef::new("tools", "writer"))
        .expect("tools/writer")
        .permissions
        .clone()
}

fn official_roles(catalog: &Catalog) -> Vec<Role> {
    catalog.roles().filter(|role| role.owner == OFFICIAL).cloned().collect()
}

fn refused(errors: &[ConfigError]) -> Vec<(&str, &str, &str)> {
    errors
        .iter()
        .map(|e| (e.file.as_str(), e.key.as_str(), e.code.as_str()))
        .collect()
}

#[test]
fn e04_7_envelope_narrows_plugin_roles_to_the_intersection_and_spares_official() {
    let plain = build(Vec::new()).unwrap_or_else(|errors| panic!("{errors:#?}"));
    assert_eq!(
        writer(&plain),
        [Permission::WorkspaceRead, Permission::WorkspaceWrite, Permission::ReportPresent],
        "without an envelope the role keeps what it declares"
    );

    let narrowed = build(vec![envelope("tools", &["workspace_read", "report_present", "observe_detail"])])
        .unwrap_or_else(|errors| panic!("{errors:#?}"));
    assert_eq!(writer(&narrowed), [Permission::WorkspaceRead, Permission::ReportPresent]);
    assert_eq!(
        narrowed
            .resolve_binding("main", &TemplateRef::new("tools", "writer"))
            .expect("binding")
            .harness,
        "claude"
    );
    assert!(!official_roles(&narrowed).is_empty(), "official ships roles");
    assert_eq!(official_roles(&narrowed), official_roles(&plain), "official roles are untouched");

    let empty = build(vec![envelope("tools", &[])]).unwrap_or_else(|errors| panic!("{errors:#?}"));
    assert_eq!(writer(&empty), Vec::<Permission>::new(), "an empty envelope leaves the plugin's roles nothing");

    let restored = build(Vec::new()).unwrap_or_else(|errors| panic!("{errors:#?}"));
    assert_eq!(writer(&restored), writer(&plain), "dropping the envelope restores the declared permissions");
}

#[test]
fn e04_7_envelope_refuses_unknown_and_non_plugin_projects_and_unknown_permissions() {
    let cases: [(&str, Vec<PluginEnvelope>, &str, &str); 6] = [
        ("unknown project", vec![envelope("ghost", &["workspace_read"])], "plugin_envelopes[ghost].project", UNKNOWN_PROJECT),
        ("official is no project", vec![envelope(OFFICIAL, &[])], "plugin_envelopes[official].project", UNKNOWN_PROJECT),
        ("main project", vec![envelope("main", &["workspace_read"])], "plugin_envelopes[main].project", CONFIG_SCHEMA),
        ("repo project", vec![envelope("app", &["workspace_read"])], "plugin_envelopes[app].project", CONFIG_SCHEMA),
        (
            "unknown permission",
            vec![envelope("tools", &["workspace_read", "teleport"])],
            "plugin_envelopes[tools].permissions[1]",
            CONFIG_SCHEMA,
        ),
        (
            "listed twice",
            vec![envelope("tools", &["workspace_read"]), envelope("tools", &[])],
            "plugin_envelopes[tools]",
            DUPLICATE_NAME,
        ),
    ];
    for (name, envelopes, key, code) in cases {
        let errors = build(envelopes).err().unwrap_or_else(|| panic!("{name}: the catalog builds"));
        assert_eq!(refused(&errors), [(CFG_FILE, key, code)], "{name}");
    }

    let cfg = CfgRecords {
        envelopes: vec![envelope("tools", &["workspace_read"])],
        ..CfgRecords::default()
    };
    let errors = check_cfg(&support::official(), &cfg, &["pc".to_string()], &[]);
    assert_eq!(
        refused(&errors),
        [(CFG_FILE, "plugin_envelopes[tools].project", UNKNOWN_PROJECT)],
        "with no configuration accepted no plugin is registered"
    );
}
