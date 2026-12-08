use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ail_config::{
    CONFIG_INVALID, Catalog, ConfigError, ConfigSnapshot, DEFAULT_BRANCH, MAIN_LOCK_VIOLATION,
    OFFICIAL, PROJECT_BUSY, ProjectKind, UNKNOWN_CLIENT, check_cfg, valid_name,
};
use ail_store::{ReadConn, StoreError};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::json;

use crate::command::{Actor, Effect, EffectAction, Outcome, Reply};
use crate::engine::{Ctx, Ticked, journal, require};
use crate::error::{AUTHZ_DENIED, EngineError, INVALID_ARGUMENT};
use crate::snapshot::{self, Encoded};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigCommand {
    RegisterMainRepo {
        client: String,
        name: String,
        remote: Option<String>,
    },
    PushConfig {
        commits: BTreeMap<String, String>,
        files: BTreeMap<String, Vec<u8>>,
    },
    CheckCfg,
    Recheck,
    Recover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigReply {
    MainRepo {
        client: String,
        name: String,
        remote: Option<String>,
    },
    ConfigAccepted {
        snapshot_id: i64,
        commit: Option<String>,
        commits: BTreeMap<String, String>,
        files: usize,
        unchanged: bool,
        moved: Vec<ProjectMove>,
    },
    ConfigRejected {
        snapshot_id: i64,
        commit: Option<String>,
        commits: BTreeMap<String, String>,
        errors: Vec<ConfigError>,
        busy: Vec<ProjectMove>,
    },
    CfgChecked {
        errors: Vec<ConfigError>,
    },
    Recovered {
        snapshot_id: Option<i64>,
        commit: Option<String>,
        errors: Vec<ConfigError>,
    },
    NoSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectMove {
    pub project: String,
    pub from_client: String,
    pub to_client: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEffect {
    Checkout {
        project: String,
        kind: ProjectKind,
        branch: Option<String>,
        remote: Option<String>,
    },
}

pub(crate) fn apply(ctx: &mut Ctx<'_>, actor: Actor, command: ConfigCommand) -> Result<Outcome, EngineError> {
    match command {
        ConfigCommand::RegisterMainRepo { client, name, remote } => {
            require(&actor, &Actor::Human, "register the main repository")?;
            register(ctx, client, name, remote)
        }
        ConfigCommand::PushConfig { commits, files } => {
            let Actor::Client(sender) = actor else {
                return Err(EngineError::new(AUTHZ_DENIED, "only a client pushes configuration"));
            };
            push(ctx, &sender, ConfigSnapshotParts { commits, files })
        }
        ConfigCommand::CheckCfg => {
            require(&actor, &Actor::Human, "check a cfg.db change")?;
            check(ctx)
        }
        ConfigCommand::Recheck => {
            require(&actor, &Actor::Human, "recheck configuration after a cfg.db change")?;
            recheck(ctx)
        }
        ConfigCommand::Recover => {
            require(&actor, &Actor::Engine, "recover the configuration")?;
            recover(ctx)
        }
    }
}

fn reply(reply: ConfigReply) -> Outcome {
    Outcome::reply(Reply::Config(reply))
}

fn with_effects(reply: ConfigReply, effects: Vec<Effect>) -> Outcome {
    Outcome::with_effects(Reply::Config(reply), effects)
}

struct ConfigSnapshotParts {
    commits: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
}

struct MainRow {
    name: String,
    client: String,
    remote: Option<String>,
}

struct SnapshotRow {
    id: i64,
    digest: String,
    content: String,
    active: bool,
}

fn main_row(tx: &Transaction<'_>) -> Result<Option<MainRow>, EngineError> {
    Ok(tx
        .query_row(
            "SELECT name, client, remote FROM projects WHERE kind = 'main'",
            [],
            |row| {
                Ok(MainRow {
                    name: row.get(0)?,
                    client: row.get(1)?,
                    remote: row.get(2)?,
                })
            },
        )
        .optional()?)
}

fn snapshot_row(tx: &Transaction<'_>, filter: &str) -> Result<Option<SnapshotRow>, EngineError> {
    let sql = format!(
        "SELECT id, digest, content, status FROM config_snapshots {filter} ORDER BY received_at DESC, id DESC LIMIT 1"
    );
    Ok(tx
        .query_row(&sql, [], |row| {
            Ok(SnapshotRow {
                id: row.get(0)?,
                digest: row.get(1)?,
                content: row.get(2)?,
                active: row.get::<_, String>(3)? == "active",
            })
        })
        .optional()?)
}

fn active_row(tx: &Transaction<'_>) -> Result<Option<SnapshotRow>, EngineError> {
    snapshot_row(tx, "WHERE status = 'active'")
}

fn latest_row(tx: &Transaction<'_>) -> Result<Option<SnapshotRow>, EngineError> {
    snapshot_row(tx, "")
}

fn clients(tx: &Transaction<'_>) -> Result<Vec<String>, EngineError> {
    let mut statement = tx.prepare("SELECT name FROM clients WHERE state != 'left' ORDER BY name")?;
    let names = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(names)
}

fn checkout(
    batch: i64,
    project: &str,
    kind: ProjectKind,
    client: &str,
    branch: Option<String>,
    remote: Option<String>,
) -> Effect {
    Effect {
        id: format!("fx_checkout_{batch}_{project}"),
        client: client.to_string(),
        action: EffectAction::Config(ConfigEffect::Checkout {
            project: project.to_string(),
            kind,
            branch,
            remote,
        }),
    }
}

fn register(
    ctx: &mut Ctx<'_>,
    client: String,
    name: String,
    remote: Option<String>,
) -> Result<Outcome, EngineError> {
    if !valid_name(&name) {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            format!("project name {name:?} must be 1-64 letters, digits, '.', '_' or '-' and must not start with '.'"),
        ));
    }
    if name == OFFICIAL {
        return Err(EngineError::new(
            INVALID_ARGUMENT,
            "official is the embedded preset and cannot name a project",
        ));
    }
    if remote.as_deref().is_some_and(|r| r.trim().is_empty()) {
        return Err(EngineError::new(INVALID_ARGUMENT, "remote, when given, must not be empty"));
    }
    if let Some(main) = main_row(ctx.tx)? {
        if main.name != name || main.client != client {
            return Err(EngineError::new(
                MAIN_LOCK_VIOLATION,
                format!(
                    "the main repository is {} on client {}; it cannot become {name} on {client}",
                    main.name, main.client
                ),
            ));
        }
        let remote = match remote {
            Some(remote) => {
                ctx.tx.execute(
                    "UPDATE projects SET remote = ?2 WHERE name = ?1",
                    params![name, remote],
                )?;
                Some(remote)
            }
            None => main.remote,
        };
        let branch = ctx
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.project(&name))
            .map(|project| project.branch.clone());
        let batch = journal(
            ctx,
            "main_repo.confirmed",
            Some(&name),
            Some(&client),
            "main repository registration confirmed; checkout re-issued",
            json!({ "remote": remote }),
        )?;
        let effects = vec![checkout(batch, &name, ProjectKind::Main, &client, branch, remote.clone())];
        return Ok(with_effects(ConfigReply::MainRepo { client, name, remote }, effects));
    }
    let known: Option<i64> = ctx
        .tx
        .query_row(
            "SELECT 1 FROM clients WHERE name = ?1 AND state != 'left'",
            params![client],
            |row| row.get(0),
        )
        .optional()?;
    if known.is_none() {
        return Err(EngineError::new(UNKNOWN_CLIENT, format!("no client named {client:?} has joined")));
    }
    ctx.tx
        .execute("UPDATE clients SET is_main = 1 WHERE name = ?1", params![client])?;
    ctx.tx.execute(
        "INSERT INTO projects (name, kind, meta, client, remote, default_branch, archived, registered_at) \
         VALUES (?1, 'main', NULL, ?2, ?3, ?4, 0, ?5)",
        params![name, client, remote, DEFAULT_BRANCH, ctx.clock.now_ms()],
    )?;
    let batch = journal(
        ctx,
        "main_repo.registered",
        Some(&name),
        Some(&client),
        "main repository registered",
        json!({ "remote": remote }),
    )?;
    let effects = vec![checkout(batch, &name, ProjectKind::Main, &client, None, remote.clone())];
    Ok(with_effects(ConfigReply::MainRepo { client, name, remote }, effects))
}

