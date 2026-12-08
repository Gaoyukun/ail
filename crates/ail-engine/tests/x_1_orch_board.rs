mod support;

use std::collections::BTreeMap;

use ail_engine::zones::orchestration::{
    OrchestrationCommand, OrchestrationQuery, OrchestrationReply, PAGE_LIMIT_EXCEEDED, Page, scope_budget,
};
use ail_engine::{AUTHZ_DENIED, Actor, Engine, EngineError, INVALID_ARGUMENT, NOT_FOUND, Outcome, Query, Reply, View};
use ail_store::HotDb;
use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::{Bench, end_turn, goal_created, notes, opened, script_input, transitions};

const ROOMY: usize = 1 << 20;
const COMPACT_KEYS: [&str; 12] = [
    "closing_state",
    "fault",
    "graph",
    "id",
    "module_name",
    "parent_workflow_id",
    "replaced",
    "role_class",
    "state",
    "task_id",
    "title",
    "verified",
];

fn page(limit: Option<u32>) -> Page {
    Page {
        tail: false,
        before_seq: None,
        after_seq: None,
        limit,
        max_bytes: ROOMY,
    }
}

fn goals(state: Option<&str>, project: Option<&str>, page: Page) -> OrchestrationQuery {
    OrchestrationQuery::Goals {
        project: project.map(str::to_string),
        state: state.map(str::to_string),
        page,
    }
}

fn board(goal_id: Option<&str>, include_completed: bool, full: bool, max_bytes: usize) -> OrchestrationQuery {
    OrchestrationQuery::Board {
        goal_id: goal_id.map(str::to_string),
        project: None,
        include_completed,
        full,
        max_bytes,
    }
}

fn journal(goal_id: Option<&str>, project: Option<&str>, since: Option<i64>, until: Option<i64>, page: Page) -> OrchestrationQuery {
    OrchestrationQuery::Journal {
        goal_id: goal_id.map(str::to_string),
        project: project.map(str::to_string),
        about: None,
        text: None,
        since,
        until,
        page,
    }
}

fn projects(offset: i64, limit: Option<u32>, max_bytes: usize) -> OrchestrationQuery {
    OrchestrationQuery::Projects {
        name: None,
        text: None,
        offset,
        limit,
        max_bytes,
    }
}

async fn view(bench: &Bench, query: OrchestrationQuery) -> Result<View, EngineError> {
    bench
        .store
        .read(HotDb::Desk, move |conn| Engine::query(conn, Actor::Human, Query::Orchestration(query)))
        .await
}

async fn seen(bench: &Bench, query: OrchestrationQuery) -> Value {
    view(bench, query).await.unwrap_or_else(|err| panic!("the query answers: {err}"))
}

async fn refused(bench: &Bench, query: OrchestrationQuery) -> String {
    view(bench, query).await.expect_err("the query is refused").code
}

fn texts(view: &Value, list: &str, key: &str) -> Vec<String> {
    view[list]
        .as_array()
        .unwrap_or_else(|| panic!("{list} in {view}"))
        .iter()
        .map(|item| item[key].as_str().unwrap_or_else(|| panic!("{key} in {item}")).to_string())
        .collect()
}

fn seqs(view: &Value) -> Vec<i64> {
    view["items"]
        .as_array()
        .unwrap_or_else(|| panic!("items in {view}"))
        .iter()
        .map(|item| item["seq"].as_i64().unwrap_or_else(|| panic!("seq in {item}")))
        .collect()
}

fn ids(rows: Vec<Vec<Value>>) -> Vec<i64> {
    rows.into_iter().map(|row| row[0].as_i64().expect("an id")).collect()
}

fn texts_of(rows: Vec<Vec<Value>>) -> Vec<String> {
    rows.into_iter()
        .map(|row| row[0].as_str().expect("a text").to_string())
        .collect()
}

