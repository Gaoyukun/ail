mod clients;
mod config;
mod harness;
mod link;
mod orchestration;
mod reports;
mod sessions;
mod telemetry;
mod tools;
mod web;
mod worktree;

use std::collections::BTreeSet;

use crate::spec::ToolSpec;

pub fn tool_specs() -> Vec<ToolSpec> {
    let specs: Vec<ToolSpec> = [
        link::specs(),
        config::specs(),
        web::specs(),
        sessions::specs(),
        orchestration::specs(),
        harness::specs(),
        tools::specs(),
        worktree::specs(),
        reports::specs(),
        clients::specs(),
        telemetry::specs(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut names = BTreeSet::new();
    for spec in &specs {
        assert!(
            names.insert(spec.name),
            "the MCP tool {} is registered by more than one zone",
            spec.name
        );
    }
    specs
}
