mod adapters;
mod config;
mod daemon;
mod dir;
mod error;
mod join;
mod mcp;
mod probe;
mod project_git;
mod projects;
mod residency;
mod switch;
mod terminal;
mod tokens;
mod ui_build;
mod ui_upload;
mod zones;

pub use adapters::{AdapterSelect, BuiltinAdapters};
pub use config::{CONFIG_FILE, DaemonConfig, IDENTITY_DIR};
pub use daemon::{Daemon, DaemonExit, DaemonHandle};
pub use error::{
    ALREADY_INSTALLED, ALREADY_JOINED, CONFIG_MISSING, CONFIG_PARSE, DATA_DIR_FOREIGN,
    DATA_DIR_LOCKED, DaemonError, IDENTITY_INVALID, INSTANCE_MISMATCH, INVALID_ARGUMENT, IO,
    NOT_INSTALLED, SERVICE_FAILED,
};
pub use residency::{
    Installed, Resident, Uninstalled, install, launcher_log, uninstall, write_launcher,
};
pub use join::{JoinRequest, Left, join, leave};
pub use mcp::{
    DeskTools, LinkDesk, MCP_FRAME_MAX_BYTES, McpEndpoint, McpFrame, TOOL_RESULT_TOO_LARGE,
    UNAUTHORIZED, read_frame, write_frame,
};
pub use probe::{DesktopFacts, Probe, SCRIPT_ENGINE, desktop_capable, probe, probe_capabilities};
pub use switch::{
    DAEMON_RESTARTED, LAUNCHER_ENV, SWITCH_ALREADY_ROLLED_BACK, SWITCH_EXIT_CODE,
    SWITCH_NOT_SUPERVISED, launched_by_launcher,
};
pub use terminal::PtyGate;
pub use tokens::{SESSION_TOKEN_BYTES, SessionTokens};
pub use ui_build::{BuildError, NodeEnv, check_built, node_supported, npm_registry, strip_ansi};
