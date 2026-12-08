mod support;

use std::collections::BTreeMap;

use ail_config::Official;
use ail_engine::zones::config::{ConfigCommand, ConfigReply};
use ail_engine::zones::sessions::{
    Block, ContextUsage, InjectFile, OpenedInfo, Owner, SessionsCommand, TurnEnd, TurnInput,
};
use ail_engine::{Actor, Command, EngineError, INVALID_ARGUMENT, Outcome, Reply};
use ail_testkit::temp_dir;
use serde_json::json;

use support::{Bench, PLUGIN_YAML, ROUTER, goal_created, turn_effect};

const CLIENT: &str = "c2";
const CHATTER: &str = "tools/chatter";
const CHATTER_FILE: &str = "tools/.ail/prompts/chatter.md";
const CHATTER_PROMPT: &str = "You are the chatter of the tools plugin.\n";
const MAIN_YAML: &str = "version: 1
projects:
  - {name: main, kind: main}
  - {name: tools, kind: plugin}
  - {name: app, kind: repo, client: c2}
";
const OVER: ContextUsage = ContextUsage { used: 170_000, size: 200_000 };
const NOTE: &str = "The user wants the export before the redesign.";

fn chatter_plugin() -> String {
    PLUGIN_YAML.replacen(
        "roles:\n",
        "roles:\n  - {name: chatter, prompt: prompts/chatter.md, permissions: [workspace_read]}\n",
        1,
    )
}

fn official_prompt(path: &str) -> InjectFile {
    let official = Official::embedded().expect("the embedded official");
    let bytes = official.files().get(path).unwrap_or_else(|| panic!("the official set has {path}"));
    InjectFile {
        path: format!("official/{path}"),
        text: Some(String::from_utf8(bytes.clone()).expect("an official prompt is UTF-8")),
    }
}

fn chatter_prompt() -> InjectFile {
    InjectFile {
        path: "tools/prompts/chatter.md".to_string(),
        text: Some(CHATTER_PROMPT.to_string()),
    }
}

fn turn(outcome: &Outcome, client: &str) -> (String, TurnInput) {
    let (turn_id, input) = turn_effect(outcome, client);
    (turn_id.to_string(), input.clone())
}

fn paths(input: &TurnInput) -> Vec<&str> {
    let inject = input.inject.as_ref().unwrap_or_else(|| panic!("the turn is injected: {input:?}"));
    inject.files.iter().map(|file| file.path.as_str()).collect()
}

fn lead(input: &TurnInput) -> &InjectFile {
    let inject = input.inject.as_ref().unwrap_or_else(|| panic!("the turn is injected: {input:?}"));
    inject.files.first().unwrap_or_else(|| panic!("the injection lists files: {inject:?}"))
}

async fn message(bench: &Bench, session_id: &str, text: &str) -> Result<Outcome, EngineError> {
    bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Message {
                session_id: session_id.to_string(),
                text: text.to_string(),
            }),
        )
        .await
}

async fn end(bench: &Bench, session_id: &str, turn_id: &str, input: TurnInput, text: &str, context: Option<ContextUsage>) -> Outcome {
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::TurnEnded {
                session_id: session_id.to_string(),
                turn_id: turn_id.to_string(),
                input,
                inspected: None,
                end: TurnEnd {
                    stop_reason: "end_turn".to_string(),
                    blocks: vec![Block {
                        kind: "assistant_message".to_string(),
                        summary: text.chars().take(40).collect(),
                        content: json!({ "text": text }),
                    }],
                    raw: text.to_string(),
                    usage: None,
                    context,
                    tool_spans: Vec::new(),
                    report: None,
                    duration_ms: 5,
                    ttft_ms: None,
                    process_alive: true,
                    injection: None,
                },
            }),
        )
        .await
        .expect("the turn end is applied")
}

async fn push(bench: &Bench, tools_commit: &str, plugin: &str, prompt: Option<&[u8]>) {
    let mut files = BTreeMap::from([
        ("main/.ail/main.yaml".to_string(), MAIN_YAML.as_bytes().to_vec()),
        ("tools/.ail/plugin.yaml".to_string(), plugin.as_bytes().to_vec()),
        ("tools/.ail/scripts/check.txt".to_string(), b"probe".to_vec()),
    ]);
    if let Some(bytes) = prompt {
        files.insert(CHATTER_FILE.to_string(), bytes.to_vec());
    }
    let pushed = bench
        .apply(
            Actor::Client("c1".to_string()),
            Command::Config(ConfigCommand::PushConfig {
                commits: BTreeMap::from([
                    ("main".to_string(), "c0ffee".to_string()),
                    ("tools".to_string(), tools_commit.to_string()),
                ]),
                files,
            }),
        )
        .await
        .expect("push the configuration");
    assert!(matches!(pushed.reply, Reply::Config(ConfigReply::ConfigAccepted { .. })), "{:?}", pushed.reply);
}

