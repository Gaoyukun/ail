mod support;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use ail_desk::{ChangeKind, Push, PushSubscription, Received};
use ail_testkit::{assert_event_contract, capture, http_request, script_fixture, temp_dir};
use ail_tools::tool_specs;
use serde_json::{Value, json};
use tokio::net::TcpStream;

use support::WAIT;
use support::world::{World, result_text, slashed};

const CLIENT: &str = "c1";
const GOALS: usize = 12;
const TOOL_MAX_BYTES: usize = 16 * 1024;
const PLUGIN_YAML: &str = "version: 1
roles:
  - name: checker
    executor: script
    script:
      mode: report_file
      argv: ['FIXTURE', '--stdout', 'x1-board', '--sleep-ms', '1500', '--write-report', '{\"state\":\"done\",\"summary\":\"checked\"}']
      timeout_s: 120
    permissions: [workspace_read]
workflows:
  - {name: check-flow, role_class: worker, graph: execute, closing_mode: none, chain: [{node: check, role: checker}]}
goals:
  - name: check
    input_schema: {type: object}
    nodes: [{id: run, workflow: check-flow}]
";
const SHORTCUTS: &str =
    "shortcuts:\n  - {name: probe, project: app, argv: ['FIXTURE', '--stdout', 'x1-shortcut-ran'], timeout_s: 30}\n";

fn bulky_plugin() -> String {
    let filler: String = (0..600)
        .map(|i| format!("# 看板 filler line {i:04} keeps this plugin file past one page\n"))
        .collect();
    format!("{PLUGIN_YAML}{filler}")
}

async fn create(world: &World, title: &str) -> (String, String) {
    let (status, created) = world
        .post(
            "/api/goals",
            json!({ "kind": "Playbook", "title": title, "template": "tools/check", "project": "app", "inputs": {} }),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let text = |key: &str| created[key].as_str().unwrap_or_else(|| panic!("{key} in {created}")).to_string();
    (text("goal_id"), created["workflow_ids"][0].as_str().expect("a workflow id").to_string())
}

async fn watch_goal(
    world: &World,
    pushes: &mut PushSubscription,
    goal_id: &str,
    state: &str,
) -> Vec<(ChangeKind, Option<String>)> {
    let mut seen = Vec::new();
    let reached = tokio::time::timeout(WAIT, async {
        loop {
            match pushes.next().await {
                Some(Received::Push(Push::Changed { kind, id })) => {
                    let ours = kind == ChangeKind::Goal && id.as_deref() == Some(goal_id);
                    seen.push((kind, id));
                    if ours && world.get(&format!("/api/goals/{goal_id}")).await.1["state"] == json!(state) {
                        return;
                    }
                }
                Some(Received::Missed(n)) => panic!("the subscription missed {n} pushes"),
                Some(Received::Push(_)) => {}
                None => panic!("the push port closed"),
            }
        }
    })
    .await;
    assert!(reached.is_ok(), "no goal push for {goal_id} reaching {state} within {WAIT:?}: {seen:?}");
    seen
}

async fn pushed(pushes: &mut PushSubscription, wanted: &[(ChangeKind, Option<String>)]) {
    let mut missing = wanted.to_vec();
    let found = tokio::time::timeout(WAIT, async {
        while !missing.is_empty() {
            match pushes.next().await {
                Some(Received::Push(Push::Changed { kind, id })) => missing.retain(|want| *want != (kind, id.clone())),
                Some(Received::Missed(n)) => panic!("the subscription missed {n} pushes"),
                Some(Received::Push(_)) => {}
                None => panic!("the push port closed"),
            }
        }
    })
    .await;
    assert!(found.is_ok(), "pushes not seen within {WAIT:?}: {missing:?}");
}

async fn readonly_status(world: &World, method: &str, path: &str) -> u16 {
    let addr = world.readonly();
    let tcp = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connect readonly {addr}: {e}"));
    http_request(tcp, &addr.to_string(), method, path, &[("Content-Type", "application/json")])
        .await
        .status
}

fn seqs(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("items in {page}"))
        .iter()
        .map(|item| item["seq"].as_i64().unwrap_or_else(|| panic!("seq in {item}")))
        .collect()
}

