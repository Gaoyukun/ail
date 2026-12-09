mod support;

use std::collections::BTreeMap;

use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::sessions::{
    Block, Inspection, SessionsCommand, SessionsEffect, TurnEnd, TurnFailure, TurnInput,
};
use ail_engine::zones::tools::machines::MachineDir;
use ail_engine::zones::worktree::{Settled as WtSettled, WorktreeCommand, WorktreeEffect};
use ail_engine::{Actor, Command, EffectAction, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, goal_created, only_effect, turn_effect};

const WIN_CLIENT: &str = "c1";
const LINUX_CLIENT: &str = "c2";
const WORKTREE_PATH: &str = "/projects/.worktrees/quota-card/app";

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
  - name: code-and-review
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: coder}
      - {node: review, role: critic, rollback_to: implement, max_rounds: 2}
";

async fn setup_multi_vendor_bench(dir: &std::path::Path, instance: &str, bindings: &str) -> Bench {
    let bench = Bench::open(dir, instance).await;
    bench
        .seed("UPDATE clients SET os = 'windows' WHERE name = 'c1'".to_string())
        .await;
    bench.set_bindings(bindings);
    let pushed = bench
        .apply(
            Actor::Client(WIN_CLIENT.to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef11".to_string()),
                ]),
                files: [
                    ("main/.ail/main.yaml", MAIN_YAML),
                    ("tools/.ail/plugin.yaml", PLUGIN_YAML),
                    ("tools/.ail/prompts/coder.md", "Implement feature."),
                    ("tools/.ail/prompts/critic.md", "Blind-review feature."),
                ]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                .collect(),
            }),
        )
        .await
        .expect("push config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));
    bench
}

