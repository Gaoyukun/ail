use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ail_config::{Catalog, CfgRecords, HarnessBinding, Official};
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::{Actor, Command, Ctx, Engine, EngineError, Outcome, Reply};
use ail_store::{HotDb, Store, StoreConfig, StoreError};
use ail_testkit::{ManualClock, temp_dir};
use rusqlite::params;

const MAIN_FILE: &str = "main/.ail/main.yaml";

fn app_on(client: &str) -> String {
    format!("version: 1\nprojects: [{{name: main, kind: main}}, {{name: app, kind: repo, client: {client}}}]\n")
}

fn cfg(harness: &str) -> Arc<CfgRecords> {
    let bindings: Vec<HarnessBinding> =
        serde_yaml::from_str(&format!("[{{scope: tier, key: default, harness: {harness}}}]")).expect("binding yaml");
    Arc::new(CfgRecords {
        bindings,
        ..CfgRecords::default()
    })
}

struct Bench {
    store: Store,
    official: Arc<Official>,
    clock: Arc<ManualClock>,
}

impl Bench {
    async fn open(dir: &Path) -> Bench {
        let store = Store::open(StoreConfig::new(dir, "dev-e04-7-recheck")).expect("open the store");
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
        Bench {
            store,
            official: Arc::new(Official::embedded().expect("embedded official")),
            clock: Arc::new(ManualClock::new(1_000)),
        }
    }

    async fn apply(
        &self,
        cfg: &Arc<CfgRecords>,
        actor: Actor,
        command: Command,
    ) -> Result<(Outcome, Option<Arc<Catalog>>), EngineError> {
        let official = self.official.clone();
        let clock = self.clock.clone();
        let cfg = cfg.clone();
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
                let outcome = Engine::apply(&mut ctx, actor, command)?;
                Ok::<_, EngineError>((outcome, ctx.catalog))
            })
            .await
    }

    async fn push(&self, cfg: &Arc<CfgRecords>, commit: &str, main_yaml: &str) -> Outcome {
        let command = Command::Config(ConfigCommand::PushConfig {
            commits: BTreeMap::from([("main".to_string(), commit.to_string())]),
            files: BTreeMap::from([(MAIN_FILE.to_string(), main_yaml.as_bytes().to_vec())]),
        });
        self.apply(cfg, Actor::Client("c1".to_string()), command)
            .await
            .expect("the push is evaluated")
            .0
    }

    async fn unfinished_workflow(&self, project: &str) {
        let project = project.to_string();
        self.store
            .write(HotDb::Desk, move |tx| {
                tx.execute(
                    "INSERT INTO goals (id, kind, title, state, created_at) VALUES ('g_1', 'Story', 'goal', 'running', 0)",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO workflows (id, goal_id, project, role_class, graph, intent, template, closing_mode, \
                     budget_exempt, title, request, state, created_at) \
                     VALUES ('w_1', 'g_1', ?1, 'worker', 'execute', 'implement', 'official/implement', 'none', 1, 'work', 'work', 'running', 0)",
                    params![project],
                )?;
                Ok::<_, StoreError>(())
            })
            .await
            .expect("insert an unfinished workflow");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_7_cfg_change_while_the_latest_push_is_project_busy_keeps_the_active_configuration() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path()).await;
    let before = cfg("claude");
    let register = Command::Config(ConfigCommand::RegisterMainRepo {
        client: "c1".to_string(),
        name: "main".to_string(),
        remote: None,
    });
    bench.apply(&before, Actor::Human, register).await.expect("register main on c1");
    let accepted = bench.push(&before, "a1", &app_on("c1")).await;
    assert!(matches!(accepted.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })), "{:?}", accepted.reply);
    bench.unfinished_workflow("app").await;
    let busy = bench.push(&before, "b2", &app_on("c2")).await;
    assert!(matches!(busy.reply, Reply::Config(ConfigReply::ConfigRejected { .. })), "{:?}", busy.reply);

    let after = cfg("codex");
    let (checked, _) = bench
        .apply(&after, Actor::Human, Command::Config(ConfigCommand::CheckCfg))
        .await
        .expect("the save-time check runs");
    let Reply::Config(ConfigReply::CfgChecked { errors }) = &checked.reply else {
        panic!("not a check reply: {:?}", checked.reply);
    };
    assert!(errors.is_empty(), "the active configuration still builds with the new cfg: {errors:?}");

    let (rechecked, catalog) = bench
        .apply(&after, Actor::Human, Command::Config(ConfigCommand::Recheck))
        .await
        .expect("the recheck after the write agrees with the check");
    let Reply::Config(ConfigReply::ConfigRejected { busy, .. }) = &rechecked.reply else {
        panic!("the busy push stays rejected: {:?}", rechecked.reply);
    };
    assert_eq!(busy.len(), 1, "{busy:?}");
    let catalog = catalog.expect("the configuration in effect is rebuilt with the new cfg");
    assert_eq!(catalog.commits()["main"], "a1", "the configuration in effect stays");
    assert_eq!(catalog.cfg(), &*after, "the catalog carries the changed cfg");
}