fn strings(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .unwrap_or_else(|| panic!("a list: {list}"))
        .iter()
        .map(|item| item[key].as_str().unwrap_or_else(|| panic!("{key} in {item}")).to_string())
        .collect()
}

async fn tool(world: &World, session: &str, name: &str, arguments: Value) -> Result<Value, String> {
    let result = world.call(session, name, arguments).await;
    let text = result_text(&result).to_string();
    assert!(text.len() <= TOOL_MAX_BYTES, "{name} answered {} bytes", text.len());
    if result["isError"] == json!(true) {
        return Err(text);
    }
    Ok(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name} answered no JSON ({e}): {text}")))
}

async fn read(world: &World, session: &str, name: &str, arguments: Value) -> Value {
    tool(world, session, name, arguments.clone())
        .await
        .unwrap_or_else(|err| panic!("{name} {arguments}: {err}"))
}

async fn http_walk(world: &World, path: &str) -> Vec<Value> {
    let mut items = Vec::new();
    let mut after = 0;
    loop {
        let (status, page) = world.get(&format!("{path}after_seq={after}&limit=5")).await;
        assert_eq!(status, 200, "{page}");
        items.extend(page["items"].as_array().expect("items").iter().cloned());
        if page["has_more"] == json!(false) {
            return items;
        }
        after = *seqs(&page).last().expect("a full page has items");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_board_and_journal_answer_over_http_push_and_desk_tools() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-x1-orch-board";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    let plugin = bulky_plugin();
    world.configure(CLIENT, CLIENT, &plugin).await;
    let long = format!("{}{}", "看板".repeat(20), "t".repeat(1_500));

    let (first, first_workflow) = create(&world, &format!("00 {long}")).await;
    let mut pushes = world.desk.push_port().subscribe();
    let seen = watch_goal(&world, &mut pushes, &first, "completed").await;
    for want in [(ChangeKind::Goals, None), (ChangeKind::Journal, None)] {
        assert!(seen.contains(&want), "the goal's transition pushes {want:?}: {seen:?}");
    }
    pushed(&mut pushes, &[(ChangeKind::Workflow, Some(first_workflow.clone()))]).await;

    let mut pushes = world.desk.push_port().subscribe();
    let (status, appended) = world
        .post("/api/journal", json!({ "summary": "x1 manual note", "goal_id": first, "detail": { "by": "x1" } }))
        .await;
    assert_eq!(status, 200, "{appended}");
    let journal_id = appended["journal_id"].as_i64().expect("journal_id");
    pushed(&mut pushes, &[(ChangeKind::Journal, None), (ChangeKind::Goal, Some(first.clone()))]).await;
    let (status, refused) = world.post("/api/journal", json!({ "summary": " " })).await;
    assert_eq!((status, &refused["code"]), (400, &json!("INVALID_ARGUMENT")), "{refused}");
    let readonly_append = readonly_status(&world, "POST", "/api/journal").await;
    assert!(matches!(readonly_append, 404 | 405), "the readonly plane cannot append: {readonly_append}");

    let mut goal_ids = vec![first.clone()];
    for i in 1..GOALS {
        goal_ids.push(create(&world, &format!("{i:02} {long}")).await.0);
    }
    for id in &goal_ids {
        world.settled_goal(id, "completed").await;
    }

    let listed = http_walk(&world, "/api/goals?").await;
    assert_eq!(strings(&json!(listed), "id"), goal_ids, "after_seq pages list every goal once, oldest first");
    for goal in &listed {
        assert_eq!(goal["state"], json!("completed"), "{goal}");
        assert_eq!(goal["nodes"], json!({ "total": 1, "by_state": { "done": 1 } }), "{goal}");
        assert_eq!(goal["project"], json!("app"));
    }
    let (status, tail) = world.get("/api/goals?limit=3").await;
    assert_eq!(status, 200, "{tail}");
    assert_eq!(strings(&tail["items"], "id"), goal_ids[GOALS - 3..].to_vec(), "the default page is the tail");
    let (status, readonly) = world.get_readonly("/api/goals?state=completed&limit=200").await;
    assert_eq!(status, 200, "{readonly}");
    assert_eq!(strings(&readonly["items"], "id"), goal_ids, "the readonly plane reads the same board");
    let (_, running) = world.get("/api/goals?state=running").await;
    assert_eq!(running["items"], json!([]));
    let (status, too_many) = world.get("/api/goals?limit=201").await;
    assert_eq!((status, &too_many["code"]), (400, &json!("PAGE_LIMIT_EXCEEDED")), "{too_many}");
    let rejected = logs.wait_for(instance, "http.page_limit_rejected", WAIT);
    assert_event_contract(&rejected, "http.page_limit_rejected");
    let (status, unknown) = world.get("/api/goals?colour=red").await;
    assert_eq!((status, &unknown["code"]), (400, &json!("INVALID_ARGUMENT")), "{unknown}");

    let (status, goal) = world.get(&format!("/api/goals/{first}")).await;
    assert_eq!(status, 200, "{goal}");
    let node = &goal["workflows"][0];
    assert_eq!(node["id"], json!(first_workflow));
    assert_eq!((&node["state"], &node["closing_state"], &node["replaced"], &node["fault"]), (&json!("done"), &json!("done"), &json!(false), &Value::Null));
    assert_eq!(node["sessions"][0]["task_state"], json!("done"), "{node}");
    assert_eq!(goal["scope_budgets"], json!([]), "a Playbook has no scope budget");
    let (status, workflow) = world.get_readonly(&format!("/api/workflows/{first_workflow}")).await;
    assert_eq!(status, 200, "{workflow}");
    assert_eq!(workflow["sessions"], node["sessions"]);

    let (status, of_first) = world.get(&format!("/api/journal?goal_id={first}&limit=200")).await;
    assert_eq!(status, 200, "{of_first}");
    let items = of_first["items"].as_array().expect("items");
    assert!(items.iter().all(|item| item["goal_id"] == json!(first)), "{of_first}");
    let kinds: BTreeSet<String> = strings(&of_first["items"], "kind").into_iter().collect();
    for kind in ["goal.created", "workflow.transition", "goal.transition", "manual"] {
        assert!(kinds.contains(kind), "{kind} in {kinds:?}");
    }
    let manual = items.iter().find(|item| item["seq"] == json!(journal_id)).expect("the appended entry");
    assert_eq!((&manual["summary"], &manual["detail"]), (&json!("x1 manual note"), &json!({ "by": "x1" })));

    let outsider = world.chat(CLIENT, &["workspace_read"]).await;
    for (name, arguments) in [("board_view", json!({})), ("catalog_read", json!({ "kind": "projects" }))] {
        let denied = tool(&world, &outsider, name, arguments).await.expect_err("no observe permission");
        assert!(denied.starts_with("AUTHZ_DENIED"), "{name}: {denied}");
    }

    let observer = world.chat(CLIENT, &["observe_board", "observe_catalog"]).await;
    let board = read(&world, &observer, "board_view", json!({ "include_completed": true })).await;
    let shown = strings(&board["goals"], "id");
    assert!(!shown.is_empty() && shown.len() < GOALS, "{} goals fit", shown.len());
    let newest: Vec<String> = goal_ids.iter().rev().take(shown.len()).cloned().collect();
    assert_eq!(shown, newest, "the board lists the newest goals first");
    assert_eq!(board["truncated"], json!(true));
    assert!(board["hint"].as_str().is_some_and(|hint| hint.contains("goal_id")), "{}", board["hint"]);
    let open = read(&world, &observer, "board_view", json!({})).await;
    assert_eq!(open["goals"], json!([]), "finished goals stay off the default board");
    let one = read(&world, &observer, "board_view", json!({ "goal_id": first, "detail": "full" })).await;
    assert_eq!((&one["id"], &one["truncated"]), (&json!(first), &json!(false)));
    assert_eq!(one["workflows"][0]["sessions"], node["sessions"]);
    let bad = tool(&world, &observer, "board_view", json!({ "detail": "loud" })).await.expect_err("a bad detail");
    assert!(bad.starts_with("INVALID_ARGUMENT"), "{bad}");

    let projects = read(&world, &observer, "catalog_read", json!({ "kind": "projects" })).await;
    assert_eq!(strings(&projects["items"], "name"), ["app", "main", "tools"]);
    assert_eq!(projects["next_since"], Value::Null);
    let mut paged = Vec::new();
    let mut since = 0;
    let mut pages = 0;
    loop {
        let page = read(&world, &observer, "catalog_read", json!({ "kind": "projects", "limit": 1, "since": since })).await;
        paged.extend(strings(&page["items"], "name"));
        pages += 1;
        match page["next_since"].as_i64() {
            Some(next) => since = next,
            None => break,
        }
    }
    assert_eq!((paged, pages), (vec!["app".to_string(), "main".to_string(), "tools".to_string()], 3), "projects page by since");
    let until = tool(&world, &observer, "catalog_read", json!({ "kind": "projects", "until": 5 }))
        .await
        .expect_err("projects take no until");
    assert!(until.starts_with("INVALID_ARGUMENT"), "{until}");

    let mut walked = Vec::new();
    let mut until: Option<i64> = None;
    let mut pages = 0;
    let mut ceiling = 0;
    loop {
        let mut arguments = json!({ "kind": "journal" });
        if let Some(until) = until {
            arguments["until"] = json!(until);
        }
        let page = read(&world, &observer, "catalog_read", arguments).await;
        let got = seqs(&page);
        if pages == 0 {
            ceiling = *got.last().expect("the newest page has entries");
        }
        pages += 1;
        walked.splice(0..0, got);
        match page["next_until"].as_i64() {
            Some(next) => until = Some(next),
            None => break,
        }
    }
    assert!(pages > 1, "the journal does not fit one tool answer");
    let all: Vec<i64> = seqs(&json!({ "items": http_walk(&world, "/api/journal?").await }))
        .into_iter()
        .filter(|seq| *seq <= ceiling)
        .collect();
    assert_eq!(walked, all, "catalog_read(journal) pages back through the journal without gaps or repeats");
    let about = read(&world, &observer, "catalog_read", json!({ "kind": "journal", "name": first, "query": "manual" })).await;
    assert_eq!(seqs(&about), [journal_id]);

    let docs = read(&world, &observer, "catalog_read", json!({ "kind": "docs", "limit": 200 })).await;
    let names = strings(&docs["items"], "name");
    for name in ["official/plugin.yaml", "official/official.yaml", "tools/plugin.yaml"] {
        assert!(names.contains(&name.to_string()), "{name} in {names:?}");
    }
    let mut listed = Vec::new();
    let mut since = 0;
    loop {
        let page = read(&world, &observer, "catalog_read", json!({ "kind": "docs", "limit": 3, "since": since })).await;
        listed.extend(strings(&page["items"], "name"));
        match page["next_since"].as_i64() {
            Some(next) => since = next,
            None => break,
        }
    }
    assert_eq!(listed, names, "docs pages list every document once");
    let found = read(&world, &observer, "catalog_read", json!({ "kind": "docs", "query": "filler line" })).await;
    assert_eq!(strings(&found["items"], "name"), ["tools/plugin.yaml"]);

    let mut content = String::new();
    let mut since = 0;
    let mut chunks = 0;
    loop {
        let page = read(&world, &observer, "catalog_read", json!({ "kind": "docs", "name": "tools/plugin.yaml", "since": since })).await;
        content.push_str(page["content"].as_str().expect("content"));
        chunks += 1;
        match page["next_since"].as_i64() {
            Some(next) => since = next,
            None => break,
        }
    }
    assert!(chunks > 2, "a long document comes in pieces: {chunks}");
    assert_eq!(
        content.replace("\r\n", "\n"),
        plugin.replace("FIXTURE", &slashed(&script_fixture())),
        "the pieces rebuild the plugin file"
    );
    let missing = tool(&world, &observer, "catalog_read", json!({ "kind": "docs", "name": "tools/none.md" }))
        .await
        .expect_err("an unknown document");
    assert!(missing.starts_with("NOT_FOUND"), "{missing}");
    world.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_shortcuts_run_only_from_the_control_plane() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-x1-shortcuts", &[CLIENT]).await;
    world.configure_with(CLIENT, CLIENT, PLUGIN_YAML, SHORTCUTS).await;

    let (status, listed) = world.get("/api/shortcuts").await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(strings(&listed["items"], "name"), ["probe"]);
    assert_eq!(listed["items"][0]["project"], json!("app"));
    assert_eq!(listed["items"][0]["argv"][2], json!("x1-shortcut-ran"));
    let readonly_list = readonly_status(&world, "GET", "/api/shortcuts").await;
    assert!(matches!(readonly_list, 404 | 405), "the readonly plane lists no shortcuts: {readonly_list}");
    let readonly_run = readonly_status(&world, "POST", "/api/shortcuts/probe/run").await;
    assert!(matches!(readonly_run, 404 | 405), "the readonly plane cannot run shortcuts: {readonly_run}");
    let named: Vec<&str> = tool_specs().iter().map(|spec| spec.name).filter(|name| name.contains("shortcut")).collect();
    assert!(named.is_empty(), "shortcuts have no MCP tool: {named:?}");

    let (status, unknown) = world.post("/api/shortcuts/nope/run", json!({})).await;
    assert_eq!((status, &unknown["code"]), (404, &json!("NOT_FOUND")), "{unknown}");

    let mut pushes = world.desk.push_port().subscribe();
    let (status, started) = world.post("/api/shortcuts/probe/run", json!({})).await;
    assert_eq!(status, 200, "{started}");
    let session = started["session_id"].as_str().expect("session_id").to_string();
    pushed(&mut pushes, &[(ChangeKind::Journal, None)]).await;
    let detail = world
        .wait_get(&format!("/api/sessions/{session}"), "the shortcut's run ends", |status, body| {
            status == 200
                && body["turns"]
                    .as_array()
                    .is_some_and(|turns| !turns.is_empty() && turns.iter().all(|turn| !turn["outcome"].is_null()))
        })
        .await;
    assert_eq!(detail["owner"], json!("user"), "{detail}");
    assert_eq!(detail["turns"][0]["outcome"], json!("completed"), "{detail}");
    let deadline = Instant::now() + WAIT;
    loop {
        let blocks = world.blocks(&session).await;
        if blocks.iter().any(|block| {
            block["kind"] == json!("assistant_message")
                && block["content"]["text"].as_str().is_some_and(|text| text.contains("x1-shortcut-ran"))
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "the run's output is not in the session: {blocks:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, journal) = world.get("/api/journal?project=app&limit=200").await;
    assert_eq!(status, 200, "{journal}");
    let runs: Vec<&Value> = journal["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["kind"] == json!("shortcut.run"))
        .collect();
    assert_eq!(runs.len(), 1, "{journal}");
    assert_eq!((&runs[0]["session_id"], &runs[0]["client"]), (&json!(session), &json!(CLIENT)));
    world.close().await;
}