async fn goal_ending(bench: &Bench, report: Option<Value>) -> (String, String) {
    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (goal_id, workflow_id, session_id, _) = goal_created(&created);
    let (turn, script) = opened(bench, &session_id).await;
    if let Some(report) = report {
        end_turn(bench, &session_id, &turn, script_input(script), report).await;
    }
    (goal_id, workflow_id)
}

async fn nodes_of(bench: &Bench, goal_id: &str) -> Value {
    let by_state: BTreeMap<String, i64> = bench
        .rows("SELECT state, COUNT(*) FROM workflows WHERE goal_id = ?1 GROUP BY state", goal_id)
        .await
        .into_iter()
        .map(|row| (row[0].as_str().expect("a state").to_string(), row[1].as_i64().expect("a count")))
        .collect();
    json!({ "total": by_state.values().sum::<i64>(), "by_state": by_state })
}

async fn summaries(bench: &Bench) -> Vec<Value> {
    let rows = bench
        .rows(
            "SELECT rowid, id, kind, title, state, explicitly_terminated, pending_handoffs, playbook_template, archived, \
             created_at, finished_at FROM goals WHERE ?1 = ?1 ORDER BY rowid",
            "",
        )
        .await;
    let mut out = Vec::new();
    for row in rows {
        let id = row[1].as_str().expect("a goal id").to_string();
        let workflows = bench.workflows_of(&id).await;
        out.push(json!({
            "seq": row[0],
            "id": row[1],
            "kind": row[2],
            "title": row[3],
            "state": row[4],
            "project": workflows[0]["project"],
            "template": row[7],
            "explicitly_terminated": row[5] == json!(1),
            "pending_handoffs": row[6],
            "archived": row[8] == json!(1),
            "created_at": row[9],
            "finished_at": row[10],
            "nodes": nodes_of(bench, &id).await,
        }));
    }
    out
}

fn fault_of(row: &Value) -> Value {
    match &row["fault_kind"] {
        Value::Null => Value::Null,
        kind => json!({ "kind": kind, "reason": row["fault_reason"], "at": row["fault_at"] }),
    }
}

fn workflow_from_row(row: &Value) -> Value {
    json!({
        "id": row["id"],
        "state": row["state"],
        "closing_state": row["closing_state"],
        "replaced": row["replaced"] == json!(1),
        "parent_workflow_id": row["parent_workflow_id"],
        "task_id": row["task_id"],
        "role_class": row["role_class"],
        "graph": row["graph"],
        "fault": fault_of(row),
        "verified": row["verified"] == json!(1),
    })
}

fn workflow_from_view(view: &Value) -> Value {
    json!({
        "id": view["id"],
        "state": view["state"],
        "closing_state": view["closing_state"],
        "replaced": view["replaced"],
        "parent_workflow_id": view["parent_workflow_id"],
        "task_id": view["task_id"],
        "role_class": view["role_class"],
        "graph": view["graph"],
        "fault": view["fault"],
        "verified": view["verified"],
    })
}

async fn sessions_from_rows(bench: &Bench, workflow_id: &str) -> Vec<Value> {
    bench
        .objects(
            "SELECT id, status, task_state, client FROM sessions WHERE workflow_id = ?1 ORDER BY created_at DESC, id DESC",
            workflow_id,
        )
        .await
        .into_iter()
        .map(|row| Value::Object(row.into_iter().collect()))
        .collect()
}

fn sessions_from_view(workflow: &Value) -> Vec<Value> {
    workflow["sessions"]
        .as_array()
        .unwrap_or_else(|| panic!("sessions in {workflow}"))
        .iter()
        .map(|s| json!({ "id": s["id"], "status": s["status"], "task_state": s["task_state"], "client": s["client"] }))
        .collect()
}

