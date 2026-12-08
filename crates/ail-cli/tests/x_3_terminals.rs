mod support;

use std::fs;
use std::time::Duration;

use ail_desk::DeskHandle;
use ail_testkit::temp_dir;
use serde_json::json;

use support::mcp::link_as;
use support::terminals::{
    CLIENT, FAKE, Frame, Live, Page, delete, exit, fake_stage, feed, find, id, list, open, post, stage, wait_gone,
};
use support::{issue_code, join, start_desk, wait_client};

const CAPACITY: usize = 16;
const RESIZE_TRIES: usize = 6;
const RESIZE_WAIT: Duration = Duration::from_secs(5);
const CHUNK: usize = 64 * 1024;
const HISTORY_BYTES: usize = 8 * 1024 * 1024;
const HISTORY_LINES: usize = 5_000;
const STALLED_CHUNKS: usize = 1_024;
const QUERY: &[u8] = b"\x1b[6n";
const QUIET: Duration = Duration::from_millis(300);

#[cfg(windows)]
const SHELL: &str = "powershell";
#[cfg(windows)]
const HOME: &str = "USERPROFILE";
#[cfg(windows)]
const MARK: &str = "Write-Output (\"mark\" + (6*7))\r";
#[cfg(windows)]
const SIZE: &str =
    "Write-Output (\"size-\" + $Host.UI.RawUI.WindowSize.Height + \"x\" + $Host.UI.RawUI.WindowSize.Width)\r";

#[cfg(not(windows))]
const SHELL: &str = "bash";
#[cfg(not(windows))]
const HOME: &str = "HOME";
#[cfg(not(windows))]
const MARK: &str = "echo mark$((6*7))\r";
#[cfg(not(windows))]
const SIZE: &str = "echo size-$(stty size | tr ' ' x)\r";

async fn fake_terminal(desk: &DeskHandle) -> String {
    id(&open(desk, json!({ "client": FAKE, "cols": 80, "rows": 24 })).await)
}

async fn attached(desk: &DeskHandle, terminal: &str) -> Page {
    let mut page = Page::attach(desk, terminal).await;
    page.until("the page replays the history", |page| page.event("replayed").is_some())
        .await;
    page
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack.windows(needle.len()).filter(|window| *window == needle).count()
}