fn push(ctx: &mut Ctx<'_>, sender: &str, parts: ConfigSnapshotParts) -> Result<Outcome, EngineError> {
    let Some(main) = main_row(ctx.tx)? else {
        return Err(EngineError::new(
            MAIN_LOCK_VIOLATION,
            format!("no main repository is registered, so {sender} cannot push configuration; register one with PUT /api/main-repo"),
        ));
    };
    if main.client != sender {
        return Err(EngineError::new(
            MAIN_LOCK_VIOLATION,
            format!("only the main repository client {} pushes configuration, not {sender}", main.client),
        ));
    }
    let snapshot = ConfigSnapshot {
        main_project: main.name,
        main_client: main.client,
        commits: parts.commits,
        files: parts.files,
    };
    let encoded = snapshot::encode(&snapshot);
    if ctx.catalog.is_some()
        && let Some(active) = active_row(ctx.tx)?
        && active.digest == encoded.digest
    {
        return Ok(reply(ConfigReply::ConfigAccepted {
            snapshot_id: active.id,
            commit: main_commit(&snapshot),
            files: snapshot.files.len(),
            commits: snapshot.commits,
            unchanged: true,
            moved: Vec::new(),
        }));
    }
    evaluate(ctx, snapshot, encoded)
}

fn main_commit(snapshot: &ConfigSnapshot) -> Option<String> {
    snapshot.commits.get(&snapshot.main_project).cloned()
}

