mod support;

use std::time::Duration;

use ail_testkit::temp_dir;
use serde_json::{Value, json};

use support::world::World;

const CLIENT: &str = "c1";

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items in {page}"))
        .iter()
        .map(|item| item["id"].as_str().expect("a session id").to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_sessions_by_owner_find_the_router_behind_newer_sessions() {
    let root = temp_dir();
    let world = World::open(root.path(), "dev-x3-sessions-owner", &[CLIENT]).await;
    let router = world.router(CLIENT).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let older = world.chat(CLIENT, &["workspace_read"]).await;
    let newer = world.chat(CLIENT, &["workspace_read"]).await;

    let (status, newest) = world.get("/api/sessions?limit=2").await;
    assert_eq!(status, 200, "{newest}");
    assert_eq!(ids(&newest), [newer.clone(), older.clone()], "the newest two leave the Router out");

    for (plane, (status, page)) in [
        ("control", world.get("/api/sessions?owner=server&limit=1").await),
        ("readonly", world.get_readonly("/api/sessions?owner=server&limit=1").await),
    ] {
        assert_eq!(status, 200, "{plane}: {page}");
        assert_eq!(ids(&page), [router.clone()], "{plane}");
        assert_eq!(page["items"][0]["owner"], json!("server"), "{plane}");
    }
    let (_, users) = world.get("/api/sessions?owner=user").await;
    assert_eq!(ids(&users), [newer, older]);
    let (_, workers) = world.get("/api/sessions?owner=workflow").await;
    assert_eq!(ids(&workers), Vec::<String>::new());

    let (status, refused) = world.get("/api/sessions?owner=boss").await;
    assert_eq!((status, &refused["code"]), (400, &json!("INVALID_ARGUMENT")), "{refused}");
    let (status, refused) = world.get("/api/sessions?owner=server&limit=201").await;
    assert_eq!((status, &refused["code"]), (400, &json!("PAGE_LIMIT_EXCEEDED")), "{refused}");
    let (status, refused) = world.get("/api/sessions?owner=server&role=router").await;
    assert_eq!((status, &refused["code"]), (400, &json!("INVALID_ARGUMENT")), "{refused}");
    world.close().await;
}
