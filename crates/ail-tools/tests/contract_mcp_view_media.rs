use std::fs;
use std::sync::Arc;

use ail_harness::OsProcessTree;
use ail_tools::{ContentBlock, JobHost, JobHostConfig, MachineDir, MachineSet, ToolCtx, ToolHost, WorkspaceCall};
use serde_json::{Map, json};

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[tokio::test(flavor = "multi_thread")]
async fn contract_mcp_view_media_is_staged_in_the_draft_under_a_plain_path() {
    let root = tempfile::tempdir().expect("temp dir");
    let draft = root.path().join("draft");
    fs::create_dir_all(&draft).expect("create the draft");
    let checkout = root.path().join("checkout");
    fs::create_dir_all(&checkout).expect("create the checkout");
    let image = root.path().join("outside.png");
    fs::write(&image, PNG).expect("write the image");
    let jobs = JobHost::open(JobHostConfig::new(root.path().join("jobs"), Arc::new(OsProcessTree::new()), "dev-contract-mcp-view-media"))
        .expect("open the job host");
    let host = ToolHost::new(jobs);
    host.set_media_reader("s-media", "read_file", &draft);
    let home = MachineDir {
        name: "m1".to_string(),
        cwd: checkout.to_str().expect("UTF-8 path").to_string(),
    };
    let ctx = ToolCtx {
        session_id: "s-media".to_string(),
        machine_set: MachineSet::new(home, Vec::new()).expect("one machine"),
        permissions: ["workspace_read".to_string()].into(),
    };
    let mut args = Map::new();
    args.insert("path".to_string(), json!(image.to_str().expect("UTF-8 path")));
    let output = host
        .call(&ctx, WorkspaceCall { tool: "view".to_string(), args })
        .await
        .expect("view an image");
    let ContentBlock::Text { text } = &output.content[0] else {
        panic!("the first block is the instruction: {output:?}");
    };
    let staged: Vec<_> = fs::read_dir(draft.join("view-media"))
        .expect("view-media exists")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    assert_eq!(staged.len(), 1, "{staged:?}");
    let canonical = fs::canonicalize(&staged[0]).expect("canonical staged path");
    let shown = canonical.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    assert!(text.contains(&format!("Local scratch copy: {shown}\n")), "{text}");
    assert!(text.contains(&format!("call `read_file` on `{shown}`")), "{text}");
    assert!(!text.contains("//?/") && !text.contains(r"\\?\"), "{text}");
    assert_eq!(fs::read(&staged[0]).expect("read the copy"), PNG);
    assert_eq!(fs::read_dir(&checkout).expect("read the checkout").count(), 0, "nothing is staged in the session cwd");
}