fn build(ctx: &Ctx<'_>, snapshot: ConfigSnapshot, clients: &[String]) -> Result<Catalog, Vec<ConfigError>> {
    Catalog::build(ctx.official, snapshot, ctx.cfg.clone(), clients)
}

type Placed = Result<(Catalog, Vec<ProjectMove>), (Vec<ConfigError>, Vec<ProjectMove>)>;

fn place(tx: &Transaction<'_>, catalog: Catalog, main_file: &str) -> Result<Placed, EngineError> {
    let mut moved = Vec::new();
    let mut errors = Vec::new();
    let mut busy = Vec::new();
    for (index, project) in catalog.projects().iter().enumerate() {
        let placed: Option<String> = tx
            .query_row(
                "SELECT client FROM projects WHERE name = ?1",
                params![project.name],
                |row| row.get(0),
            )
            .optional()?;
        let Some(from_client) = placed.filter(|client| *client != project.client) else {
            continue;
        };
        let change = ProjectMove {
            project: project.name.clone(),
            from_client,
            to_client: project.client.clone(),
        };
        let unfinished: i64 = tx.query_row(
            "SELECT COUNT(*) FROM workflows WHERE project = ?1 AND state NOT IN ('done', 'terminated')",
            params![project.name],
            |row| row.get(0),
        )?;
        if unfinished == 0 {
            moved.push(change);
            continue;
        }
        errors.push(ConfigError::new(
            main_file,
            format!("projects[{index}].client"),
            PROJECT_BUSY,
            format!(
                "project {} has {unfinished} unfinished workflow(s) on client {}; it moves to {} only after they end",
                change.project, change.from_client, change.to_client
            ),
        ));
        busy.push(change);
    }
    Ok(if errors.is_empty() {
        Ok((catalog, moved))
    } else {
        Err((errors, busy))
    })
}

fn evaluate(ctx: &mut Ctx<'_>, snapshot: ConfigSnapshot, encoded: Encoded) -> Result<Outcome, EngineError> {
    let clients = clients(ctx.tx)?;
    let now = ctx.clock.now_ms();
    let commit = main_commit(&snapshot);
    let commits = snapshot.commits.clone();
    let files = snapshot.files.len();
    let main_client = snapshot.main_client.clone();
    let main_file = snapshot.main_file();
    let placed = match build(ctx, snapshot, &clients) {
        Ok(catalog) => place(ctx.tx, catalog, &main_file)?,
        Err(errors) => Err((errors, Vec::new())),
    };
    match placed {
        Ok((catalog, moved)) => {
            ctx.tx.execute(
                "UPDATE config_snapshots SET status = 'superseded' WHERE status = 'active' AND digest != ?1",
                params![encoded.digest],
            )?;
            ctx.tx.execute(
                "INSERT INTO config_snapshots (digest, content, received_at, status, errors) VALUES (?1, ?2, ?3, 'active', NULL) \
                 ON CONFLICT (digest) DO UPDATE SET received_at = excluded.received_at, status = 'active', errors = NULL",
                params![encoded.digest, encoded.content, now],
            )?;
            let snapshot_id = snapshot_id(ctx.tx, &encoded.digest)?;
            sync_projects(ctx.tx, &catalog, now)?;
            let batch = journal(
                ctx,
                "config.accepted",
                None,
                Some(&main_client),
                "configuration accepted",
                json!({ "snapshot_id": snapshot_id, "commits": commits, "files": files, "moved": moved }),
            )?;
            let effects = catalog
                .projects()
                .iter()
                .filter(|project| !project.archived)
                .map(|project| {
                    checkout(
                        batch,
                        &project.name,
                        project.kind,
                        &project.client,
                        Some(project.branch.clone()),
                        project.remote.clone(),
                    )
                })
                .collect();
            ctx.catalog = Some(Arc::new(catalog));
            Ok(with_effects(ConfigReply::ConfigAccepted {
                    snapshot_id,
                    commit,
                    commits,
                    files,
                    unchanged: false,
                    moved,
                },
                effects,
            ))
        }
        Err((errors, busy)) => {
            let text = serde_json::to_string(&errors).expect("configuration errors encode as JSON");
            ctx.tx.execute(
                "INSERT INTO config_snapshots (digest, content, received_at, status, errors) VALUES (?1, ?2, ?3, 'rejected', ?4) \
                 ON CONFLICT (digest) DO UPDATE SET received_at = excluded.received_at, status = 'rejected', errors = excluded.errors",
                params![encoded.digest, encoded.content, now, text],
            )?;
            let snapshot_id = snapshot_id(ctx.tx, &encoded.digest)?;
            journal(
                ctx,
                "config.rejected",
                None,
                Some(&main_client),
                "configuration rejected",
                json!({ "snapshot_id": snapshot_id, "commits": commits, "errors": errors }),
            )?;
            Ok(reply(ConfigReply::ConfigRejected {
                snapshot_id,
                commit,
                commits,
                errors,
                busy,
            }))
        }
    }
}

