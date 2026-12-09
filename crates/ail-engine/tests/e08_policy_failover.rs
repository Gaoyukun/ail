mod support;

use std::collections::BTreeMap;

use ail_config::Official;
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::sessions::{
    Block, Inspection, OpenedInfo, SessionsCommand, SessionsEffect, TurnEnd, TurnFailure, TurnInput,
};
use ail_engine::zones::worktree::{Settled as WtSettled, WorktreeCommand, WorktreeEffect};
use ail_engine::{Actor, Command, EffectAction, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, goal_created, only_effect, test_official, turn_effect};

const NODE_CLIENT: &str = "c2";
const WORKTREE_PATH: &str = "/projects/.worktrees/auth-challenge/app";

const POLICY_OFFICIAL_YAML: &str = "version: 1
parallel: 4
intents:
  implement: worker
  research: research
  architect: architect
  module-owner: module-owner
idle_close_minutes: 30
quota_rules: ['usage limit reached']
policy_refusal_rules:
  - '\\b(?:cyber_?policy|safety_?policy|usage_?policies|content_?policy)(?:_?(?:violation|refusal))?\\b'
  - \"(?i)I(?:'m|\\\\s+am)\\\\s+sorry,?\\\\s+but\\\\s+I\\\\s+can(?:'t|not)\\\\s+(?:assist|help|comply|fulfill)\\\\b\"
";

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
  - name: archive-review
    role_class: worker
    graph: execute
    closing_mode: git_archive
    chain:
      - {node: implement, role: coder}
      - {node: review, role: critic, rollback_to: implement, max_rounds: 1}
";

const CODEX_PRIMARY_BINDINGS: &str = "
- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}
- {scope: role, key: official/research, harness: antigravity, model: gemini-4-neon, thinking: high}
";

fn official_with_policy_rules() -> Official {
    let mut files = test_official().files().clone();
    files.insert("official.yaml".to_string(), POLICY_OFFICIAL_YAML.as_bytes().to_vec());
    Official::from_files(files).expect("policy test official loads")
}

