mod support;

use std::collections::BTreeMap;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::sessions::{
    Block, Inspection, OpenedInfo, SessionsCommand, SessionsEffect, TurnEnd,
};
use ail_engine::zones::tools::machines::MachineDir;
use ail_engine::zones::worktree::{Settled as WtSettled, WorktreeCommand, WorktreeEffect};
use ail_engine::{Actor, Command, Ctx, EffectAction, Engine, Reply};
use ail_store::HotDb;
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, only_effect, turn_effect};

const WINDOWS_REVIEWER: &str = "c1";
const LINUX_PROJECT_HOST: &str = "c2";
const WORKTREE_PATH: &str = "/workspace/projects/.worktrees/filter-review/app";
const WINDOWS_DRAFT_DIR: &str = "C:\\Users\\alice\\AppData\\Local\\ail-daemon-prod\\sessions\\s_review";

const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";

const PLUGIN_YAML: &str = "version: 1
roles:
  - {name: coder, prompt: prompts/coder.md, permissions: [workspace_read, workspace_write]}
  - {name: critic, prompt: prompts/critic.md, permissions: [workspace_read]}
workflows:
  - name: cross-review
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: coder}
      - {node: review, role: critic, rollback_to: implement, max_rounds: 1}
";

const CROSS_MACHINE_BINDINGS: &str = "
- {scope: tier, key: default, harness: antigravity, model: gemini-4-neon}
- {scope: role, key: tools/critic, harness: claude, model: opus, thinking: high, client_name: c1}
";