fn snapshot_id(tx: &Transaction<'_>, digest: &str) -> Result<i64, EngineError> {
    Ok(tx.query_row(
        "SELECT id FROM config_snapshots WHERE digest = ?1",
        params![digest],
        |row| row.get(0),
    )?)
}

fn sync_projects(tx: &Transaction<'_>, catalog: &Catalog, now: i64) -> Result<(), EngineError> {
    let wanted: BTreeSet<&str> = catalog.projects().iter().map(|p| p.name.as_str()).collect();
    tx.execute("UPDATE projects SET meta = NULL WHERE meta IS NOT NULL", [])?;
    let existing: Vec<String> = tx
        .prepare("SELECT name FROM projects")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for name in existing.iter().filter(|name| !wanted.contains(name.as_str())) {
        tx.execute("DELETE FROM projects WHERE name = ?1", params![name])?;
    }
    for project in catalog.projects() {
        tx.execute(
            "INSERT INTO projects (name, kind, meta, client, remote, default_branch, archived, registered_at) \
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT (name) DO UPDATE SET kind = excluded.kind, client = excluded.client, remote = excluded.remote, \
             default_branch = excluded.default_branch, archived = excluded.archived",
            params![
                project.name,
                project.kind.name(),
                project.client,
                project.remote,
                project.branch,
                i64::from(project.archived),
                now
            ],
        )?;
    }
    for project in catalog.projects() {
        if let Some(meta) = &project.meta {
            tx.execute(
                "UPDATE projects SET meta = ?2 WHERE name = ?1",
                params![project.name, meta],
            )?;
        }
    }
    Ok(())
}

enum Settle {
    NoSnapshot,
    Rebuilt {
        latest: SnapshotRow,
        snapshot: ConfigSnapshot,
        catalog: Catalog,
    },
    Accept {
        latest: SnapshotRow,
        snapshot: ConfigSnapshot,
    },
    Reject {
        latest: SnapshotRow,
        snapshot: ConfigSnapshot,
        active: Option<Catalog>,
    },
    Refused(Vec<ConfigError>),
}

fn settle(ctx: &Ctx<'_>, clients: &[String]) -> Result<Settle, EngineError> {
    let Some(latest) = latest_row(ctx.tx)? else {
        let errors = check_cfg(ctx.official, ctx.cfg, clients, &[]);
        return Ok(if errors.is_empty() { Settle::NoSnapshot } else { Settle::Refused(errors) });
    };
    let snapshot = snapshot::decode(latest.id, &latest.content)?;
    let built = build(ctx, snapshot.clone(), clients);
    if latest.active {
        return Ok(match built {
            Ok(catalog) => Settle::Rebuilt { latest, snapshot, catalog },
            Err(errors) => Settle::Refused(errors),
        });
    }
    if let Ok(catalog) = built
        && place(ctx.tx, catalog, &snapshot.main_file())?.is_ok()
    {
        return Ok(Settle::Accept { latest, snapshot });
    }
    let active = match active_row(ctx.tx)? {
        None => {
            let errors = check_cfg(ctx.official, ctx.cfg, clients, &[]);
            if !errors.is_empty() {
                return Ok(Settle::Refused(errors));
            }
            None
        }
        Some(active) => match build(ctx, snapshot::decode(active.id, &active.content)?, clients) {
            Ok(catalog) => Some(catalog),
            Err(errors) => return Ok(Settle::Refused(errors)),
        },
    };
    Ok(Settle::Reject { latest, snapshot, active })
}