fn refused(result: Result<Outcome, EngineError>, parts: &[&str]) {
    let err = result.expect_err("the first turn cannot take its role prompt");
    assert_eq!(err.code, INVALID_ARGUMENT, "{err:?}");
    for part in parts {
        assert!(err.message.contains(part), "the refusal names {part:?}: {}", err.message);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_the_role_prompt_leads_the_first_turn_of_a_workflow_node_the_router_and_a_plugin_role() {
    let dir = temp_dir();
    let plugin = chatter_plugin();
    let bench = Bench::open_with(
        dir.path(),
        "dev-e08-9-role",
        &[("tools/.ail/plugin.yaml", plugin.as_str()), (CHATTER_FILE, CHATTER_PROMPT)],
    )
    .await;
    let (_, node) = bench.node("impl", "worker", &["workspace_read"]).await;
    let router = bench.live_role_session(Owner::Server, ROUTER, "c1").await;
    let (_, chatter) = bench.node_as("chat", "worker", &["workspace_read"], CHATTER).await;

    for (id, client, prompt) in [
        (&node, CLIENT, official_prompt("prompts/assistant.md")),
        (&router, "c1", official_prompt("prompts/router.md")),
        (&chatter, CLIENT, chatter_prompt()),
    ] {
        let said = bench.say(id, "start").await;
        let (_, input) = turn(&said, client);
        assert_eq!(
            paths(&input)[..2],
            [prompt.path.as_str(), "official/docs/glossary.md"],
            "{id}: the role prompt comes first, then the glossary"
        );
        assert_eq!(lead(&input), &prompt, "{id}: the whole prompt text goes with the injection");
        assert_eq!(input.blocks.len(), 1, "{id}: the human message stays its own block: {:?}", input.blocks);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_the_first_turn_of_a_new_context_epoch_takes_the_role_prompt_again() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-epoch").await;
    let router = bench.live_role_session(Owner::Server, ROUTER, CLIENT).await;
    let prompt = official_prompt("prompts/router.md");

    let (t1, input) = turn(&bench.say(&router, "status?").await, CLIENT);
    assert_eq!(lead(&input), &prompt, "epoch 0 starts with the role prompt");
    let (h, handoff) = turn(&end(&bench, &router, &t1, input, "ok", Some(OVER)).await, CLIENT);
    assert!(handoff.handoff && handoff.inject.is_none(), "the handoff turn stays in the old context: {handoff:?}");
    let queued = bench.say(&router, "and now?").await;
    assert!(queued.effects.is_empty(), "the message waits for the handoff: {:?}", queued.effects);
    end(&bench, &router, &h, handoff, NOTE, None).await;
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Closed {
                session_id: router.clone(),
                killed_pids: Vec::new(),
            }),
        )
        .await
        .expect("the client reports the old context closed");

    let (t3, input) = turn(&bench.live_opened(CLIENT, &router).await, CLIENT);
    assert_eq!(bench.session(&router).await["context_epoch"], json!(1));
    assert_eq!(lead(&input), &prompt, "epoch 1 starts with the role prompt again");
    let inject = input.inject.as_ref().expect("the first turn of epoch 1 is injected");
    assert!(inject.items.iter().any(|item| item.name == "handoff_note"), "{inject:?}");

    end(&bench, &router, &t3, input, "done", None).await;
    let (_, input) = turn(&bench.say(&router, "next").await, CLIENT);
    assert_eq!(input.inject, None, "only the first turn of an epoch is injected");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_a_human_direct_chat_session_takes_no_role_prompt_but_the_rest_of_the_injection() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-user").await;
    let chat = bench.live_role_session(Owner::User, "user", CLIENT).await;
    let (_, input) = turn(&bench.say(&chat, "hello").await, CLIENT);
    assert_eq!(paths(&input), ["official/docs/glossary.md"], "the glossary leads; no role prompt");
    assert!(lead(&input).text.is_some(), "the glossary goes with its text: {input:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_a_script_engine_session_gets_no_context_injection() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-script").await;
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (_, _, session_id, _) = goal_created(&created);
    let opened = bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.clone(),
                opened: OpenedInfo {
                    external_session_id: String::new(),
                    cwd: "/projects/app".to_string(),
                    interactive: false,
                    boot_duration_ms: 3,
                    configs: Vec::new(),
                    process_alive: false,
                },
            }),
        )
        .await
        .expect("the script node opens");
    let (_, input) = turn(&opened, CLIENT);
    assert!(input.script.is_some(), "{input:?}");
    assert_eq!(input.inject, None, "a script-engine session takes no role prompt and no context");
}

#[tokio::test(flavor = "multi_thread")]
async fn e08_9_a_role_prompt_missing_from_the_configuration_or_not_utf8_is_refused_with_invalid_argument() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e08-9-missing").await;
    push(&bench, "b0", &chatter_plugin(), Some(b"\xff\xfe not text")).await;
    let (_, chatter) = bench.node_as("chat", "worker", &["workspace_read"], CHATTER).await;
    refused(
        message(&bench, &chatter, "start").await,
        &[chatter.as_str(), CHATTER, "tools/prompts/chatter.md", "not UTF-8"],
    );

    push(&bench, "b1", PLUGIN_YAML, None).await;
    refused(message(&bench, &chatter, "start").await, &[chatter.as_str(), CHATTER, "no such role"]);
    assert_eq!(
        bench.rows("SELECT COUNT(*) FROM turns WHERE session_id = ?1", &chatter).await,
        [vec![json!(0)]],
        "a refused first turn leaves no turn behind"
    );

    let (_, scripted) = bench.node_as("scripted", "worker", &["workspace_read"], "official/worker").await;
    refused(
        message(&bench, &scripted, "start").await,
        &[scripted.as_str(), "official/worker", "does not run on a model"],
    );
    let (_, bare) = bench.node_as("bare", "worker", &["workspace_read"], "router").await;
    refused(message(&bench, &bare, "start").await, &[bare.as_str(), "router", "<owner>/<name>"]);
}