async fn assert_goal_view(bench: &Bench, goal_id: &str) -> Value {
    let goal = seen(bench, OrchestrationQuery::Goal { goal_id: goal_id.to_string() }).await;
    let rows = bench.workflows_of(goal_id).await;
    let listed = goal["workflows"].as_array().unwrap_or_else(|| panic!("workflows in {goal}"));
    assert_eq!(
        listed.iter().map(workflow_from_view).collect::<Vec<_>>(),
        rows.iter().map(workflow_from_row).collect::<Vec<_>>(),
        "goal {goal_id}: the workflow nodes follow their rows"
    );
    for (workflow, row) in listed.iter().zip(&rows) {
        let id = row["id"].as_str().expect("a workflow id");
        assert_eq!(sessions_from_view(workflow), sessions_from_rows(bench, id).await, "node sessions of {id}");
        let single = seen(bench, OrchestrationQuery::Workflow { workflow_id: id.to_string() }).await;
        assert_eq!(workflow_from_view(&single), workflow_from_row(row), "GET workflow {id}");
        assert_eq!(sessions_from_view(&single), sessions_from_rows(bench, id).await, "GET workflow {id} sessions");
        assert!(single["edges"].is_array(), "{single}");
    }
    goal
}

async fn journal_mark(bench: &Bench) -> i64 {
    bench.rows("SELECT COALESCE(MAX(id), 0) FROM journal WHERE ?1 = ?1", "").await[0][0]
        .as_i64()
        .expect("a journal mark")
}

async fn journaled_transitions(bench: &Bench, mark: i64) -> Vec<String> {
    bench
        .rows(
            "SELECT kind, detail FROM journal WHERE id > CAST(?1 AS INTEGER) \
             AND kind IN ('workflow.transition', 'goal.transition') ORDER BY id",
            &mark.to_string(),
        )
        .await
        .into_iter()
        .map(|row| {
            let detail: Value = serde_json::from_str(row[1].as_str().expect("a detail")).expect("detail JSON");
            let subject = row[0].as_str().expect("a kind").trim_end_matches(".transition").to_string();
            format!(
                "{subject} {}->{} by {}",
                detail["from"].as_str().expect("from"),
                detail["to"].as_str().expect("to"),
                detail["trigger"].as_str().expect("trigger")
            )
        })
        .collect()
}

async fn append(bench: &Bench, actor: Actor, summary: &str, detail: Option<Value>, goal_id: Option<&str>, project: Option<&str>) -> Result<Outcome, EngineError> {
    bench
        .orchestrate(
            actor,
            OrchestrationCommand::JournalAppend {
                summary: summary.to_string(),
                detail,
                goal_id: goal_id.map(str::to_string),
                project: project.map(str::to_string),
            },
        )
        .await
}