fn encoded(row: SnapshotRow) -> Encoded {
    Encoded {
        digest: row.digest,
        content: row.content,
    }
}

fn check(ctx: &mut Ctx<'_>) -> Result<Outcome, EngineError> {
    let clients = clients(ctx.tx)?;
    let errors = match settle(ctx, &clients)? {
        Settle::Refused(errors) => errors,
        Settle::NoSnapshot | Settle::Rebuilt { .. } | Settle::Accept { .. } | Settle::Reject { .. } => Vec::new(),
    };
    Ok(reply(ConfigReply::CfgChecked { errors }))
}

fn recheck(ctx: &mut Ctx<'_>) -> Result<Outcome, EngineError> {
    let clients = clients(ctx.tx)?;
    match settle(ctx, &clients)? {
        Settle::NoSnapshot => Ok(reply(ConfigReply::NoSnapshot)),
        Settle::Rebuilt { latest, snapshot, catalog } => {
            ctx.catalog = Some(Arc::new(catalog));
            Ok(reply(ConfigReply::ConfigAccepted {
                snapshot_id: latest.id,
                commit: main_commit(&snapshot),
                files: snapshot.files.len(),
                commits: snapshot.commits,
                unchanged: true,
                moved: Vec::new(),
            }))
        }
        Settle::Accept { latest, snapshot } => evaluate(ctx, snapshot, encoded(latest)),
        Settle::Reject { latest, snapshot, active } => {
            if let Some(catalog) = active {
                ctx.catalog = Some(Arc::new(catalog));
            }
            evaluate(ctx, snapshot, encoded(latest))
        }
        Settle::Refused(errors) => Err(EngineError::new(
            CONFIG_INVALID,
            format!("the configuration no longer builds with cfg.db: {errors:?}"),
        )),
    }
}

fn recover(ctx: &mut Ctx<'_>) -> Result<Outcome, EngineError> {
    let clients = clients(ctx.tx)?;
    let active = active_row(ctx.tx)?;
    let mut snapshot_id = None;
    let mut commit = None;
    let mut errors = Vec::new();
    if let Some(active) = &active {
        let snapshot = snapshot::decode(active.id, &active.content)?;
        commit = main_commit(&snapshot);
        match build(ctx, snapshot, &clients) {
            Ok(catalog) => {
                ctx.catalog = Some(Arc::new(catalog));
                snapshot_id = Some(active.id);
            }
            Err(found) => errors = found,
        }
    }
    let rows: Vec<(String, String, String, Option<String>, String)> = ctx
        .tx
        .prepare("SELECT name, kind, client, remote, default_branch FROM projects WHERE archived = 0 ORDER BY name")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(reply(ConfigReply::Recovered { snapshot_id, commit, errors }));
    }
    let batch = journal(
        ctx,
        "checkouts.reissued",
        None,
        None,
        "project checkouts re-issued after desk start",
        json!({ "projects": rows.len() }),
    )?;
    let accepted_before = active.is_some();
    let mut effects = Vec::new();
    for (name, kind, client, remote, branch) in rows {
        let kind = ProjectKind::parse(&kind).ok_or_else(|| {
            EngineError::from(StoreError::Io {
                context: format!("projects row {name}"),
                message: format!("unknown kind {kind:?}"),
            })
        })?;
        let branch = accepted_before.then_some(branch);
        effects.push(checkout(batch, &name, kind, &client, branch, remote));
    }
    Ok(with_effects(ConfigReply::Recovered { snapshot_id, commit, errors }, effects))
}

pub(crate) fn tick(_ctx: &mut Ctx<'_>, _ticked: &mut Ticked) -> Result<(), EngineError> {
    Ok(())
}

pub(crate) fn next_deadline(_conn: &ReadConn<'_>) -> Result<Option<i64>, EngineError> {
    Ok(None)
}