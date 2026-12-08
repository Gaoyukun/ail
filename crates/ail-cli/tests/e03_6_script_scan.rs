mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use ail_testkit::{capture, temp_dir};
use serde_json::json;

use support::WAIT;
use support::jobs::{GPU, PERMISSIONS, RUST_TEST, field, resource_plugin, run, session_cwd};
use support::world::{World, result_text, slashed};

const CLIENT: &str = "m1";

fn scripts() -> Vec<(&'static str, &'static str, String)> {
    if cfg!(windows) {
        vec![
            ("rt.ps1", "[Console]::Write('ran rt.ps1'); # cargo test --workspace\r\n", "Invoke-Expression (Get-Content -Raw rt.ps1)".to_string()),
            ("rt.bat", "@echo off\r\nrem cargo test --workspace\r\necho ran rt.bat\r\n", "cmd /c rt.bat".to_string()),
        ]
    } else {
        vec![("rt.sh", "# cargo test --workspace\nprintf 'ran rt.sh'\n", "sh rt.sh".to_string())]
    }
}

fn both() -> (&'static str, &'static str, &'static str) {
    if cfg!(windows) {
        (
            "both.ps1",
            "[IO.File]::WriteAllText((Join-Path $PWD 'started-both'), '')\r\n# cargo test, then nvidia-smi\r\n",
            "Invoke-Expression (Get-Content -Raw both.ps1)",
        )
    } else {
        ("both.sh", "touch started-both\n# cargo test, then nvidia-smi\n", "sh both.sh")
    }
}

fn write(cwd: &Path, name: &str, text: &str) -> String {
    let path = cwd.join(name);
    fs::write(&path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    slashed(&path)
}

#[tokio::test(flavor = "multi_thread")]
async fn e03_6_a_script_the_command_runs_is_scanned_for_resources() {
    let logs = capture();
    let root = temp_dir();
    let instance = "dev-e03-6-scripts";
    let world = World::open(root.path(), instance, &[CLIENT]).await;
    world.configure(CLIENT, CLIENT, &resource_plugin()).await;
    let session = world.chat(CLIENT, PERMISSIONS).await;
    let cwd = session_cwd(&world, &session).await;

    for (name, text, command) in scripts() {
        let source = write(&cwd, name, text);
        let done = run(&world, &session, &command, 30).await;
        assert_eq!((field(&done, "status: "), field(&done, "exit_code: ")), ("exited", "0"), "{done}");
        assert_eq!(field(&done, "resource: "), RUST_TEST, "{name} holds the slot: {done}");
        assert!(done.contains(&format!("ran {name}")), "{done}");
        let hits = logs.named(instance, "resource.hit");
        let hit = hits
            .iter()
            .find(|hit| hit["source"] == json!(source))
            .unwrap_or_else(|| panic!("a resource.hit from {source}: {hits:?}"));
        assert!(hit["keys"].as_str().is_some_and(|keys| keys.contains(RUST_TEST)), "{hit:?}");
    }

    let (name, text, command) = both();
    let source = write(&cwd, name, text);
    let refused = world.call(&session, "run", json!({ "command": command, "wait_s": 5 })).await;
    assert_eq!(refused["isError"], json!(true), "{refused}");
    let message = result_text(&refused);
    assert!(message.starts_with("RESOURCE_MULTI_HIT: "), "{message}");
    assert!(
        message.contains(&format!("{RUST_TEST} (from {source})")) && message.contains(&format!("{GPU} (from {source})")),
        "{message}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!cwd.join("started-both").exists(), "the script never ran");
    logs.wait_for(instance, "resource.multi_hit_rejected", WAIT);
    world.close().await;
}