fn quota_failure(line: &str, process_alive: bool) -> TurnFailure {
    TurnFailure {
        code: "TURN_FAILED".to_string(),
        message: line.to_string(),
        reason: Some("agent_error".to_string()),
        exit_code: None,
        signal: None,
        output_tail: String::new(),
        duration_ms: Some(10),
        process_alive: Some(process_alive),
        injection: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_imminent_reset_waits_in_place_without_rotating_or_losing_context() {
    let dir = temp_dir();
    let bindings = "
- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}
- {scope: role, key: official/assistant, harness: antigravity, model: gemini-4-neon}
";
    let bench = setup_multi_vendor_bench(dir.path(), "dev-e08-quota-imminent", bindings).await;
    let (_, session_id) = bench.chat_node("imminent").await;
    let posted = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: session_id.clone(),
                by: ail_engine::zones::sessions::StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "finish module" }),
            }),
        )
        .await
        .expect("post");
    let (turn_id, input): (String, TurnInput) = {
        let (t, i) = turn_effect(&posted, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };

    let failed = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.clone(),
                turn_id,
                input,
                failure: quota_failure("usage limit reached; resets in 12m", true),
            }),
        )
        .await
        .expect("imminent quota hit");
    assert!(failed.effects.is_empty(), "waits in-place instead of rotating: {:?}", failed.effects);
    let row = bench.session(&session_id).await;
    assert_eq!(row["context_epoch"], json!(0), "context epoch preserved");
    let expected_retry = bench.now() + 12 * 60_000 + 5_000;
    assert_eq!(
        bench.rows("SELECT quota_retry_at FROM sessions WHERE id = ?1", &session_id).await,
        [[json!(expected_retry)]]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_pool_rotates_once_then_cross_vendor_fails_over_with_heterogeneous_cross_machine_reviewer() {
    let dir = temp_dir();
    let bindings = "
- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}
- {scope: role, key: official/router, harness: antigravity, model: gemini-4-neon}
- {scope: role, key: official/assistant, harness: claude, model: opus, thinking: high, client_name: c1}
";
    let bench = setup_multi_vendor_bench(dir.path(), "dev-e08-quota-hetero", bindings).await;

    let created = bench
        .create("Story", Some("tools/code-and-review"), "harden retry latch")
        .await
        .expect("create Story");
    let (_, _, implement_id, _) = {
        let wt_id = created
            .effects
            .iter()
            .find_map(|fx| match &fx.action {
                EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. }) => Some(*worktree_id),
                _ => None,
            })
            .expect("worktree add");
        let added = bench
            .apply(
                Actor::Client(LINUX_CLIENT.to_string()),
                Command::Worktree(WorktreeCommand::Settle {
                    worktree_id: wt_id,
                    settled: WtSettled::Added {
                        path: WORKTREE_PATH.to_string(),
                        branch: "ail/quota-card".to_string(),
                        base: "1111111111111111111111111111111111111111".to_string(),
                    },
                }),
            )
            .await
            .expect("worktree added");
        let SessionsEffect::Open { session_id, harness, .. } = only_effect(&added, LINUX_CLIENT) else {
            panic!("expected open: {:?}", added.effects);
        };
        assert_eq!(harness["name"], json!("codex"));
        (String::new(), String::new(), session_id.clone(), String::new())
    };

    // 1st quota hit on codex (Account A) -> rotates in-place on codex to try Account B!
    let opened_a = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (t1, i1) = {
        let (t, i) = turn_effect(&opened_a, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let hit1 = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: implement_id.clone(),
                turn_id: t1,
                input: i1,
                failure: quota_failure("usage limit reached on account A", false),
            }),
        )
        .await
        .expect("1st quota hit rotates pool");
    let SessionsEffect::Open { harness: h_b, .. } = only_effect(&hit1, LINUX_CLIENT) else {
        panic!("expected pool rotation reopen on codex: {:?}", hit1.effects);
    };
    assert_eq!(h_b["name"], json!("codex"), "1st hit tries second codex account in pool");

    // 2nd quota hit on codex (Account B also 7d 100%!) -> immediately fails over to Linux antigravity!
    let opened_b = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (t2, i2) = {
        let (t, i) = turn_effect(&opened_b, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let hit2 = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: implement_id.clone(),
                turn_id: t2,
                input: i2,
                failure: quota_failure("usage limit reached on account B (7d exhausted)", false),
            }),
        )
        .await
        .expect("2nd quota hit fails over across vendors");
    let SessionsEffect::Open { harness: h_agy, settings: s_agy, .. } = only_effect(&hit2, LINUX_CLIENT) else {
        panic!("expected cross-vendor failover to antigravity: {:?}", hit2.effects);
    };
    assert_eq!(h_agy["name"], json!("antigravity"), "author falls back to zero-Claude-cost antigravity");
    assert_eq!(s_agy.model.as_deref(), Some("gemini-4-neon"));

    // Author (antigravity) finishes implement -> hands off to review node (primary binding: codex)
    let opened_agy = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (t3, i3) = {
        let (t, i) = turn_effect(&opened_agy, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let impl_done = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: implement_id.clone(),
                turn_id: t3,
                input: i3,
                inspected: Some(Ok(Inspection {
                    head: "2222222222222222222222222222222222222222".to_string(),
                    clean: true,
                    changed_paths: vec!["src/lib.rs".to_string()],
                })),
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "done".to_string(),
                        content: json!({ "text": "retry latch fixed." }),
                    }],
                    raw: "done".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: Some(json!({ "state": "done", "summary": "retry latch fixed", "task_id": "quota-card" })),
                    duration_ms: 15,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("implement done");
    let review_id = impl_done
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Sessions(SessionsEffect::Open { session_id, harness, .. })
                if session_id != &implement_id =>
            {
                assert_eq!(harness["name"], json!("codex"));
                Some(session_id.clone())
            }
            _ => None,
        })
        .expect("review opens on codex");

    // Reviewer on codex hits pool exhaustion (2 hits with live process on hit 2 to test Close -> Client Hop -> Open!)
    let rev_open_a = bench.live_opened(LINUX_CLIENT, &review_id).await;
    let (rt1, ri1) = {
        let (t, i) = turn_effect(&rev_open_a, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let rev_hit1 = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: review_id.clone(),
                turn_id: rt1,
                input: ri1,
                failure: quota_failure("usage limit reached on codex A", false),
            }),
        )
        .await
        .expect("reviewer 1st quota hit");
    assert!(matches!(only_effect(&rev_hit1, LINUX_CLIENT), SessionsEffect::Open { .. }));

    let rev_open_b = bench.live_opened(LINUX_CLIENT, &review_id).await;
    let (rt2, ri2) = {
        let (t, i) = turn_effect(&rev_open_b, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let online = vec![
        MachineDir {
            name: WIN_CLIENT.to_string(),
            cwd: "C:\\Users\\alice".to_string(),
        },
        MachineDir {
            name: LINUX_CLIENT.to_string(),
            cwd: "/workspace/dev".to_string(),
        },
    ];
    let rev_hit2 = bench
        .apply_online(
            Actor::Client(LINUX_CLIENT.to_string()),
            online.clone(),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: review_id.clone(),
                turn_id: rt2,
                input: ri2,
                failure: quota_failure("usage limit reached on codex B", true),
            }),
        )
        .await
        .expect("reviewer 2nd quota hit with process_alive=true");
    // Old process on LINUX_CLIENT is closed first
    assert!(matches!(only_effect(&rev_hit2, LINUX_CLIENT), SessionsEffect::Close { .. }));

    // Once LINUX_CLIENT confirms Closed, reviewer hops across machines to WIN_CLIENT (claude opus)
    // because author ran on antigravity (Author != Reviewer heterogeneity!)
    let closed_linux = bench
        .apply_online(
            Actor::Client(LINUX_CLIENT.to_string()),
            online,
            Command::Sessions(SessionsCommand::Closed {
                session_id: review_id.clone(),
                killed_pids: vec![42],
            }),
        )
        .await
        .expect("linux client closes old codex reviewer");
    let SessionsEffect::Open {
        harness: rev_fallback_harness,
        settings: rev_fallback_settings,
        machines: rev_machines,
        cwd: rev_cwd,
        ..
    } = only_effect(&closed_linux, WIN_CLIENT)
    else {
        panic!("expected reviewer to hop to WIN_CLIENT claude: {:?}", closed_linux.effects);
    };
    assert_eq!(
        rev_fallback_harness["name"],
        json!("claude"),
        "Author != Reviewer excludes antigravity and borrows Windows claude"
    );
    assert_eq!(rev_fallback_settings.model.as_deref(), Some("opus"));
    assert_eq!(rev_cwd, &None, "remote borrowed reviewer opens in remote draft dir");
    assert_eq!(
        rev_machines,
        &vec![MachineDir {
            name: LINUX_CLIENT.to_string(),
            cwd: WORKTREE_PATH.to_string(),
        }],
        "MachineSet points borrowed Windows reviewer directly at the Linux worktree"
    );
    let _ = goal_created;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_vendor_reviewer_rotates_account_pool_even_without_third_vendor_and_respects_pinned_client_and_unit_boundaries() {
    let dir = temp_dir();
    // 2-vendor agy-claude mode: Linux author = antigravity, Windows reviewer = claude (pinned to WIN_CLIENT c1)
    let bindings = "
- {scope: tier, key: default, harness: antigravity, model: gemini-4-neon, thinking: high}
- {scope: role, key: tools/critic, harness: claude, model: opus, thinking: xhigh, client_name: c1}
";
    let bench = setup_multi_vendor_bench(dir.path(), "dev-e08-quota-2vendor-review", bindings).await;

    let online = vec![
        MachineDir {
            name: WIN_CLIENT.to_string(),
            cwd: "C:\\\\Users\\\\alice".to_string(),
        },
        MachineDir {
            name: LINUX_CLIENT.to_string(),
            cwd: "/workspace/dev".to_string(),
        },
    ];
    let created = bench
        .apply_online(
            Actor::Human,
            online.clone(),
            Command::Orchestration(ail_engine::zones::orchestration::OrchestrationCommand::CreateGoal {
                kind: "Story".to_string(),
                project: "app".to_string(),
                title: "2-vendor review pool rotation".to_string(),
                request: Some("verify 2-vendor pool rotation".to_string()),
                template: Some("tools/code-and-review".to_string()),
                inputs: None,
                idempotency_key: None,
            }),
        )
        .await
        .expect("create Story");
    let wt_id = created
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. }) => Some(*worktree_id),
            _ => None,
        })
        .expect("worktree requested");
    let wt_added = bench
        .apply_online(
            Actor::Client(LINUX_CLIENT.to_string()),
            online.clone(),
            Command::Worktree(WorktreeCommand::Settle {
                worktree_id: wt_id,
                settled: WtSettled::Added {
                    path: WORKTREE_PATH.to_string(),
                    branch: "ail/w_2v".to_string(),
                    base: "1111111111111111111111111111111111111111".to_string(),
                },
            }),
        )
        .await
        .expect("worktree added");
    let implement_id = match only_effect(&wt_added, LINUX_CLIENT) {
        SessionsEffect::Open { session_id, harness, .. } => {
            assert_eq!(harness["name"], json!("antigravity"));
            session_id.clone()
        }
        other => panic!("expected implement Open: {other:?}"),
    };

    // Author on antigravity: test that "try again in 2 months" does NOT false-match "2 m" imminent reset,
    // AND when WIN_CLIENT is offline (`apply` with empty online list), pinned `claude` (`client_name: c1`)
    // is NOT mistakenly spawned on LINUX_CLIENT (`c2`)!
    let impl_open = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (it1, ii1) = {
        let (t, i) = turn_effect(&impl_open, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let offline_hit = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: implement_id.clone(),
                turn_id: it1,
                input: ii1,
                failure: quota_failure("usage limit reached; try again in 2 months", true),
            }),
        )
        .await
        .expect("offline quota hit");
    assert!(
        offline_hit.effects.is_empty(),
        "pinned claude on offline c1 must never spawn locally on c2: {:?}",
        offline_hit.effects
    );
    let backoff_wait = bench
        .rows("SELECT quota_retry_at FROM sessions WHERE id = ?1", &implement_id)
        .await[0][0]
        .as_i64()
        .expect("backed off");
    assert_eq!(
        backoff_wait,
        bench.now() + 10 * 60_000,
        "'2 months' must NOT parse as 2 minutes"
    );

    // Retry author and finish implement so reviewer opens on WIN_CLIENT claude
    let retried = bench
        .control(SessionsCommand::Retry {
            session_id: implement_id.clone(),
        })
        .await
        .expect("retry author");
    assert!(matches!(only_effect(&retried, LINUX_CLIENT), SessionsEffect::Close { .. }));
    let closed_author = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: implement_id.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("closed author");
    assert!(matches!(only_effect(&closed_author, LINUX_CLIENT), SessionsEffect::Open { .. }));
    let impl_reopen = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (it2, ii2) = {
        let (t, i) = turn_effect(&impl_reopen, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let impl_done = bench
        .apply_online(
            Actor::Client(LINUX_CLIENT.to_string()),
            online.clone(),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: implement_id.clone(),
                turn_id: it2,
                input: ii2,
                inspected: Some(Ok(Inspection {
                    head: "3333333333333333333333333333333333333333".to_string(),
                    clean: true,
                    changed_paths: vec!["src/lib.rs".to_string()],
                })),
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "done".to_string(),
                        content: json!({ "text": "done" }),
                    }],
                    raw: "done".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: Some(json!({ "state": "done", "summary": "done", "task_id": "2v-card" })),
                    duration_ms: 10,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("implement done");
    let review_id = impl_done
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Sessions(SessionsEffect::Open { session_id, harness, .. })
                if session_id != &implement_id && fx.client == WIN_CLIENT =>
            {
                assert_eq!(harness["name"], json!("claude"));
                Some(session_id.clone())
            }
            _ => None,
        })
        .expect("reviewer opens on WIN_CLIENT claude");

    // 1st quota hit on WIN_CLIENT claude reviewer MUST hot-rotate Account A -> Account B!
    let rev_open_a = bench.live_opened(WIN_CLIENT, &review_id).await;
    let (rt1, ri1) = {
        let (t, i) = turn_effect(&rev_open_a, WIN_CLIENT);
        (t.to_string(), i.clone())
    };
    let rev_hit1 = bench
        .apply_online(
            Actor::Client(WIN_CLIENT.to_string()),
            online.clone(),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: review_id.clone(),
                turn_id: rt1,
                input: ri1,
                failure: quota_failure("usage limit reached on Claude account A", false),
            }),
        )
        .await
        .expect("reviewer 1st quota hit rotates pool");
    match only_effect(&rev_hit1, WIN_CLIENT) {
        SessionsEffect::Open { harness, .. } => assert_eq!(harness["name"], json!("claude")),
        other => panic!("expected pool rotation Open on WIN_CLIENT claude: {other:?}"),
    }

    // 2nd quota hit (both claude accounts exhausted, no 3rd vendor bound, Author == antigravity):
    // MUST cleanly back off instead of violating Author != Reviewer!
    let rev_open_b = bench.live_opened(WIN_CLIENT, &review_id).await;
    let (rt2, ri2) = {
        let (t, i) = turn_effect(&rev_open_b, WIN_CLIENT);
        (t.to_string(), i.clone())
    };
    let rev_hit2 = bench
        .apply_online(
            Actor::Client(WIN_CLIENT.to_string()),
            online,
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: review_id.clone(),
                turn_id: rt2,
                input: ri2,
                failure: quota_failure("usage limit reached on Claude account B", true),
            }),
        )
        .await
        .expect("reviewer 2nd quota hit backs off");
    assert!(
        rev_hit2.effects.is_empty(),
        "backs off cleanly without violating Author != Reviewer: {:?}",
        rev_hit2.effects
    );
    assert_eq!(bench.session(&review_id).await["harness"], json!("claude"));
}

