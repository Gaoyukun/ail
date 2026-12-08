mod clock;
mod contracts;
mod data_dir;
mod fake_ail;
mod git;
mod harness;
mod http;
mod logs;
mod process;
mod process_tree;
mod script_fixture;
mod ui;

pub use clock::ManualClock;
pub use contracts::{
    RouteContract, contract_path, contract_text, contract_yaml, event_contract, repo_root,
    route_contracts,
};
pub use data_dir::{
    DEFAULT_DESK_TOML, Scratch, temp_dir, write_desk_toml, write_marker, yaml_to_toml,
};
pub use fake_ail::{FAKE_AIL_CHILD_PID, FakeAil, fake_ail};
pub use git::{FaultGit, commit_count, commit_files, git, init_repo, set_identity, write_files};
pub use harness::{FakeHarness, FakeTurn};
pub use http::{
    HttpResponse, connect_from, free_loopback_port, http_get, http_put, http_request, http_send,
};
pub use logs::{LogCapture, assert_event_contract, capture, event_record};
pub use process::{ChildGuard, Finished, run_with_timeout};
pub use process_tree::FaultProcessTree;
pub use script_fixture::{GRANDCHILD_MARKER, process_alive, script_fixture};
pub use ui::{
    SHELL_META, TarEntry, UI_MANIFEST, api_contract, shell_meta, tar_gz, ui_file_listing, ui_fixture_shell, ui_manifest,
    ui_source_manifest,
};