fn assert_chunked(page: &Page) {
    for frame in &page.frames {
        if let Frame::Bytes(len) = frame {
            assert!(*len <= CHUNK, "an output frame of {len} bytes exceeds {CHUNK}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_open_input_output_resize_exit_and_close_through_the_control_plane() {
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-io").await;
    let work = root.path().join("work");
    fs::create_dir_all(&work).expect("create the working directory");
    let mut live = Live::open(&desk).await;

    let item = open(&desk, json!({ "client": CLIENT, "cwd": work, "cols": 80, "rows": 24 })).await;
    let first = id(&item);
    assert!(first.starts_with("pty_"), "{item}");
    assert_eq!(item["client"], json!(CLIENT), "{item}");
    assert_eq!(item["shell"], json!(SHELL), "{item}");
    assert_eq!(item["cwd"], json!(work.display().to_string()), "{item}");
    assert_eq!((item["cols"].clone(), item["rows"].clone()), (json!(80), json!(24)), "{item}");
    assert_eq!(item["attached"], json!(false), "{item}");
    live.changed("terminals").await;
    assert!(find(&list(&desk).await, &first).is_some(), "the new terminal is listed");

    let mut page = Page::attach(&desk, &first).await;
    page.type_text(MARK).await;
    page.until("term.input reaches the shell and term.output comes back", |page| page.saw("mark42"))
        .await;
    assert_eq!(find(&list(&desk).await, &first).expect("listed")["attached"], json!(true));

    page.control(json!({ "t": "resize", "cols": 100, "rows": 40 })).await;
    let mut resized = false;
    for _ in 0..RESIZE_TRIES {
        page.type_text(SIZE).await;
        if page.within(RESIZE_WAIT, |page| page.saw("size-40x100")).await {
            resized = true;
            break;
        }
    }
    assert!(
        resized,
        "the shell never saw 100x40 after term.resize; output {:?}",
        String::from_utf8_lossy(&page.output)
    );
    let listed = find(&list(&desk).await, &first).expect("listed").clone();
    assert_eq!((listed["cols"].clone(), listed["rows"].clone()), (json!(100), json!(40)), "{listed}");

    let mut second = Page::attach(&desk, &first).await;
    second
        .until("a new page replays the history", |page| {
            page.saw("mark42") && page.event("replayed").is_some()
        })
        .await;
    page.until("the old page is replaced", |page| page.event("replaced").is_some())
        .await;
    page.until_closed("the replaced page").await;

    second.type_text("exit\r").await;
    second
        .until("term.exit reaches the page", |page| page.event("exited").is_some())
        .await;
    assert_eq!(second.event("exited").expect("exited")["code"], json!(0), "{:?}", second.events);
    second.until_closed("the exited page").await;
    wait_gone(&desk, &first).await;

    let item = open(&desk, json!({ "client": CLIENT, "cols": 80, "rows": 24 })).await;
    let closing = id(&item);
    let home = std::env::var(HOME).expect("the home directory variable is set");
    assert_eq!(item["cwd"], json!(home), "the default directory is {HOME}: {item}");
    let mut third = attached(&desk, &closing).await;
    let (status, body) = delete(&desk, &closing).await;
    assert_eq!(status, 204, "DELETE answered {body}");
    assert!(find(&list(&desk).await, &closing).is_none(), "a closed terminal is gone when DELETE returns");
    third
        .until("term.close ends with term.exit", |page| page.event("exited").is_some())
        .await;
    let (status, body) = delete(&desk, &closing).await;
    assert_eq!(status, 404, "{body}");
    assert!(body.contains("TERMINAL_NOT_FOUND"), "{body}");

    let item = open(&desk, json!({ "client": CLIENT, "cwd": work, "cols": 80, "rows": 24 })).await;
    let orphan = id(&item);
    let mut fourth = attached(&desk, &orphan).await;
    daemon.shutdown().await.expect("shut down the daemon");
    fourth
        .until("the page learns the link closed", |page| page.event("error").is_some())
        .await;
    assert_eq!(fourth.event("error").expect("error")["code"], json!("LINK_CLOSED"), "{:?}", fourth.events);
    assert!(list(&desk).await.is_empty(), "terminals end with the link");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_a_full_client_refuses_with_pty_capacity_until_one_closes() {
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-cap").await;
    let body = json!({ "client": CLIENT, "cwd": root.path(), "cols": 80, "rows": 24 });
    let mut ids = Vec::new();
    for _ in 0..CAPACITY {
        ids.push(id(&open(&desk, body.clone()).await));
    }
    let (status, refused) = post(&desk, body.clone()).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], json!("PTY_CAPACITY"), "{refused}");
    assert_eq!(list(&desk).await.len(), CAPACITY);

    let (status, answer) = delete(&desk, &ids[0]).await;
    assert_eq!(status, 204, "{answer}");
    let item = open(&desk, body).await;
    assert!(find(&list(&desk).await, &id(&item)).is_some(), "{item}");
    assert_eq!(list(&desk).await.len(), CAPACITY);

    daemon.shutdown().await.expect("shut down the daemon");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_an_unknown_shell_is_refused_and_only_contract_shells_are_offered() {
    let root = temp_dir();
    let (desk, daemon) = stage(root.path(), "dev-x3-shell").await;
    let (status, refused) = post(&desk, json!({ "client": CLIENT, "shell": "zsh", "cols": 80, "rows": 24 })).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["code"], json!("SHELL_NOT_AVAILABLE"), "{refused}");
    let message = refused["message"].as_str().expect("a refusal message");
    let (_, offered) = message
        .rsplit_once("available shells: ")
        .unwrap_or_else(|| panic!("the refusal names the available shells: {message}"));
    let offered: Vec<String> = serde_json::from_str(offered).expect("the available shells are a list of names");
    assert!(
        offered.iter().all(|shell| shell == "powershell" || shell == "bash"),
        "only contract shell names are offered: {offered:?}"
    );
    assert!(offered.contains(&SHELL.to_string()), "the default shell {SHELL} is offered: {offered:?}");
    assert!(list(&desk).await.is_empty());
    daemon.shutdown().await.expect("shut down the daemon");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_a_client_without_pty_is_refused_with_capability_not_negotiated() {
    let root = temp_dir();
    let instance = "dev-x3-nopty";
    let desk = start_desk(&root.path().join("desk"), instance).await;
    let code = issue_code(&desk).await;
    let state_dir = join(&desk, &code, "bare", root.path(), instance)
        .await
        .expect("join the desk");
    let link = link_as(&desk, &state_dir, "bare", instance).await;
    wait_client(&desk, "bare", true).await;
    let (status, body) = post(&desk, json!({ "client": "bare", "cols": 80, "rows": 24 })).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], json!("CAPABILITY_NOT_NEGOTIATED"), "{body}");
    assert!(list(&desk).await.is_empty());
    link.close("the test is done").await;
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_replay_keeps_the_last_5000_lines_and_restores_the_alternate_screen() {
    let root = temp_dir();
    let (desk, link) = fake_stage(root.path(), "dev-x3-lines").await;
    let terminal = fake_terminal(&desk).await;
    let mut live = attached(&desk, &terminal).await;
    feed(&link, &terminal, b"\x1b[?1049h");
    feed(&link, &terminal, &b"line\n".repeat(HISTORY_LINES));
    feed(&link, &terminal, b"end\n");
    live.until("the live page gets all output", |page| page.output.ends_with(b"end\n"))
        .await;

    let replay = attached(&desk, &terminal).await;
    let mut expected = b"\x1b[?1049h".to_vec();
    expected.extend(b"line\n".repeat(HISTORY_LINES - 1));
    expected.extend(b"end\n");
    assert!(
        replay.output == expected,
        "the replay keeps 5000 lines behind the evicted alternate-screen switch; got {} bytes starting {:?}",
        replay.output.len(),
        String::from_utf8_lossy(&replay.output[..replay.output.len().min(40)])
    );
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_replay_holds_8_mib_cut_on_whole_characters_and_sequences() {
    let root = temp_dir();
    let (desk, link) = fake_stage(root.path(), "dev-x3-bytes").await;
    for prefix in ["中", "\x1b[38;2;255;0;0m", "\x1b]2;title\x1b\\"] {
        let terminal = fake_terminal(&desk).await;
        let mut live = attached(&desk, &terminal).await;
        feed(&link, &terminal, prefix.as_bytes());
        for _ in 0..HISTORY_BYTES / CHUNK - 1 {
            feed(&link, &terminal, &[b'x'; CHUNK]);
        }
        let mut last = vec![b'x'; CHUNK - prefix.len()];
        last.push(b'y');
        feed(&link, &terminal, &last);
        live.until("the live page gets all output", |page| page.output.ends_with(b"y"))
            .await;

        let replay = attached(&desk, &terminal).await;
        assert_chunked(&replay);
        let kept = HISTORY_BYTES + 1 - prefix.len();
        assert_eq!(replay.output.len(), kept, "one byte over 8 MiB evicts all of {prefix:?}");
        assert!(
            replay.output[..kept - 1].iter().all(|&byte| byte == b'x') && replay.output[kept - 1] == b'y',
            "the replay after evicting {prefix:?} holds only the later output"
        );
    }

    let terminal = fake_terminal(&desk).await;
    let mut live = attached(&desk, &terminal).await;
    let expected: Vec<u8> = (0..HISTORY_BYTES / CHUNK)
        .flat_map(|index| vec![b'a' + (index % 26) as u8; CHUNK])
        .collect();
    for block in expected.chunks(CHUNK) {
        feed(&link, &terminal, block);
    }
    live.until("the live page gets all output", |page| page.output.len() == HISTORY_BYTES)
        .await;
    let mut replay = attached(&desk, &terminal).await;
    assert_chunked(&replay);
    assert!(replay.output == expected, "a full 8 MiB history replays byte for byte");
    feed(&link, &terminal, b"now");
    replay
        .until("live output follows the replay", |page| page.output.len() == HISTORY_BYTES + 3)
        .await;
    assert!(replay.output.ends_with(b"now"));
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_a_stalled_page_is_told_skipped_and_replays_drop_terminal_queries() {
    let root = temp_dir();
    let (desk, link) = fake_stage(root.path(), "dev-x3-stall").await;
    let terminal = fake_terminal(&desk).await;
    let mut stalled = attached(&desk, &terminal).await;
    feed(&link, &terminal, b"QUERY\x1b[6n");
    stalled
        .until("a live page gets the terminal query", |page| page.saw("QUERY\x1b[6n"))
        .await;

    for _ in 0..STALLED_CHUNKS {
        feed(&link, &terminal, &[b'x'; CHUNK]);
    }
    feed(&link, &terminal, b"TAIL\x1b[6nANSWER");
    stalled
        .until("the stalled page catches up", |page| page.output.ends_with(b"TAIL\x1b[6nANSWER"))
        .await;
    assert!(stalled.event("skipped").is_some(), "a page that fell behind the history is told skipped");
    assert!(
        stalled.output.len() < STALLED_CHUNKS * CHUNK,
        "the stalled page skipped evicted output; it got {} bytes",
        stalled.output.len()
    );
    assert_eq!(count(&stalled.output, QUERY), 2, "a live page gets each terminal query once");

    let fresh = attached(&desk, &terminal).await;
    assert!(fresh.output.ends_with(b"TAILANSWER"), "the replay keeps the text around the query");
    assert_eq!(count(&fresh.output, QUERY), 0, "a replay drops terminal queries");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_a_bad_page_frame_ends_the_page_ahead_of_pending_output() {
    let root = temp_dir();
    let (desk, link) = fake_stage(root.path(), "dev-x3-bad").await;
    let terminal = fake_terminal(&desk).await;
    let mut page = attached(&desk, &terminal).await;
    for _ in 0..STALLED_CHUNKS {
        feed(&link, &terminal, &[b'x'; CHUNK]);
    }
    page.control(json!({ "t": "scroll" })).await;
    tokio::time::sleep(QUIET).await;
    feed(&link, &terminal, b"TAIL");
    page.until_closed("a page that sent a bad frame").await;
    let error = page.event("error").expect("the page is told why it ends");
    assert_eq!(error["code"], json!("INVALID_ARGUMENT"), "{error}");
    assert!(
        !page.saw("TAIL"),
        "the error ends the page before output that arrives after the bad frame: {:?}",
        page.events
    );
    assert!(
        page.output.len() < STALLED_CHUNKS * CHUNK,
        "the error drops the output still pending; the page got {} bytes",
        page.output.len()
    );
    assert!(find(&list(&desk).await, &terminal).is_some(), "a bad page frame leaves the terminal open");
    desk.shutdown().await.expect("shut down the desk");
}

#[tokio::test(flavor = "multi_thread")]
async fn x_3_an_exit_drops_a_partial_sequence_and_follows_the_replayed_output() {
    let root = temp_dir();
    let (desk, link) = fake_stage(root.path(), "dev-x3-eof").await;
    let terminal = fake_terminal(&desk).await;
    let mut first = attached(&desk, &terminal).await;
    feed(&link, &terminal, b"hello\x1b[6");
    first.until("the complete output arrives", |page| page.saw("hello")).await;

    let mut page = Page::attach(&desk, &terminal).await;
    page.until("the replay sends the complete output", |page| page.saw("hello"))
        .await;
    assert!(
        !page.within(QUIET, |page| page.event("replayed").is_some()).await,
        "the replay is not over while a sequence is still open"
    );
    exit(&link, &terminal, 7);
    page.until_closed("the exited page").await;
    assert_eq!(page.output, b"hello", "the partial sequence never reaches the page");
    let events: Vec<_> = page
        .frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Event(event) => Some(event.clone()),
            Frame::Bytes(_) => None,
        })
        .collect();
    assert_eq!(
        events,
        vec![json!({ "t": "replayed" }), json!({ "t": "exited", "code": 7 })],
        "the replay completes before the exit"
    );
    assert!(matches!(page.frames.first(), Some(Frame::Bytes(_))), "the output comes before replayed");
    desk.shutdown().await.expect("shut down the desk");
}