#[tokio::test(flavor = "multi_thread")]
async fn single_vendor_worktree_rotates_account_pool_once_and_compact_rfc3339_offset_waits_in_place() {
    let dir = temp_dir();
    let bindings = "
- {scope: tier, key: default, harness: claude, model: opus, thinking: high}
";
    let bench = setup_multi_vendor_bench(dir.path(), "dev-e08-quota-single-vendor", bindings).await;

    // 1. Compact RFC3339 offset (`+0800` without colon): `1970-01-01T08:15:00+0800` is 15m after epoch 0 (`bench.now() == 0`),
    // so it must parse as +15m (+5s buffer) imminent reset and wait in-place instead of computing 800 hours!
    let (_, imminent_id) = bench.chat_node("compact-tz").await;
    let posted = bench
        .apply(
            Actor::Engine,
            Command::Sessions(SessionsCommand::Post {
                session_id: imminent_id.clone(),
                by: ail_engine::zones::sessions::StartBy::WorkflowSend,
                origin_kind: "architect".to_string(),
                body: json!({ "text": "check parser" }),
            }),
        )
        .await
        .expect("post");
    let (t0, i0) = {
        let (t, i) = turn_effect(&posted, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let tz_hit = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: imminent_id.clone(),
                turn_id: t0,
                input: i0,
                failure: quota_failure("usage limit reached until 1970-01-01T08:15:00+0800", true),
            }),
        )
        .await
        .expect("compact rfc3339 hit");
    assert!(tz_hit.effects.is_empty());
    assert_eq!(
        bench.rows("SELECT quota_retry_at FROM sessions WHERE id = ?1", &imminent_id).await,
        [[json!(15 * 60_000 + 5_000)]],
        "compact +0800 offset parsed accurately as +08:00"
    );

    // 2. Single-vendor (`claude` only) `git_archive` worktree workflow still rotates account pool once!
    let created = bench
        .create("Story", Some("tools/code-and-review"), "refactor parser")
        .await
        .expect("create Story");
    let wt_id = created
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. }) => Some(*worktree_id),
            _ => None,
        })
        .expect("worktree add");
    let wt_added = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Worktree(WorktreeCommand::Settle {
                worktree_id: wt_id,
                settled: WtSettled::Added {
                    path: WORKTREE_PATH.to_string(),
                    branch: "ail/single-vendor".to_string(),
                    base: "1111111111111111111111111111111111111111".to_string(),
                },
            }),
        )
        .await
        .expect("worktree added");
    let implement_id = match only_effect(&wt_added, LINUX_CLIENT) {
        SessionsEffect::Open { session_id, harness, .. } => {
            assert_eq!(harness["name"], json!("claude"));
            session_id.clone()
        }
        other => panic!("expected Open: {other:?}"),
    };
    let opened_a = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (t1, i1) = {
        let (t, i) = turn_effect(&opened_a, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let hit1 = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: implement_id.clone(),
                turn_id: t1,
                input: i1,
                failure: quota_failure("usage limit reached on account A", false),
            }),
        )
        .await
        .expect("1st hit rotates claude pool even on single-vendor desk");
    match only_effect(&hit1, LINUX_CLIENT) {
        SessionsEffect::Open { harness, .. } => assert_eq!(harness["name"], json!("claude")),
        other => panic!("expected pool rotation Open on claude: {other:?}"),
    }

    // 2nd hit backs off cleanly since no 2nd vendor is bound
    let opened_b = bench.live_opened(LINUX_CLIENT, &implement_id).await;
    let (t2, i2) = {
        let (t, i) = turn_effect(&opened_b, LINUX_CLIENT);
        (t.to_string(), i.clone())
    };
    let hit2 = bench
        .apply(
            Actor::Client(LINUX_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: implement_id.clone(),
                turn_id: t2,
                input: i2,
                failure: quota_failure("usage limit reached on account B", true),
            }),
        )
        .await
        .expect("2nd hit backs off");
    assert!(hit2.effects.is_empty());
}
