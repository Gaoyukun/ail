use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ail_config::{
    CONFIG_SCHEMA, CfgRecords, DUPLICATE_NAME, HarnessBinding, MAIN_LOCK_VIOLATION, Official, PROJECT_BUSY,
};
use ail_engine::zones::config::{ConfigCommand, ConfigEffect, ConfigReply, ProjectMove};
use ail_engine::{Actor, Command, Ctx, EffectAction, Engine, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_store::{HotDb, Store, StoreConfig, StoreError};
use ail_testkit::{ManualClock, temp_dir};
use rusqlite::{OptionalExtension, params, params_from_iter};

struct Bench {
    store: Store,
    official: Arc<Official>,
    clock: Arc<ManualClock>,
    cfg: Arc<CfgRecords>,
}

impl Bench {
    async fn open(dir: &Path) -> Bench {
        let store = Store::open(StoreConfig::new(dir, "dev-e04-3-engine")).expect("open the store");
        store
            .write(HotDb::Desk, |tx| {
                for (name, fingerprint) in [("c1", "fp-c1"), ("c2", "fp-c2")] {
                    tx.execute(
                        "INSERT INTO clients (name, cert_fingerprint, is_main, state, os, arch, version, capabilities, joined_at, last_seen_at) \
                         VALUES (?1, ?2, 0, 'online', 'linux', 'x86_64', 'test', '[]', 0, 0)",
                        params![name, fingerprint],
                    )?;
                }
                Ok::<_, StoreError>(())
            })
            .await
            .expect("insert clients");
        let bindings: Vec<HarnessBinding> =
            serde_yaml::from_str("[{scope: tier, key: default, harness: claude}]").expect("binding yaml");
        Bench {
            store,
            official: Arc::new(Official::embedded().expect("embedded official")),
            clock: Arc::new(ManualClock::new(1_000)),
            cfg: Arc::new(CfgRecords {
                bindings,
                ..CfgRecords::default()
            }),
        }
    }

    async fn apply(&self, actor: Actor, command: Command) -> Result<Outcome, EngineError> {
        let official = self.official.clone();
        let clock = self.clock.clone();
        let cfg = self.cfg.clone();
        self.clock.advance(1);
        self.store
            .write(HotDb::Desk, move |tx| {
                let mut ctx = Ctx {
                    tx,
                    clock: &*clock,
                    official: &official,
                    cfg: &cfg,
                    catalog: None,
                    online: &[],
                };
                Engine::apply(&mut ctx, actor, command)
            })
            .await
    }

    async fn register(&self, client: &str, name: &str) -> Result<Outcome, EngineError> {
        self.apply(
            Actor::Human,
            Command::Config(ConfigCommand::RegisterMainRepo {
                client: client.to_string(),
                name: name.to_string(),
                remote: None,
            }),
        )
        .await
    }

    async fn push(&self, client: &str, files: &[(&str, &str)]) -> Result<Outcome, EngineError> {
        self.apply(
            Actor::Client(client.to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([("main".to_string(), "c0ffee".to_string())]),
                files: files
                    .iter()
                    .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
                    .collect(),
            }),
        )
        .await
    }

    async fn exec(&self, sql: &'static str, values: &[&str]) {
        let values: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        self.store
            .write(HotDb::Desk, move |tx| {
                tx.execute(sql, params_from_iter(values.iter()))?;
                Ok::<_, StoreError>(())
            })
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn one(&self, sql: &'static str, values: &[&str]) -> Option<String> {
        let values: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        self.store
            .read(HotDb::Desk, move |conn| {
                conn.query_row(sql, params_from_iter(values.iter()), |row| row.get::<_, String>(0))
                    .optional()
                    .map_err(StoreError::from)
            })
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    async fn unfinished_workflow(&self, id: &str, project: &str) {
        let goal = format!("g_{id}");
        self.exec(
            "INSERT INTO goals (id, kind, title, state, created_at) VALUES (?1, 'Story', 'goal', 'running', 0)",
            &[&goal],
        )
        .await;
        self.exec(
            "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, \
             budget_exempt, title, request, state, created_at) \
             VALUES (?1, ?2, ?3, 'worker', 'execute', 'implement', 'official/implement', 'none', 1, 'work', 'work', 'running', 0)",
            &[id, &goal, project],
        )
        .await;
    }

    async fn client_of(&self, project: &str) -> String {
        self.one("SELECT client FROM projects WHERE name = ?1", &[project])
            .await
            .unwrap_or_else(|| panic!("project {project} is registered"))
    }

    async fn active_snapshot(&self) -> Option<String> {
        self.one("SELECT CAST(id AS TEXT) FROM config_snapshots WHERE status = 'active'", &[])
            .await
    }

    async fn last_journal(&self) -> String {
        self.one("SELECT kind FROM journal ORDER BY id DESC LIMIT 1", &[])
            .await
            .expect("a journal entry")
    }
}

const MAIN_ONLY: &str = "version: 1\nprojects: [{name: main, kind: main}]\n";
const MAIN_FILE: &str = "main/.ail/main.yaml";

fn app_on(client: &str) -> String {
    format!("version: 1\nprojects: [{{name: main, kind: main}}, {{name: app, kind: repo, client: {client}}}]\n")
}

fn app_move(from: &str, to: &str) -> ProjectMove {
    ProjectMove {
        project: "app".to_string(),
        from_client: from.to_string(),
        to_client: to.to_string(),
    }
}

fn checkout_clients(outcome: &Outcome, project: &str) -> Vec<String> {
    outcome
        .effects
        .iter()
        .filter(|effect| {
            matches!(&effect.action, EffectAction::Config(ConfigEffect::Checkout { project: name, .. }) if name == project)
        })
        .map(|effect| effect.client.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_push_from_a_non_main_client_is_rejected() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    let before = bench
        .push("c1", &[(MAIN_FILE, MAIN_ONLY)])
        .await
        .expect_err("nobody pushes before the main repository is registered");
    assert_eq!(before.code, MAIN_LOCK_VIOLATION, "{before}");

    bench.register("c1", "main").await.expect("register main on c1");
    let foreign = bench
        .push("c2", &[(MAIN_FILE, MAIN_ONLY)])
        .await
        .expect_err("c2 does not hold the main repository");
    assert_eq!(foreign.code, MAIN_LOCK_VIOLATION, "{foreign}");

    let accepted = bench
        .push("c1", &[(MAIN_FILE, MAIN_ONLY)])
        .await
        .expect("the main client pushes");
    assert!(matches!(accepted.reply, Reply::Config(ConfigReply::ConfigAccepted { unchanged: false, .. })), "{:?}", accepted.reply);
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_main_client_cannot_change_after_registration() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    let registered = bench.register("c1", "main").await.expect("register main on c1");
    assert_eq!(registered.effects.len(), 1, "registration checks out the main repository");

    for (client, name) in [("c2", "main"), ("c1", "other")] {
        let err = bench
            .register(client, name)
            .await
            .expect_err("the main repository is locked once registered");
        assert_eq!(err.code, MAIN_LOCK_VIOLATION, "{client}/{name}: {err}");
    }
    let again = bench.register("c1", "main").await.expect("re-registering the same main is idempotent");
    assert!(matches!(again.reply, Reply::Config(ConfigReply::MainRepo { .. })), "{:?}", again.reply);
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_plugin_cannot_be_placed_on_another_client() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    bench.register("c1", "main").await.expect("register main on c1");
    let outcome = bench
        .push(
            "c1",
            &[
                (
                    MAIN_FILE,
                    "version: 1\nprojects: [{name: main, kind: main}, {name: tools, kind: plugin, client: c2}]\n",
                ),
                ("tools/.ail/plugin.yaml", "version: 1"),
            ],
        )
        .await
        .expect("the push is evaluated");
    let Reply::Config(ConfigReply::ConfigRejected { errors, .. }) = outcome.reply else {
        panic!("a plugin on c2 is rejected: {:?}", outcome.reply);
    };
    assert!(
        errors.iter().any(|e| e.file == MAIN_FILE
            && e.key == "projects[1].client"
            && e.code == MAIN_LOCK_VIOLATION),
        "{errors:?}"
    );
    assert!(outcome.effects.is_empty(), "a rejected configuration checks nothing out");
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_repo_moves_to_its_new_client_and_is_checked_out_there() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    bench.register("c1", "main").await.expect("register main on c1");
    let placed = bench.push("c1", &[(MAIN_FILE, &app_on("c1"))]).await.expect("place app on c1");
    let Reply::Config(ConfigReply::ConfigAccepted { moved, .. }) = &placed.reply else {
        panic!("app is placed on c1: {:?}", placed.reply);
    };
    assert!(moved.is_empty(), "a first placement is no move: {moved:?}");
    assert_eq!(checkout_clients(&placed, "app"), ["c1"]);

    let outcome = bench.push("c1", &[(MAIN_FILE, &app_on("c2"))]).await.expect("move app to c2");
    let Reply::Config(ConfigReply::ConfigAccepted { moved, unchanged: false, .. }) = &outcome.reply else {
        panic!("the move is accepted: {:?}", outcome.reply);
    };
    assert_eq!(moved, &[app_move("c1", "c2")]);
    assert_eq!(checkout_clients(&outcome, "app"), ["c2"], "app is checked out on its new client only");
    assert_eq!(bench.client_of("app").await, "c2");
    assert_eq!(bench.last_journal().await, "config.accepted");
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_move_with_an_unfinished_workflow_is_project_busy() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    bench.register("c1", "main").await.expect("register main on c1");
    bench.push("c1", &[(MAIN_FILE, &app_on("c1"))]).await.expect("place app on c1");
    let active = bench.active_snapshot().await.expect("an active configuration");
    bench.unfinished_workflow("w_1", "app").await;

    for state in ["pending", "queued", "running", "waiting", "blocked", "failed"] {
        bench.exec("UPDATE workflows SET state = ?2 WHERE id = ?1", &["w_1", state]).await;
        let outcome = bench.push("c1", &[(MAIN_FILE, &app_on("c2"))]).await.expect("the push is evaluated");
        let Reply::Config(ConfigReply::ConfigRejected { errors, busy, .. }) = &outcome.reply else {
            panic!("a {state} workflow pins app: {:?}", outcome.reply);
        };
        assert_eq!(errors.len(), 1, "{state}: {errors:?}");
        let error = &errors[0];
        assert_eq!(
            (error.file.as_str(), error.key.as_str(), error.code.as_str()),
            (MAIN_FILE, "projects[1].client", PROJECT_BUSY),
            "{state}: {error}"
        );
        assert_eq!(busy, &[app_move("c1", "c2")], "{state}");
        assert!(outcome.effects.is_empty(), "{state}: a rejected configuration checks nothing out");
        assert_eq!(bench.client_of("app").await, "c1", "{state}: app stays on c1");
        assert_eq!(bench.active_snapshot().await.as_deref(), Some(active.as_str()), "{state}: the configuration in effect stays");
        assert_eq!(bench.last_journal().await, "config.rejected", "{state}");
    }

    bench
        .exec(
            "UPDATE workflows SET state = 'done', closing_state = 'done', finished_at = 2 WHERE id = ?1",
            &["w_1"],
        )
        .await;
    let outcome = bench.push("c1", &[(MAIN_FILE, &app_on("c2"))]).await.expect("the same push again");
    let Reply::Config(ConfigReply::ConfigAccepted { moved, .. }) = &outcome.reply else {
        panic!("the move is accepted once the workflow ended: {:?}", outcome.reply);
    };
    assert_eq!(moved, &[app_move("c1", "c2")]);
    assert_eq!(checkout_clients(&outcome, "app"), ["c2"]);
    assert_eq!(bench.client_of("app").await, "c2");
    assert_ne!(bench.active_snapshot().await.as_deref(), Some(active.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_3_official_cannot_be_registered_or_rewritten() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    let err = bench
        .register("c1", "official")
        .await
        .expect_err("the main repository cannot be called official");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err}");

    bench.register("c1", "main").await.expect("register main on c1");
    bench.push("c1", &[(MAIN_FILE, MAIN_ONLY)]).await.expect("a plain configuration");
    let active = bench.active_snapshot().await.expect("an active configuration");

    let plugin = "version: 1\nprojects: [{name: main, kind: main}, {name: official, kind: plugin}]\n";
    let repo = "version: 1\nprojects: [{name: main, kind: main}, {name: official, kind: repo, client: c2}]\n";
    let official_file = "official/.ail/plugin.yaml";
    let cases: [(&str, Vec<(&str, &str)>, &str, &str, &str); 3] = [
        (
            "a plugin named official",
            vec![(MAIN_FILE, plugin), (official_file, "version: 1")],
            MAIN_FILE,
            "projects[1].name",
            DUPLICATE_NAME,
        ),
        ("a repo named official", vec![(MAIN_FILE, repo)], MAIN_FILE, "projects[1].name", DUPLICATE_NAME),
        (
            "official files in the push",
            vec![(MAIN_FILE, MAIN_ONLY), (official_file, "version: 1")],
            official_file,
            "",
            CONFIG_SCHEMA,
        ),
    ];
    for (what, files, file, key, code) in cases {
        let outcome = bench.push("c1", &files).await.expect("the push is evaluated");
        let Reply::Config(ConfigReply::ConfigRejected { errors, .. }) = &outcome.reply else {
            panic!("{what} is rejected: {:?}", outcome.reply);
        };
        assert!(
            errors.iter().any(|e| e.file == file && e.key == key && e.code == code),
            "{what}: {errors:?}"
        );
        assert!(outcome.effects.is_empty(), "{what}: nothing is checked out");
        assert_eq!(bench.active_snapshot().await.as_deref(), Some(active.as_str()), "{what}");
    }
}