fn journal_id(outcome: &Outcome) -> i64 {
    let Reply::Orchestration(OrchestrationReply::Journaled { journal_id }) = &outcome.reply else {
        panic!("not a journal append: {:?}", outcome.reply);
    };
    *journal_id
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_board_projection_matches_the_materialized_rows() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x1-board-rows").await;
    let (running, _) = goal_ending(&bench, None).await;
    let (completed, done_workflow) = goal_ending(&bench, Some(json!({ "state": "done", "summary": "checked" }))).await;
    let (stuck, stuck_workflow) =
        goal_ending(&bench, Some(json!({ "state": "blocked", "summary": "stuck", "reason": "the spec is silent" }))).await;
    let story = bench.create("Story", None, "tidy logs").await.expect("create the Story");
    let (story, _, _, _) = goal_created(&story);
    let mut states = Vec::new();
    for id in [&running, &completed, &stuck, &story] {
        states.push(bench.goal(id).await["state"].clone());
    }
    assert_eq!(states[1], json!("completed"), "{states:?}");
    assert_ne!(states[0], states[1], "the board shows goals in different states: {states:?}");
    assert_eq!(bench.workflow(&done_workflow).await["state"], json!("done"));
    assert_ne!(bench.workflow(&stuck_workflow).await["state"], json!("done"));

    let expected = summaries(&bench).await;
    let listed = seen(&bench, goals(None, None, page(None))).await;
    assert_eq!(listed, json!({ "items": expected, "has_more": false }), "GET /api/goals is the goals table");

    let completed_only = seen(&bench, goals(Some("completed"), None, page(None))).await;
    let want: Vec<Value> = expected.iter().filter(|g| g["state"] == json!("completed")).cloned().collect();
    assert_eq!(completed_only["items"], json!(want));
    assert_eq!(seen(&bench, goals(None, Some("app"), page(None))).await["items"], json!(expected));
    assert_eq!(seen(&bench, goals(None, Some("main"), page(None))).await["items"], json!([]));
    assert_eq!(refused(&bench, goals(Some("sleeping"), None, page(None))).await, INVALID_ARGUMENT);

    let mut walked = Vec::new();
    let mut after = Some(0);
    loop {
        let step = seen(&bench, goals(None, None, Page { after_seq: after, ..page(Some(3)) })).await;
        walked.extend(step["items"].as_array().expect("items").iter().cloned());
        if step["has_more"] == json!(false) {
            break;
        }
        after = seqs(&step).last().copied();
    }
    assert_eq!(walked, expected, "after_seq pages cover every goal once");
    let tail = seen(&bench, goals(None, None, Page { tail: true, ..page(Some(2)) })).await;
    assert_eq!(tail["items"], json!(expected[expected.len() - 2..]), "the tail is the newest page, oldest first");
    let before = seen(&bench, goals(None, None, Page { before_seq: Some(seqs(&tail)[0]), ..page(Some(2)) })).await;
    assert_eq!(before["items"], json!(expected[expected.len() - 4..expected.len() - 2]));

    let open = seen(&bench, board(None, false, false, ROOMY)).await;
    let mut newest_first: Vec<Value> = expected
        .iter()
        .filter(|g| !matches!(g["state"].as_str(), Some("completed" | "terminated")))
        .cloned()
        .collect();
    newest_first.reverse();
    assert_eq!(open, json!({ "goals": newest_first, "truncated": false }), "board_view hides finished goals by default");
    let all = seen(&bench, board(None, true, false, ROOMY)).await;
    assert_eq!(texts(&all, "goals", "id").len(), expected.len());
    let cap = 512 + all["goals"][0].to_string().len() + 1 + all["goals"][1].to_string().len();
    let cut = seen(&bench, board(None, true, false, cap)).await;
    assert_eq!(texts(&cut, "goals", "id"), texts(&all, "goals", "id")[..1].to_vec());
    assert_eq!(cut["truncated"], json!(true));
    assert!(cut["hint"].as_str().is_some_and(|hint| hint.contains("goal_id")), "{cut}");
    assert!(cut.to_string().len() <= cap, "{} > {cap}", cut.to_string().len());

    for goal_id in [&running, &completed, &stuck, &story] {
        assert_goal_view(&bench, goal_id).await;
    }
    let stuck_row = bench.workflow(&stuck_workflow).await;
    let stuck_view = seen(&bench, OrchestrationQuery::Goal { goal_id: stuck.clone() }).await;
    assert_eq!(stuck_view["workflows"][0]["fault"], fault_of(&stuck_row), "the node fault comes from its row");

    let story_view = assert_goal_view(&bench, &story).await;
    let budget = {
        let story = story.clone();
        bench.read(move |conn| scope_budget(conn, &story, None)).await.expect("the Story scope")
    };
    assert_eq!(story_view["scope_budgets"], json!([budget]), "the board shows the dual-graph scope budget");
    let compact = seen(&bench, board(Some(&story), false, false, ROOMY)).await;
    assert_eq!(compact["scope_budgets"], json!([budget]));
    assert_eq!(compact["truncated"], json!(false));
    for workflow in compact["workflows"].as_array().expect("workflows") {
        let mut keys: Vec<&str> = workflow.as_object().expect("a workflow").keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, COMPACT_KEYS, "{workflow}");
    }
    let full = seen(&bench, board(Some(&completed), false, true, ROOMY)).await;
    assert_eq!(full["inputs"], json!({ "target": "src" }));
    assert!(full["workflows"][0]["sessions"].is_array(), "{full}");
    let size = compact.to_string().len();
    let squeezed = seen(&bench, board(Some(&story), false, false, size + 512 - 40)).await;
    assert_eq!(squeezed["truncated"], json!(true), "{squeezed}");
    assert!(squeezed["hint"].is_string(), "{squeezed}");
    assert_eq!(refused(&bench, OrchestrationQuery::Goal { goal_id: "g_missing".to_string() }).await, NOT_FOUND);
    assert_eq!(
        refused(&bench, OrchestrationQuery::Workflow { workflow_id: "w_missing".to_string() }).await,
        NOT_FOUND
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_journal_is_written_with_its_transition() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x1-journal-txn").await;
    let mark = journal_mark(&bench).await;
    bench.create_goal(json!({})).await.expect_err("inputs without target are refused");
    assert_eq!(journal_mark(&bench).await, mark, "a refused command leaves no journal entry");
    assert_eq!(bench.count("goals").await, 0);

    let created = bench.create_goal(json!({ "target": "src" })).await.expect("create the goal");
    let (goal_id, _, session_id, created_notes) = goal_created(&created);
    assert!(!transitions(&created_notes).is_empty(), "{created_notes:?}");
    assert_eq!(journaled_transitions(&bench, mark).await, transitions(&created_notes));
    let kinds = texts_of(
        bench
            .rows("SELECT kind FROM journal WHERE id > CAST(?1 AS INTEGER) AND goal_id IS NOT NULL ORDER BY id", &mark.to_string())
            .await,
    );
    assert!(kinds.contains(&"goal.created".to_string()) && kinds.contains(&"workflow.created".to_string()), "{kinds:?}");

    let (turn, script) = opened(&bench, &session_id).await;
    let mark = journal_mark(&bench).await;
    let ended = end_turn(&bench, &session_id, &turn, script_input(script), json!({ "state": "done", "summary": "checked" })).await;
    let moved = transitions(&notes(&ended));
    assert_eq!(moved.len(), 2, "the node finishes and the goal completes: {moved:?}");
    assert_eq!(journaled_transitions(&bench, mark).await, moved, "each transition has exactly its journal entry");

    let mark = journal_mark(&bench).await;
    let session = Actor::Session(session_id.clone());
    let denied = append(&bench, session, "from a node", None, Some(&goal_id), None).await.expect_err("nodes do not append");
    assert_eq!(denied.code, AUTHZ_DENIED);
    let unknown = append(&bench, Actor::Human, "lost", None, Some("g_missing"), None).await.expect_err("an unknown goal");
    assert_eq!(unknown.code, NOT_FOUND);
    let blank = append(&bench, Actor::Human, "   ", None, None, None).await.expect_err("a blank summary");
    assert_eq!(blank.code, INVALID_ARGUMENT);
    let bulky = append(&bench, Actor::Human, "bulky", Some(json!({ "blob": "x".repeat(5000) })), None, None)
        .await
        .expect_err("an oversized detail");
    assert_eq!(bulky.code, INVALID_ARGUMENT);
    append(&bench, Actor::Human, "nowhere", None, None, Some("nowhere")).await.expect_err("an unknown project");
    assert_eq!(journal_mark(&bench).await, mark, "refused appends write nothing");

    let detail = json!({ "why": "a note from the human" });
    let appended = append(&bench, Actor::Human, "  remember this  ", Some(detail.clone()), Some(&goal_id), Some("app"))
        .await
        .expect("the human appends");
    let id = journal_id(&appended);
    let rows = bench
        .objects("SELECT id, kind, goal_id, project, summary, detail FROM journal WHERE id > CAST(?1 AS INTEGER)", &mark.to_string())
        .await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row: BTreeMap<String, Value> = rows[0].iter().cloned().collect();
    assert_eq!(row["id"], json!(id));
    assert_eq!(row["kind"], json!("manual"));
    assert_eq!(row["goal_id"], json!(goal_id));
    assert_eq!(row["project"], json!("app"));
    assert_eq!(row["summary"], json!("remember this"));
    assert_eq!(serde_json::from_str::<Value>(row["detail"].as_str().expect("detail")).expect("JSON"), detail);
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_journal_reads_are_bounded_by_time_goal_and_project() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x1-journal-reads").await;
    let first = bench.create_goal(json!({ "target": "src" })).await.expect("first goal");
    let (first, _, _, _) = goal_created(&first);
    bench.clock.advance(1_000);
    let middle = bench.now();
    append(&bench, Actor::Human, "main note", None, None, Some("main")).await.expect("a main note");
    bench.clock.advance(1_000);
    let second = bench.create_goal(json!({ "target": "lib" })).await.expect("second goal");
    let (second, _, _, _) = goal_created(&second);
    append(&bench, Actor::Human, "goal note", Some(json!({ "n": 1 })), Some(&first), None).await.expect("a goal note");

    let all = ids(bench.rows("SELECT id FROM journal WHERE ?1 = ?1 ORDER BY id", "").await);
    assert!(all.len() >= 10, "{all:?}");
    let everything = seen(&bench, journal(None, None, None, None, page(Some(200)))).await;
    assert_eq!(seqs(&everything), all);
    assert_eq!(everything["has_more"], json!(false));

    let of_first = seen(&bench, journal(Some(&first), None, None, None, page(None))).await;
    assert_eq!(seqs(&of_first), ids(bench.rows("SELECT id FROM journal WHERE goal_id = ?1 ORDER BY id", &first).await));
    assert!(texts(&of_first, "items", "kind").contains(&"manual".to_string()));
    let of_second = seen(&bench, journal(Some(&second), None, None, None, page(None))).await;
    assert_eq!(seqs(&of_second), ids(bench.rows("SELECT id FROM journal WHERE goal_id = ?1 ORDER BY id", &second).await));
    let of_main = seen(&bench, journal(None, Some("main"), None, None, page(None))).await;
    assert_eq!(seqs(&of_main), ids(bench.rows("SELECT id FROM journal WHERE project = ?1 ORDER BY id", "main").await));
    assert!(texts(&of_main, "items", "summary").contains(&"main note".to_string()));
    let since = seen(&bench, journal(None, None, Some(middle), None, page(Some(200)))).await;
    assert_eq!(
        seqs(&since),
        ids(bench.rows("SELECT id FROM journal WHERE at >= CAST(?1 AS INTEGER) ORDER BY id", &middle.to_string()).await)
    );
    let until = seen(&bench, journal(None, None, None, Some(middle), page(Some(200)))).await;
    assert_eq!(
        seqs(&until),
        ids(bench.rows("SELECT id FROM journal WHERE at < CAST(?1 AS INTEGER) ORDER BY id", &middle.to_string()).await)
    );
    assert!(!seqs(&since).is_empty() && !seqs(&until).is_empty());
    assert_eq!(seqs(&since).len() + seqs(&until).len(), all.len());
    let about = seen(
        &bench,
        OrchestrationQuery::Journal {
            goal_id: None,
            project: None,
            about: Some(first.clone()),
            text: Some("note".to_string()),
            since: None,
            until: None,
            page: page(None),
        },
    )
    .await;
    assert_eq!(texts(&about, "items", "summary"), ["goal note"]);
    assert_eq!(about["items"][0]["detail"], json!({ "n": 1 }));

    let mut walked = Vec::new();
    let mut before = None;
    loop {
        let step = seen(
            &bench,
            journal(None, None, None, None, Page { tail: before.is_none(), before_seq: before, ..page(Some(3)) }),
        )
        .await;
        let got = seqs(&step);
        assert!(got.windows(2).all(|pair| pair[0] < pair[1]), "a page reads oldest first: {got:?}");
        walked.splice(0..0, got.iter().copied());
        if step["has_more"] == json!(false) {
            break;
        }
        before = got.first().copied();
    }
    assert_eq!(walked, all, "before_seq pages from the tail cover the journal without gaps");

    let cap = 1_300;
    let mut walked = Vec::new();
    let mut after = Some(0);
    let mut pages = 0;
    loop {
        let step = seen(&bench, journal(None, None, None, None, Page { after_seq: after, max_bytes: cap, ..page(None) })).await;
        assert!(step.to_string().len() <= cap, "a page stays inside its byte cap: {}", step.to_string().len());
        let got = seqs(&step);
        assert!(!got.is_empty());
        walked.extend(got.iter().copied());
        pages += 1;
        if step["has_more"] == json!(false) {
            break;
        }
        after = got.last().copied();
    }
    assert!(pages > 2, "the byte cap splits the journal into pages: {pages}");
    assert_eq!(walked, all, "after_seq pages under a byte cap cover the journal without gaps");

    let tight = Page { max_bytes: 520, ..page(None) };
    assert_eq!(refused(&bench, journal(None, None, None, None, tight)).await, PAGE_LIMIT_EXCEEDED);
    assert_eq!(refused(&bench, journal(None, None, None, None, page(Some(201)))).await, PAGE_LIMIT_EXCEEDED);
    assert_eq!(refused(&bench, journal(None, None, None, None, page(Some(0)))).await, INVALID_ARGUMENT);
    let both = Page { before_seq: Some(5), after_seq: Some(1), ..page(None) };
    assert_eq!(refused(&bench, journal(None, None, None, None, both)).await, INVALID_ARGUMENT);
    let tail_and_before = Page { tail: true, before_seq: Some(5), ..page(None) };
    assert_eq!(refused(&bench, journal(None, None, None, None, tail_and_before)).await, INVALID_ARGUMENT);
}