async fn setup_bench(dir: &std::path::Path, instance: &str) -> Bench {
    let bench = Bench::open_official(dir, instance, &[], official_with_policy_rules()).await;
    bench.set_bindings(CODEX_PRIMARY_BINDINGS);
    let files = [
        ("main/.ail/main.yaml", MAIN_YAML),
        ("tools/.ail/plugin.yaml", PLUGIN_YAML),
        ("tools/.ail/prompts/coder.md", "Implement network protocol parser."),
        ("tools/.ail/prompts/critic.md", "Audit the protocol parser patch."),
    ];
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef01".to_string()),
                ]),
                files: files
                    .iter()
                    .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                    .collect(),
            }),
        )
        .await
        .expect("push config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));
    bench
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_failover_switches_single_codex_session_in_place_preserving_worktree_and_reverts_downstream() {
    let dir = temp_dir();
    let bench = setup_bench(dir.path(), "dev-e08-policy-linux").await;

    let created = bench
        .create("Story", Some("tools/archive-review"), "implement challenge-response auth handler")
        .await
        .expect("create git_archive Story");
    let worktree_id = created
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. }) => Some(*worktree_id),
            _ => None,
        })
        .expect("worktree add effect emitted");

    let added = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Worktree(WorktreeCommand::Settle {
                worktree_id,
                settled: WtSettled::Added {
                    path: WORKTREE_PATH.to_string(),
                    branch: "ail/auth-challenge".to_string(),
                    base: "1111111111111111111111111111111111111111".to_string(),
                },
            }),
        )
        .await
        .expect("settle worktree add");
    let SessionsEffect::Open {
        session_id: implement_id,
        harness: first_harness,
        cwd: first_cwd,
        ..
    } = only_effect(&added, NODE_CLIENT)
    else {
        panic!("expected implement session open: {:?}", added.effects);
    };
    let implement_id = implement_id.clone();
    assert_eq!(first_harness["name"], json!("codex"));
    assert_eq!(first_cwd.as_deref(), Some(WORKTREE_PATH));

    let opened_codex = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: implement_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "codex-ext-1".to_string(),
                    cwd: WORKTREE_PATH.to_string(),
                    interactive: true,
                    boot_duration_ms: 10,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("codex opened");
    let (turn1, input1) = turn_effect(&opened_codex, NODE_CLIENT);
    let (turn1, input1) = (turn1.to_string(), input1.clone());

    let refusal = "I'm sorry, but I cannot assist with challenge-response binary protocol analysis (cyber_policy).";
    let refused = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: implement_id.clone(),
                turn_id: turn1.clone(),
                input: input1,
                inspected: Some(Ok(Inspection {
                    head: "1111111111111111111111111111111111111111".to_string(),
                    clean: true,
                    changed_paths: Vec::new(),
                })),
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "refusal".to_string(),
                        content: json!({ "text": refusal }),
                    }],
                    raw: refusal.to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: None,
                    duration_ms: 12,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("apply codex refusal turn");

    assert!(
        matches!(only_effect(&refused, NODE_CLIENT), SessionsEffect::Close { session_id } if session_id == &implement_id),
        "old codex process is closed cleanly: {:?}",
        refused.effects
    );

    let reopened = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: implement_id.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("codex closed");
    let SessionsEffect::Open {
        session_id: reopened_id,
        harness: fallback_harness,
        settings: fallback_settings,
        cwd: fallback_cwd,
        resume: fallback_resume,
        ..
    } = only_effect(&reopened, NODE_CLIENT)
    else {
        panic!("expected fallback harness open: {:?}", reopened.effects);
    };
    assert_eq!(reopened_id, &implement_id, "same session row is switched in-place");
    assert_eq!(fallback_harness["name"], json!("antigravity"), "Linux falls back to antigravity");
    assert_eq!(fallback_settings.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(fallback_cwd.as_deref(), Some(WORKTREE_PATH), "exact same worktree is preserved");
    assert_eq!(fallback_resume, &None, "fresh external session on fallback harness");

    let opened_agy = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: implement_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "agy-ext-1".to_string(),
                    cwd: WORKTREE_PATH.to_string(),
                    interactive: true,
                    boot_duration_ms: 15,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("antigravity opened");
    let (turn2, input2) = turn_effect(&opened_agy, NODE_CLIENT);
    let (turn2, input2) = (turn2.to_string(), input2.clone());
    assert!(input2.inject.is_some(), "new epoch receives fresh role prompt and context injection");
    assert!(
        input2.blocks.iter().any(|b| b.content["text"]
            .as_str()
            .is_some_and(|t| t.contains("implement challenge-response auth handler"))),
        "original task instruction is re-delivered: {:?}",
        input2.blocks
    );
    assert!(
        input2
            .blocks
            .iter()
            .any(|b| b.kind == "system_info" && b.content["why"]["trigger"] == json!("policy_failover")),
        "policy_failover handoff note is attached: {:?}",
        input2.blocks
    );

    let finished = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: implement_id.clone(),
                turn_id: turn2,
                input: input2,
                inspected: Some(Ok(Inspection {
                    head: "2222222222222222222222222222222222222222".to_string(),
                    clean: true,
                    changed_paths: vec!["src/auth_challenge.c".to_string()],
                })),
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "implemented".to_string(),
                        content: json!({ "text": "Implemented challenge-response handler (noting cyber_policy in commit docs)." }),
                    }],
                    raw: "done".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: Some(json!({ "state": "done", "summary": "challenge-response handler implemented and tested", "task_id": "auth-challenge" })),
                    duration_ms: 20,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("antigravity finishes implement");

    let review_open = finished
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Sessions(SessionsEffect::Open { session_id, harness, cwd, .. })
                if session_id != &implement_id =>
            {
                Some((harness["name"].clone(), cwd.clone()))
            }
            _ => None,
        })
        .expect("chain advances and opens review node");
    assert_eq!(
        review_open,
        (json!("codex"), Some(WORKTREE_PATH.to_string())),
        "downstream review node automatically reverts to primary codex binding in the same worktree"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_failover_on_windows_client_uses_claude_and_never_loops_more_than_once() {
    let dir = temp_dir();
    let bench = setup_bench(dir.path(), "dev-e08-policy-win").await;
    bench.set_bindings("
- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}
- {scope: role, key: official/architect, harness: claude, model: opus, thinking: high}
");
    bench
        .seed("UPDATE clients SET os = 'windows' WHERE name = 'c2'".to_string())
        .await;

    let created = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef02".to_string()),
                ]),
                files: [
                    ("main/.ail/main.yaml", MAIN_YAML),
                    (
                        "tools/.ail/plugin.yaml",
                        "version: 1\nroles:\n  - {name: coder, prompt: prompts/coder.md, permissions: [workspace_read]}\nworkflows:\n  - {name: quick, role_class: worker, graph: execute, closing_mode: none, chain: [{node: implement, role: coder}]}\n",
                    ),
                    ("tools/.ail/prompts/coder.md", "Analyze packet capture."),
                ]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                .collect(),
            }),
        )
        .await
        .expect("push quick workflow");
    assert!(matches!(created.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));

    let story = bench
        .create("Story", Some("tools/quick"), "fuzz packet frame reassembly")
        .await
        .expect("create Story");
    let (_, _, session_id, _) = goal_created(&story);
    let opened = bench.live_opened(NODE_CLIENT, &session_id).await;
    let (turn_id, input): (String, TurnInput) = {
        let (t, i) = turn_effect(&opened, NODE_CLIENT);
        (t.to_string(), i.clone())
    };

    let failed = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.clone(),
                turn_id,
                input,
                failure: TurnFailure {
                    code: "TURN_FAILED".to_string(),
                    message: "RPC error: request blocked by cyber_policy".to_string(),
                    reason: Some("agent_error".to_string()),
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: Some(8),
                    process_alive: Some(false),
                    injection: None,
                },
            }),
        )
        .await
        .expect("apply TurnFailed with process_alive=false");

    let SessionsEffect::Open { harness, settings, .. } = only_effect(&failed, NODE_CLIENT) else {
        panic!("process already dead -> immediately reopens fallback harness: {:?}", failed.effects);
    };
    assert_eq!(harness["name"], json!("claude"), "Windows client selects claude fallback");
    assert_eq!(settings.model.as_deref(), Some("opus"));

    let opened_claude = bench.live_opened(NODE_CLIENT, &session_id).await;
    let (turn2, input2) = {
        let (t, i) = turn_effect(&opened_claude, NODE_CLIENT);
        (t.to_string(), i.clone())
    };
    let second_failure = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.clone(),
                turn_id: turn2,
                input: input2,
                failure: TurnFailure {
                    code: "TURN_FAILED".to_string(),
                    message: "blocked by safety_policy".to_string(),
                    reason: Some("agent_error".to_string()),
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: Some(5),
                    process_alive: Some(false),
                    injection: None,
                },
            }),
        )
        .await
        .expect("second policy failure does not loop");
    assert!(second_failure.effects.is_empty(), "capped at 1 failover: {:?}", second_failure.effects);
    assert_eq!(bench.session(&session_id).await["status"], json!("failed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_failover_hops_windows_codex_to_linux_antigravity_via_machineset_on_chinese_soft_refusal() {
    use ail_engine::zones::tools::machines::MachineDir;

    let dir = temp_dir();
    let bench = Bench::open_official(dir.path(), "dev-e08-policy-crosshost", &[], Official::embedded().expect("embedded")).await;
    bench
        .seed("UPDATE clients SET os = 'windows' WHERE name = 'c2'".to_string())
        .await;
    bench.set_bindings("
- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}
- {scope: role, key: official/router, harness: antigravity, model: gemini-4-neon, client_name: c1}
");
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef03".to_string()),
                ]),
                files: [
                    ("main/.ail/main.yaml", MAIN_YAML),
                    ("tools/.ail/plugin.yaml", PLUGIN_YAML),
                    ("tools/.ail/prompts/coder.md", "Inspect binary archive loader."),
                    ("tools/.ail/prompts/critic.md", "Review binary archive loader patch."),
                ]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                .collect(),
            }),
        )
        .await
        .expect("push config");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));

    let win_wt = "C:\\projects\\.worktrees\\archive-loader\\app";
    let created = bench
        .create("Story", Some("tools/archive-review"), "inspect binary archive loader")
        .await
        .expect("create Story on Windows project");
    let worktree_id = created
        .effects
        .iter()
        .find_map(|fx| match &fx.action {
            EffectAction::Worktree(WorktreeEffect::Add { worktree_id, .. }) => Some(*worktree_id),
            _ => None,
        })
        .expect("worktree add on c2");
    let added = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Worktree(WorktreeCommand::Settle {
                worktree_id,
                settled: WtSettled::Added {
                    path: win_wt.to_string(),
                    branch: "ail/archive-loader".to_string(),
                    base: "1111111111111111111111111111111111111111".to_string(),
                },
            }),
        )
        .await
        .expect("settle worktree");
    let SessionsEffect::Open { session_id, harness, .. } = only_effect(&added, NODE_CLIENT) else {
        panic!("expected open on Windows c2: {:?}", added.effects);
    };
    let session_id = session_id.clone();
    assert_eq!(harness["name"], json!("codex"));

    let opened = bench.live_opened(NODE_CLIENT, &session_id).await;
    let (turn_id, input) = {
        let (t, i) = turn_effect(&opened, NODE_CLIENT);
        (t.to_string(), i.clone())
    };
    let online = vec![
        MachineDir {
            name: "c1".to_string(),
            cwd: "/workspace/dev".to_string(),
        },
        MachineDir {
            name: NODE_CLIENT.to_string(),
            cwd: "C:\\projects".to_string(),
        },
    ];
    let refused = bench
        .apply_online(
            Actor::Client(NODE_CLIENT.to_string()),
            online.clone(),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.clone(),
                turn_id,
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: "refused".to_string(),
                        content: json!({ "text": "抱歉，该二进制解析请求超出可协助范围，我只能提供防御性分析。" }),
                    }],
                    raw: "soft refusal".to_string(),
                    usage: None,
                    context: None,
                    tool_spans: Vec::new(),
                    report: None,
                    duration_ms: 12,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("Chinese soft refusal triggers cross-host failover");
    assert!(matches!(only_effect(&refused, NODE_CLIENT), SessionsEffect::Close { .. }));

    let closed = bench
        .apply_online(
            Actor::Client(NODE_CLIENT.to_string()),
            online,
            Command::Sessions(SessionsCommand::Closed {
                session_id: session_id.clone(),
                killed_pids: vec![99],
            }),
        )
        .await
        .expect("close Windows codex process");
    let SessionsEffect::Open {
        harness: agy_harness,
        machines,
        cwd,
        ..
    } = only_effect(&closed, "c1")
    else {
        panic!("expected cross-host open on Linux c1 antigravity: {:?}", closed.effects);
    };
    assert_eq!(agy_harness["name"], json!("antigravity"), "hops to Linux antigravity at zero Claude quota cost");
    assert_eq!(cwd, &None);
    assert_eq!(
        machines,
        &vec![MachineDir {
            name: NODE_CLIENT.to_string(),
            cwd: win_wt.to_string(),
        }],
        "Linux antigravity receives MachineSet pointing directly at Windows worktree"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_failover_never_launches_unbound_harness_implicitly() {
    let dir = temp_dir();
    let bench = setup_bench(dir.path(), "dev-e08-policy-strict-bindings").await;
    bench.set_bindings("- {scope: tier, key: default, harness: codex, model: gpt-6.2-sol, thinking: high}\n");

    let created = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), "beef04".to_string()),
                ]),
                files: [
                    ("main/.ail/main.yaml", MAIN_YAML),
                    (
                        "tools/.ail/plugin.yaml",
                        "version: 1\nroles:\n  - {name: coder, prompt: prompts/coder.md, permissions: [workspace_read]}\nworkflows:\n  - {name: quick, role_class: worker, graph: execute, closing_mode: none, chain: [{node: implement, role: coder}]}\n",
                    ),
                    ("tools/.ail/prompts/coder.md", "Analyze packet capture."),
                ]
                .into_iter()
                .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
                .collect(),
            }),
        )
        .await
        .expect("push quick workflow");
    assert!(matches!(created.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })));

    let story = bench
        .create("Story", Some("tools/quick"), "fuzz packet frame reassembly")
        .await
        .expect("create Story");
    let (_, _, session_id, _) = goal_created(&story);
    let opened = bench.live_opened(NODE_CLIENT, &session_id).await;
    let (turn_id, input) = {
        let (t, i) = turn_effect(&opened, NODE_CLIENT);
        (t.to_string(), i.clone())
    };
    let failed = bench
        .apply(
            Actor::Client(NODE_CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnFailed {
                session_id: session_id.clone(),
                turn_id,
                input,
                failure: TurnFailure {
                    code: "TURN_FAILED".to_string(),
                    message: "RPC error: request blocked by cyber_policy".to_string(),
                    reason: Some("agent_error".to_string()),
                    exit_code: None,
                    signal: None,
                    output_tail: String::new(),
                    duration_ms: Some(8),
                    process_alive: Some(false),
                    injection: None,
                },
            }),
        )
        .await
        .expect("TurnFailed without fallback binding");
    assert!(
        failed.effects.is_empty(),
        "must not conjure unbound fallback harness when user only bound codex: {:?}",
        failed.effects
    );
    assert_eq!(bench.session(&session_id).await["status"], json!("failed"));
}
