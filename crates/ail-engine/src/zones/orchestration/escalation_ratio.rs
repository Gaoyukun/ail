use rusqlite::params;
use serde_json::{Map, Value, json};

use super::{EPIC, QueryRow};
use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};
use crate::zones::sessions::{Note, Refs, record};

const SNAPSHOT: &str = "goal.escalation_snapshot";
const FINISHED: [&str; 2] = ["completed", "terminated"];
const MODULES: &str = "SELECT json_group_array(module_name ORDER BY module_name) FROM \
     (SELECT DISTINCT module_name FROM workflows WHERE goal_id = ?1 AND role_class = 'module_owner')";
const MODULE: &str = "WITH owners AS (SELECT id FROM workflows \
                                     WHERE goal_id = ?1 AND role_class = 'module_owner' AND module_name = ?2), \
     architects AS (SELECT id FROM workflows WHERE goal_id = ?1 AND role_class = 'architect') \
     SELECT \
     (SELECT COUNT(*) FROM workflows WHERE role_class = 'worker' AND parent_workflow_id IN (SELECT id FROM owners)), \
     (SELECT COUNT(*) FROM events WHERE kind = 'workflow.blocked' AND target_workflow_id IN (SELECT id FROM owners)), \
     (SELECT json_group_array(summary ORDER BY id) FROM events WHERE kind = 'workflow.blocked' \
      AND target_workflow_id IN (SELECT id FROM architects) AND workflow_id IN (SELECT id FROM owners))";

fn strings(goal_id: &str, what: &str, text: &str) -> Result<Vec<String>, EngineError> {
    serde_json::from_str(text).map_err(|e| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("the {what} of goal {goal_id} read back as {text:?}, not a JSON list of strings: {e}"),
        )
    })
}

fn ratio(part: usize, whole: i64) -> Value {
    if whole == 0 { Value::Null } else { json!(part as f64 / whole as f64) }
}

fn by_module(conn: &impl QueryRow, goal_id: &str) -> Result<Map<String, Value>, EngineError> {
    let modules: String = conn.query_row(MODULES, params![goal_id], |row| row.get(0))?;
    let mut by_module = Map::new();
    for module in strings(goal_id, "module names", &modules)? {
        let (workers, child_blocked, reasons): (i64, i64, String) =
            conn.query_row(MODULE, params![goal_id, module], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let reasons = strings(goal_id, &format!("escalation reasons of module {module}"), &reasons)?;
        let escalated = reasons.len();
        by_module.insert(
            module,
            json!({
                "worker_count": workers,
                "child_blocked_count": child_blocked,
                "escalated_blocked_count": escalated,
                "blocked_escalation_ratio": ratio(escalated, child_blocked),
                "escalations_per_worker": ratio(escalated, workers),
                "reasons": reasons,
            }),
        );
    }
    Ok(by_module)
}

pub fn escalation_ratio(conn: &impl QueryRow, goal_id: &str) -> Result<Value, EngineError> {
    Ok(json!({ "by_module": by_module(conn, goal_id)? }))
}

fn summary(goal_id: &str, by_module: &Map<String, Value>) -> String {
    let modules: Vec<String> = by_module
        .iter()
        .map(|(module, stats)| {
            format!(
                "{module} escalated {} of {} child blocks over {} workers",
                stats["escalated_blocked_count"], stats["child_blocked_count"], stats["worker_count"]
            )
        })
        .collect();
    match modules.as_slice() {
        [] => format!("goal {goal_id} Module Owner blocked escalation: no modules"),
        _ => format!("goal {goal_id} Module Owner blocked escalation: {}", modules.join("; ")),
    }
}

pub(super) fn finished(ctx: &Ctx<'_>, notes: &mut Vec<Note>, goal_id: &str, to: &str) -> Result<(), EngineError> {
    if !FINISHED.contains(&to) {
        return Ok(());
    }
    let kind: String = ctx
        .tx
        .query_row("SELECT kind FROM goals WHERE id = ?1", params![goal_id], |row| row.get(0))?;
    if kind != EPIC {
        return Ok(());
    }
    let by_module = by_module(ctx.tx, goal_id)?;
    let summary = summary(goal_id, &by_module);
    notes.push(Note::GoalEscalationSnapshot {
        goal_id: goal_id.to_string(),
        by_module: Value::Object(by_module.clone()),
    });
    record(
        ctx,
        SNAPSHOT,
        Refs {
            goal: Some(goal_id),
            ..Refs::default()
        },
        &summary,
        json!({ "by_module": by_module }),
    )
}