#[tokio::test(flavor = "multi_thread")]
async fn x_1_catalog_projects_page_by_offset() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-x1-projects").await;
    let names = texts_of(bench.rows("SELECT name FROM projects WHERE ?1 = ?1 ORDER BY name", "").await);
    assert_eq!(names.len(), 3, "{names:?}");

    let whole = seen(&bench, projects(0, None, ROOMY)).await;
    assert_eq!(texts(&whole, "items", "name"), names);
    assert_eq!((&whole["has_more"], &whole["next_since"]), (&json!(false), &Value::Null));

    let mut paged = Vec::new();
    let mut offsets = vec![0];
    loop {
        let step = seen(&bench, projects(*offsets.last().expect("an offset"), Some(2), ROOMY)).await;
        paged.extend(texts(&step, "items", "name"));
        match step["next_since"].as_i64() {
            Some(next) => offsets.push(next),
            None => break,
        }
    }
    assert_eq!(offsets, [0, 2], "limit pages continue from next_since");
    assert_eq!(paged, names, "offset pages list every project once");

    let cap = 512 + whole["items"][0].to_string().len() + 1;
    let capped = seen(&bench, projects(0, None, cap)).await;
    assert_eq!(texts(&capped, "items", "name"), names[..1].to_vec(), "the byte cap cuts the page");
    assert_eq!((&capped["has_more"], &capped["next_since"]), (&json!(true), &json!(1)));
    let rest = seen(&bench, projects(1, None, ROOMY)).await;
    assert_eq!(texts(&rest, "items", "name"), names[1..].to_vec());

    assert_eq!(refused(&bench, projects(-1, None, ROOMY)).await, INVALID_ARGUMENT);
    assert_eq!(refused(&bench, projects(0, Some(201), ROOMY)).await, PAGE_LIMIT_EXCEEDED);
}
