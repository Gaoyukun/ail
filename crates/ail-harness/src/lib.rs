mod acp;
mod adapter;
mod error;
mod os_process;
mod process;
mod script;

pub use acp::{
    ALLOW_MCP_SERVER_ENV, ALLOW_READ_DIR_ENV, ALLOW_READ_TOOL_ENV, ALLOW_TOOLS_ENV, AcpAdapter,
    AcpHarnessDef, MCP_ENDPOINT_ENV, PrepStep, PromptErrorResume, ResumeMethod, SESSION_AUTH_ENV,
    SESSION_CWD, SessionFile, UsageCostMode,
};
pub use adapter::{
    AdapterKind, CloseReport, ConfigChoice, ConfigKnob, ConfigOption, HarnessAdapter, HarnessDef,
    HarnessSession, InputBlock, McpLaunch, OpenSessionRequest, SessionCapabilities, SessionConfig,
    TurnEvent, TurnEventKind, TurnEvents, TurnInput, TurnOutcome,
};
pub use error::{
    BOOT_FAILED, CLOSE_FAILED, CONFIG_KNOB_UNAVAILABLE, HarnessError, INVALID_CONFIG_VALUE,
    NON_INTERACTIVE_SESSION, PROTOCOL_ERROR, RESUME_UNSUPPORTED, SESSION_CLOSED,
    TURN_ALREADY_ACTIVE, TURN_FAILED,
};
#[cfg(windows)]
pub use os_process::JobTree;
pub use os_process::OsProcessTree;
pub use os_process::output::{OutputRead, OutputStop, channel as output_channel};
pub use process::{ProcessTree, TreeChild, TreeCommand, TreeHandle, TreeProcess};
pub use script::{OUTPUT_TAIL_BYTES, REPORT_FILE_ENV, SCRIPT_ENGINE, ScriptEngine};
