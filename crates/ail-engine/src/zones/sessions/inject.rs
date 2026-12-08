use ail_config::{Catalog, Executor, OFFICIAL, SCRIPT_ENGINE, TemplateRef};
use rusqlite::params;

use crate::engine::Ctx;
use crate::error::{EngineError, INVALID_ARGUMENT};

use super::epoch::items;
use super::row::SessionRow;
use super::{InjectFile, Injection, Owner};

pub(super) fn first_turn(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Option<Injection>, EngineError> {
    if s.harness == SCRIPT_ENGINE {
        return Ok(None);
    }
    let earlier: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1 AND context_epoch = ?2",
        params![s.id, s.context_epoch],
        |row| row.get(0),
    )?;
    if earlier > 0 {
        return Ok(None);
    }
    context(ctx, s).map(Some)
}

pub(crate) fn context(ctx: &Ctx<'_>, s: &SessionRow) -> Result<Injection, EngineError> {
    let plan = Catalog::context_injection();
    let mut files = Vec::new();
    if s.owner != Owner::User.name() {
        files.push(role_prompt(ctx, s)?);
    }
    for path in plan.official {
        let bytes = ctx.official.files().get(*path).ok_or_else(|| {
            EngineError::new(INVALID_ARGUMENT, format!("the embedded official set has no context file {path}"))
        })?;
        let text = String::from_utf8(bytes.clone()).map_err(|e| {
            EngineError::new(INVALID_ARGUMENT, format!("the official file {path} is not UTF-8: {e}"))
        })?;
        files.push(InjectFile {
            path: format!("{OFFICIAL}/{path}"),
            text: Some(text),
        });
    }
    if let Some(catalog) = ctx.catalog.as_ref() {
        for path in plan.main {
            let Some(bytes) = catalog.main_file(path) else {
                continue;
            };
            let full = format!("{}/{path}", catalog.main_project());
            let text = std::str::from_utf8(bytes).map_err(|e| {
                EngineError::new(INVALID_ARGUMENT, format!("the main repository file {full} is not UTF-8: {e}"))
            })?;
            files.push(InjectFile {
                path: full,
                text: Some(text.to_string()),
            });
        }
    }
    if s.project.is_some() {
        files.extend(plan.project.iter().map(|path| InjectFile {
            path: (*path).to_string(),
            text: None,
        }));
    }
    Ok(Injection {
        files,
        items: items(ctx, s)?,
        file_limit: plan.file_limit,
        total_limit: plan.total_limit,
    })
}

fn role_prompt(ctx: &Ctx<'_>, s: &SessionRow) -> Result<InjectFile, EngineError> {
    let refuse = |why: String| {
        EngineError::new(
            INVALID_ARGUMENT,
            format!("session {} cannot take the prompt of its role {:?}: {why}", s.id, s.role),
        )
    };
    let catalog = ctx
        .catalog
        .as_ref()
        .ok_or_else(|| refuse("no configuration has been accepted yet".to_string()))?;
    let reference = TemplateRef::parse(&s.role).ok_or_else(|| refuse("the role is not <owner>/<name>".to_string()))?;
    let role = catalog
        .role(&reference)
        .ok_or_else(|| refuse("the configuration has no such role".to_string()))?;
    let Executor::Llm { prompt, .. } = &role.executor else {
        return Err(refuse("the role does not run on a model".to_string()));
    };
    let path = format!("{}/{prompt}", reference.owner);
    let bytes = catalog
        .plugin_file(&reference.owner, prompt)
        .ok_or_else(|| refuse(format!("{path} is not in the configuration")))?;
    let text = std::str::from_utf8(bytes).map_err(|e| refuse(format!("{path} is not UTF-8: {e}")))?;
    Ok(InjectFile {
        path,
        text: Some(text.to_string()),
    })
}
