use std::sync::Arc;

use ail_config::{CfgRecords, Official, PERMISSION_FORBIDDEN};
use ail_engine::zones::sessions::{NewSession, Note, Owner, SessionsCommand, SessionsReply, Settings};
use ail_engine::{Actor, Command, Ctx, Engine, EngineError, Outcome, Reply};
use ail_store::{HotDb, Store, StoreConfig, StoreError};
use ail_testkit::{ManualClock, contract_yaml, temp_dir};
use rusqlite::params;
use serde_json::json;

enum Probe {
    Rolled(Result<Outcome, EngineError>),
    Store(StoreError),
}

impl From<StoreError> for Probe {
    fn from(err: StoreError) -> Probe {
        Probe::Store(err)
    }
}

struct Bench {
    store: Store,
    official: Arc<Official>,
    clock: Arc<ManualClock>,
    cfg: Arc<CfgRecords>,
}

impl Bench {
    async fn run(&self, actor: Actor, command: Command, keep: bool) -> Result<Outcome, EngineError> {
        let official = self.official.clone();
        let clock = self.clock.clone();
        let cfg = self.cfg.clone();
        self.clock.advance(1);
        let result = self
            .store
            .write(HotDb::Desk, move |tx| {
                let mut ctx = Ctx {
                    tx,
                    clock: &*clock,
                    official: &official,
                    cfg: &cfg,
                    catalog: None,
                    online: &[],
                };
                let result = Engine::apply(&mut ctx, actor, command);
                match (keep, result) {
                    (true, Ok(outcome)) => Ok(outcome),
                    (_, result) => Err(Probe::Rolled(result)),
                }
            })
            .await;
        match result {
            Ok(outcome) => Ok(outcome),
            Err(Probe::Rolled(result)) => result,
            Err(Probe::Store(err)) => panic!("the store failed: {err}"),
        }
    }
}

fn create(owner: Owner, permissions: Vec<String>) -> Command {
    Command::Sessions(SessionsCommand::Create(NewSession {
        owner,
        role: "probe".to_string(),
        permissions,
        harness: "claude".to_string(),
        settings: Settings::default(),
        client: "c1".to_string(),
        project: None,
        cwd: None,
        machines: None,
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_7_every_cell_of_the_permission_matrix_is_enforced_at_session_creation() {
    let dir = temp_dir();
    let store = Store::open(StoreConfig::new(dir.path(), "dev-e08-7-red-line")).expect("open the store");
    store
        .write(HotDb::Desk, |tx| {
            tx.execute(
                "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
                 VALUES ('c1', 'fp-c1', 1, 'online', 'linux', 'x86_64', 'test', '[]', 0, 0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO projects (name, kind, meta, client, remote, default_branch, archived, registered_at) \
                 VALUES ('app', 'repo', NULL, 'c1', NULL, 'main', 0, 0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO goals (id, kind, title, state, playbook_template, playbook_inputs, created_at) \
                 VALUES ('g1', 'Playbook', 'matrix', 'running', 'tools/probe', '{}', 0)",
                [],
            )?;
            for (class, module) in [("worker", None), ("module_owner", Some("core")), ("architect", None)] {
                tx.execute(
                    "INSERT INTO workflows (id, goal_id, project, role_class, module_name, graph, intent, template, closing_mode, \
                     budget_exempt, title, request, state, created_at) \
                     VALUES (?1, 'g1', 'app', ?2, ?3, 'execute', 'probe', 'tools/probe', 'none', 0, 'probe', '{}', 'running', 0)",
                    params![format!("w-{class}"), class, module],
                )?;
            }
            Ok::<_, StoreError>(())
        })
        .await
        .expect("seed a goal with one workflow per role class");
    let bindings = serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml");
    let bench = Bench {
        store,
        official: Arc::new(Official::embedded().expect("embedded official")),
        clock: Arc::new(ManualClock::new(1_000)),
        cfg: Arc::new(CfgRecords {
            bindings,
            ..CfgRecords::default()
        }),
    };
    let parent = bench
        .run(Actor::Human, create(Owner::User, Vec::new()), true)
        .await
        .expect("a parent user session");
    let Reply::Sessions(SessionsReply::Applied { session_id: parent, .. }) = parent.reply else {
        panic!("not a sessions reply: {:?}", parent.reply);
    };

    let contract = contract_yaml("engine/permission-matrix.yaml");
    let columns: Vec<String> = contract["columns"]
        .as_sequence()
        .expect("columns list")
        .iter()
        .map(|c| c.as_str().expect("column name").to_string())
        .collect();
    let matrix = contract["matrix"].as_mapping().expect("matrix mapping");
    assert_eq!((columns.len(), matrix.len()), (6, 16), "6 columns x 16 permissions");
    let mut cells = 0;
    for (permission, row) in matrix {
        let permission = permission.as_str().expect("permission name");
        let row = row.as_sequence().expect("matrix row");
        assert_eq!(row.len(), columns.len(), "{permission} has one cell per column");
        for (column, cell) in columns.iter().zip(row) {
            let (owner, actor) = match column.as_str() {
                "worker" | "module_owner" | "architect" => (
                    Owner::Workflow {
                        workflow_id: format!("w-{column}"),
                        node_id: "probe".to_string(),
                    },
                    Actor::Engine,
                ),
                "session" => (
                    Owner::Session {
                        parent_session_id: parent.clone(),
                    },
                    Actor::Engine,
                ),
                "server" => (Owner::Server, Actor::Engine),
                "user" => (Owner::User, Actor::Human),
                other => panic!("unknown column {other}"),
            };
            let owner_name = owner.name();
            let result = bench.run(actor, create(owner, vec![permission.to_string()]), false).await;
            match (cell.as_str(), result) {
                (Some("allow"), Ok(outcome)) => {
                    let Reply::Sessions(SessionsReply::Applied { notes, .. }) = &outcome.reply else {
                        panic!("{column}/{permission}: not a sessions reply: {:?}", outcome.reply);
                    };
                    assert!(
                        notes.iter().any(|note| matches!(note, Note::SessionCreated { owner, permissions, .. }
                            if owner == owner_name && permissions == &[permission.to_string()])),
                        "{column}/{permission}: {notes:?}"
                    );
                    assert_eq!(outcome.effects.len(), 1, "{column}/{permission} opens the session");
                }
                (Some("forbid"), Err(err)) => {
                    assert_eq!(err.code, PERMISSION_FORBIDDEN, "{column}/{permission}: {err}");
                    let details = err.details.expect("the refusal names the cell");
                    assert_eq!(details["column"], json!(column), "{column}/{permission}");
                    assert_eq!(details["permission"], json!(permission), "{column}/{permission}");
                    assert_eq!(details["owner"], json!(owner_name), "{column}/{permission}");
                }
                (cell, result) => panic!("{column}/{permission} is {cell:?} but creating the session gave {result:?}"),
            }
            cells += 1;
        }
    }
    assert_eq!(cells, 96);
}
