use std::collections::BTreeMap;

use ail_config::{GoalNode, TemplateRef, UNKNOWN_TEMPLATE};
use serde_json::json;

use super::dispatch::{NewGoal, NewWorkflow, catalog, insert_goal, insert_workflow, project_client, runnable, start};
use super::{INVALID_PLAYBOOK_INPUT, OrchestrationReply, PLAYBOOK};
use crate::command::{Outcome, Reply};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::sessions::{Note, Refs, record};

fn laid_out<'t>(reference: &TemplateRef, nodes: &'t [GoalNode]) -> Result<Vec<&'t GoalNode>, EngineError> {
    let mut placed: Vec<&GoalNode> = Vec::with_capacity(nodes.len());
    while placed.len() < nodes.len() {
        let is_placed = |id: &str| placed.iter().any(|node| node.id == id);
        let ready: Vec<&GoalNode> = nodes
            .iter()
            .filter(|node| !is_placed(&node.id) && node.depends_on.iter().all(|dep| is_placed(dep)))
            .collect();
        if ready.is_empty() {
            let stuck: Vec<&str> = nodes
                .iter()
                .filter(|node| !is_placed(&node.id))
                .map(|node| node.id.as_str())
                .collect();
            return Err(EngineError::new(
                INVALID_ARGUMENT,
                format!("goal template {reference} has nodes {stuck:?} whose depends_on never resolves"),
            ));
        }
        placed.extend(ready);
    }
    Ok(placed)
}

pub(super) fn create(ctx: &Ctx<'_>, goal: NewGoal) -> Result<Outcome, EngineError> {
    if goal.request.is_some() {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            "a Playbook goal takes inputs, not a request",
        ));
    }
    let template = goal
        .template
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, "a Playbook goal names its goal template"))?;
    let catalog = catalog(ctx)?;
    let reference = TemplateRef::parse(&template)
        .ok_or_else(|| EngineError::new(INVALID_ARGUMENT, format!("template {template:?} is not owner/name")))?;
    let template = catalog
        .goal(&reference)
        .ok_or_else(|| EngineError::new(UNKNOWN_TEMPLATE, format!("no goal template {reference}")))?;
    let refused = |message: String| {
        EngineError::new(INVALID_PLAYBOOK_INPUT, message).with_details(json!({ "template": reference.to_string() }))
    };
    let inputs = goal
        .inputs
        .ok_or_else(|| refused("a Playbook goal needs inputs".to_string()))?;
    template.check_input(&inputs).map_err(refused)?;
    let mut nodes = Vec::with_capacity(template.nodes.len());
    for node in laid_out(&reference, &template.nodes)? {
        let workflow = catalog
            .workflow(&node.workflow)
            .ok_or_else(|| EngineError::new(UNKNOWN_TEMPLATE, format!("no workflow template {}", node.workflow)))?;
        runnable(ctx, &catalog, &goal.project, workflow)?;
        nodes.push((node, workflow));
    }
    project_client(ctx, &goal.project)?;
    let title = goal.title;
    let goal_id = insert_goal(ctx, PLAYBOOK, &title, Some((&reference.to_string(), &inputs)))?;
    let mut notes = vec![Note::GoalCreated {
        goal_id: goal_id.clone(),
        kind: PLAYBOOK.to_string(),
        project: goal.project.clone(),
        template: reference.to_string(),
        input_valid: true,
    }];
    record(
        ctx,
        "goal.created",
        Refs {
            goal: Some(&goal_id),
            project: Some(&goal.project),
            ..Refs::default()
        },
        &format!("Playbook goal {goal_id} from {reference}"),
        json!({ "template": reference.to_string(), "inputs": inputs, "title": title }),
    )?;
    let request = inputs.to_string();
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    let mut workflow_ids = Vec::with_capacity(nodes.len());
    for (node, workflow) in &nodes {
        let depends_on: Vec<String> = node.depends_on.iter().map(|dep| ids[dep.as_str()].clone()).collect();
        let workflow_id = insert_workflow(
            ctx,
            &mut notes,
            NewWorkflow {
                goal_id: &goal_id,
                project: &goal.project,
                parent: None,
                module_name: None,
                intent: &node.id,
                template: workflow,
                scope: None,
                task_id: None,
                title: &node.id,
                request: &request,
                depends_on: &depends_on,
                basis: &[],
                target_paths: &[],
                replaces: None,
            },
        )?;
        ids.insert(&node.id, workflow_id.clone());
        workflow_ids.push(workflow_id);
    }
    let mut effects = Vec::new();
    let mut session_ids = Vec::new();
    for (node, _) in nodes.iter().filter(|(node, _)| node.depends_on.is_empty()) {
        session_ids.extend(start(ctx, &mut notes, &mut effects, &ids[node.id.as_str()], "created")?);
    }
    Ok(Outcome::with_effects(
        Reply::Orchestration(OrchestrationReply::GoalCreated {
            goal_id,
            workflow_ids,
            session_ids,
            notes,
        }),
        effects,
    ))
}