#[tokio::test(flavor = "multi_thread")]
async fn linux_git_archive_workflow_borrows_windows_claude_reviewer_with_worktree_machine_set_and_home_inspect() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-cross-machine").await;
    bench
        .seed("UPDATE clients SET os = 'windows' WHERE name = 'c1'".to_string())
        .await;
    bench.set_bindings(CROSS_MACHINE_BINDINGS);

    let pushed = bench
        .apply(
            Actor::Client(WINDOWS_REVIEWER.to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef99".to_string()),
                ]),
                files: [
                    ("main/.ail/main.yaml", MAIN_YAML),
                    ("tools/.ail/plugin.yaml", PLUGIN_YAML),
                    ("tools/.ail/prompts/coder.md", "Write Linux repository code."),
                    ("tools/.ail/prompts/critic.md", "Blind-review Linux repository code via host='c2'."),
                ]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                .collect(),
            }),
        )
        .await
        .expect("push cross-machine config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));

    let created = bench
        .create("Story", Some("tools/cross-review"), "implement and blind-review packet filter")
        .await
        .expect("create cross-machine git_archive Story");
    let worktree_id = created
        .effects
        .iter()
        .find_map(|fx| match (&fx.client[..], &fx.action) {
            (LINUX_PROJECT_HOST, EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. })) => Some(*worktree_id),
            _ => None,
        })
        .expect("worktree add runs on Linux project client c2");

    let added = bench
        .apply(
            Actor::Client(LINUX_PROJECT_HOST.to_string()),
            Command::Worktree(WorktreeCommand::Settle {
                worktree_id,
                settled: WtSettled::Added {
                    path: WORKTREE_PATH.to_string(),
                    branch: "ail/filter-review".to_string(),
                    base: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
                },
            }),
        )
        .await
        .expect("settle worktree add on c2");

    let SessionsEffect::Open {
        session_id: implement_id,
        harness: impl_harness,
        cwd: impl_cwd,
        ..
    } = only_effect(&added, LINUX_PROJECT_HOST)
    else {
        panic!("implement opens on Linux c2: {:?}", added.effects);
    };
    let implement_id = implement_id.clone();
    assert_eq!(impl_harness["name"], json!("antigravity"));
    assert_eq!(impl_cwd.as_deref(), Some(WORKTREE_PATH));

    let opened_impl = bench
        .apply(
            Actor::Client(LINUX_PROJECT_HOST.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: implement_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "agy-impl-1".to_string(),
                    cwd: WORKTREE_PATH.to_string(),
                    interactive: true,
                    boot_duration_ms: 8,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("open implement on c2");
    let (impl_turn, impl_input) = {
        let (t, i) = turn_effect(&opened_impl, LINUX_PROJECT_HOST);
        (t.to_string(), i.clone())
    };

    // Advance into review with both clients online so MachineSet mounts WORKTREE_PATH on c2.
    let online = vec![
        MachineDir {
            name: WINDOWS_REVIEWER.to_string(),
            cwd: "C:\\Users\\alice".to_string(),
        },
        MachineDir {
            name: LINUX_PROJECT_HOST.to_string(),
            cwd: "/workspace/dev".to_string(),
        },
    ];
    let official = bench.store.clone();
    let _ = official;
    let end_cmd = Command::Sessions(SessionsCommand::TurnEnded {
        session_id: implement_id.clone(),
        turn_id: impl_turn,
        input: impl_input,
        inspected: Some(Ok(Inspection {
            head: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            clean: true,
            changed_paths: vec!["src/can_filter.c".to_string()],
        })),
        end: TurnEnd {
            stop_reason: "end_turn".to_string(),
            blocks: vec![Block {
                kind: "assistant_message".to_string(),
                summary: "implemented".to_string(),
                content: json!({ "text": "Implemented packet filter." }),
            }],
            raw: "done".to_string(),
            usage: None,
            context: None,
            tool_spans: Vec::new(),
            report: Some(json!({ "state": "done", "summary": "packet filter ready", "task_id": "filter-review" })),
            duration_ms: 15,
            ttft_ms: None,
            process_alive: true,
            injection: None,
        },
    });
    let catalog = {
        // Read active catalog via a no-op or store write with online slice
        let clock = bench.clock.clone();
        let test_off = support::test_official();
        let bindings = serde_yaml::from_str(CROSS_MACHINE_BINDINGS).expect("bindings");
        let cfg = ail_config::CfgRecords {
            bindings,
            ..Default::default()
        };
        let snap = ail_config::ConfigSnapshot {
            main_project: "main".to_string(),
            main_client: WINDOWS_REVIEWER.to_string(),
            commits: BTreeMap::from([
                ("main".to_string(), "c0ffee".to_string()),
                ("tools".to_string(), "beef99".to_string()),
            ]),
            files: [
                ("main/.ail/main.yaml", MAIN_YAML),
                ("tools/.ail/plugin.yaml", PLUGIN_YAML),
                ("tools/.ail/prompts/coder.md", "Write Linux repository code."),
                ("tools/.ail/prompts/critic.md", "Blind-review Linux repository code via host='c2'."),
            ]
            .into_iter()
            .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
            .collect(),
        };
        let cat = std::sync::Arc::new(
            ail_config::Catalog::build(&test_off, snap, cfg.clone(), &["c1".to_string(), "c2".to_string()])
                .expect("catalog"),
        );
        bench
            .store
            .write(HotDb::Desk, move |tx| {
                let mut ctx = Ctx {
                    tx,
                    clock: &*clock,
                    official: &test_off,
                    cfg: &cfg,
                    catalog: Some(cat),
                    online: &online,
                };
                Engine::apply(&mut ctx, Actor::Client(LINUX_PROJECT_HOST.to_string()), end_cmd)
            })
            .await
            .expect("finish implement with online MachineSet")
    };

    let SessionsEffect::Open {
        session_id: review_id,
        harness: rev_harness,
        project: rev_project,
        cwd: rev_cwd,
        machines: rev_machines,
        ..
    } = only_effect(&catalog, WINDOWS_REVIEWER)
    else {
        panic!("review node opens on Windows c1: {:?}", catalog.effects);
    };
    let review_id = review_id.clone();
    assert_eq!(rev_harness["name"], json!("claude"));
    assert_eq!((rev_project, rev_cwd), (&None, &None), "Windows opens in local draft dir");
    assert_eq!(
        rev_machines,
        &vec![MachineDir {
            name: LINUX_PROJECT_HOST.to_string(),
            cwd: WORKTREE_PATH.to_string(),
        }],
        "MachineSet mounts Linux c2 directly at the active worktree directory"
    );

    let opened_rev = bench
        .apply(
            Actor::Client(WINDOWS_REVIEWER.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: review_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "claude-rev-1".to_string(),
                    cwd: WINDOWS_DRAFT_DIR.to_string(),
                    interactive: true,
                    boot_duration_ms: 12,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("Windows reviewer opened");

    let (rev_turn_id, rev_input, rev_inspect) = opened_rev
        .effects
        .iter()
        .find_map(|fx| match (&fx.client[..], &fx.action) {
            (
                WINDOWS_REVIEWER,
                EffectAction::Sessions(SessionsEffect::Turn {
                    turn_id,
                    input,
                    inspect,
                    ..
                }),
            ) => Some((turn_id.clone(), input.clone(), inspect.clone())),
            _ => None,
        })
        .expect("Turn dispatched to Windows c1");
    let inspect = rev_inspect.expect("git_archive turn carries TurnInspect");
    assert_eq!(
        inspect.client, LINUX_PROJECT_HOST,
        "TurnInspect targets Linux worktree host c2, NOT Windows session host c1"
    );
    let inject = rev_input.inject.as_ref().expect("first turn carries context injection");
    assert!(
        inject.items.iter().any(|item| {
            item.name == "remote_workspace"
                && item.value["host"] == json!("c2")
                && item.value["worktree"] == json!(WORKTREE_PATH)
        }),
        "remote_workspace points Windows Claude straight to Linux worktree: {:?}",
        inject.items
    );

    let reviewed = bench
        .apply(
            Actor::Client(WINDOWS_REVIEWER.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: review_id.clone(),
                turn_id: rev_turn_id,
                input: rev_input,
                inspected: Some(Ok(Inspection {
                    head: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
                    clean: true,
                    changed_paths: vec!["src/can_filter.c".to_string()],
                })),
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "approved".to_string(),
                        content: json!({ "text": "Reviewed via host='c2', LGTM." }),
                    }],
                    raw: "approved".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: Some(json!({ "state": "done", "summary": "LGTM", "verdict": "pass" })),
                    duration_ms: 18,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("Windows reviewer approves");

    assert!(
        reviewed.effects.iter().any(|fx| {
            fx.client == LINUX_PROJECT_HOST && matches!(fx.action, EffectAction::Worktree(WorktreeEffect::Land { .. }))
        }),
        "WorktreeEffect::Land executes on Linux project host c2: {:?}",
        reviewed.effects
    );

    // Verify cold reopen after worktree closes still reopens on Windows in its local draft dir (not project='app').
    bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Close {
                session_id: review_id.clone(),
            }),
        )
        .await
        .expect("close Windows reviewer");
    bench
        .apply(
            Actor::Client(WINDOWS_REVIEWER.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: review_id.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("Windows reviewer closed");
    let woken = bench.say(&review_id, "summarize review notes").await;
    let SessionsEffect::Open { project, cwd, .. } = only_effect(&woken, WINDOWS_REVIEWER) else {
        panic!("cold reopen on Windows c1: {:?}", woken.effects);
    };
    assert_eq!(
        (project, cwd.as_deref()),
        (&None, Some(WINDOWS_DRAFT_DIR)),
        "cold reopen stays in Windows draft dir even after remote Linux worktree closes"
    );
}
