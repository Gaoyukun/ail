mod support;

use ail_engine::zones::sessions::{
    InjectFile, NewSession, OpenedInfo, Owner, SessionsCommand, SessionsEffect, Settings, TurnInput,
};
use ail_engine::{Actor, Command};
use ail_testkit::temp_dir;

use support::{Bench, ROUTER, only_effect, turn_effect};

const CLIENT: &str = "c2";
const OFFICIAL_GLOSSARY: &str = "official/docs/glossary.md";
const MAIN_HOSTS: &str = "main/.ail/hosts.md";
const CLUSTER: &str = "# Hosts\n- linux-builder: builds and runs the tests\n- workstation: runs the harnesses\n";
const PROJECT_FILES: [&str; 7] = [
    ".ail/spec/glossary.md",
    "REVIEW.md",
    ".ail/spec/review.md",
    "HOSTS.md",
    ".ail/spec/hosts.md",
    "README.md",
    ".ail/spec/index.md",
];

async fn user_session(bench: &Bench, project: Option<&str>) -> String {
    let created = bench
        .apply(
            Actor::Human,
            Command::Sessions(SessionsCommand::Create(NewSession {
                owner: Owner::User,
                role: "user".to_string(),
                permissions: vec!["workspace_read".to_string()],
                harness: "claude".to_string(),
                settings: Settings::default(),
                client: CLIENT.to_string(),
                project: project.map(str::to_string),
                cwd: None,
                machines: None,
            })),
        )
        .await
        .expect("create a user session");
    let SessionsEffect::Open { session_id, .. } = only_effect(&created, CLIENT) else {
        panic!("creating a session opens it: {:?}", created.effects);
    };
    let session_id = session_id.clone();
    bench
        .apply(
            Actor::Client(CLIENT.to_string()),
            Command::Sessions(SessionsCommand::Opened {
                session_id: session_id.clone(),
                opened: OpenedInfo {
                    external_session_id: "ext-hosts".to_string(),
                    cwd: "/projects/app".to_string(),
                    interactive: true,
                    boot_duration_ms: 2,
                    configs: Vec::new(),
                    process_alive: true,
                },
            }),
        )
        .await
        .expect("the client reports the session open");
    session_id
}

async fn first_turn(bench: &Bench, session_id: &str, client: &str) -> TurnInput {
    let said = bench.say(session_id, "start").await;
    turn_effect(&said, client).1.clone()
}

fn files(input: &TurnInput) -> &[InjectFile] {
    &input
        .inject
        .as_ref()
        .unwrap_or_else(|| panic!("the first turn is injected: {input:?}"))
        .files
}

fn paths(input: &TurnInput) -> Vec<&str> {
    files(input).iter().map(|file| file.path.as_str()).collect()
}

fn cluster() -> InjectFile {
    InjectFile {
        path: MAIN_HOSTS.to_string(),
        text: Some(CLUSTER.to_string()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_main_hosts_follows_the_official_glossary_in_every_session_and_project_hosts_are_read_from_the_checkout() {
    let dir = temp_dir();
    let bench = Bench::open_with(dir.path(), "dev-e04-6-hosts", &[(MAIN_HOSTS, CLUSTER)]).await;

    let in_app = user_session(&bench, Some("app")).await;
    let input = first_turn(&bench, &in_app, CLIENT).await;
    let want: Vec<&str> = [OFFICIAL_GLOSSARY, MAIN_HOSTS].into_iter().chain(PROJECT_FILES).collect();
    assert_eq!(paths(&input), want, "the cluster layer sits between the official glossary and the project files");
    assert_eq!(files(&input)[1], cluster(), "the cluster hosts go with their text from the catalog");
    assert!(
        files(&input)[2..].iter().all(|file| file.text.is_none()),
        "project files, HOSTS.md and .ail/spec/hosts.md included, are read where the project lives: {input:?}"
    );

    let free = user_session(&bench, None).await;
    let input = first_turn(&bench, &free, CLIENT).await;
    assert_eq!(paths(&input), [OFFICIAL_GLOSSARY, MAIN_HOSTS], "a session without a project gets the cluster hosts too");
    assert_eq!(files(&input)[1], cluster());

    let router = bench.live_role_session(Owner::Server, ROUTER, "c1").await;
    let input = first_turn(&bench, &router, "c1").await;
    assert_eq!(
        paths(&input)[1..],
        [OFFICIAL_GLOSSARY, MAIN_HOSTS],
        "a role session takes its prompt, the glossary, then the cluster hosts"
    );
    assert_eq!(files(&input)[2], cluster());
}

#[tokio::test(flavor = "multi_thread")]
async fn e04_6_without_main_hosts_no_cluster_entry_is_listed_and_the_turn_starts() {
    let dir = temp_dir();
    let bench = Bench::open(dir.path(), "dev-e04-6-no-hosts").await;

    let in_app = user_session(&bench, Some("app")).await;
    let input = first_turn(&bench, &in_app, CLIENT).await;
    let want: Vec<&str> = [OFFICIAL_GLOSSARY].into_iter().chain(PROJECT_FILES).collect();
    assert_eq!(paths(&input), want);

    let free = user_session(&bench, None).await;
    let input = first_turn(&bench, &free, CLIENT).await;
    assert_eq!(paths(&input), [OFFICIAL_GLOSSARY]);
}
