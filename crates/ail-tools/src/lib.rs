mod copy;
mod ctx;
mod host;
mod jobs;
mod output;
mod plane;
mod resources;
mod spec;
mod workspace;
mod zones;

pub use ail_proto::fam::tool::MachineDir;
pub use copy::{
    COPY_CHUNK_BYTES, COPY_HASH_MISMATCH, COPY_MAX_BYTES, COPY_STAGING_PREFIX, COPY_WAIT_DEFAULT_S, COPY_WAIT_MAX_S,
    CopyListing, CopyStaging, CopyStep, copy_dir_path, copy_read,
};
pub use ctx::{MachineSet, ToolCtx};
pub use host::{ToolHost, WorkspaceCall};
pub use jobs::{JOB_LOG_LIMIT, JOB_NOT_FOUND, JOB_RETENTION_MS, JobHost, JobHostConfig};
pub use output::{ContentBlock, ToolError, ToolOutput, tool_outcome, tool_result};
pub use plane::{AUTHZ_DENIED, Authorized, HOST_PARAM, authorize, listing, visible};
pub use resources::{COMMAND_SOURCE, Hit, RESOURCE_MULTI_HIT, ResourceMatcher, SCRIPT_SCAN_BYTES};
pub use spec::{ALWAYS, HostParam, ToolExec, ToolFn, ToolSpec};
pub use zones::tool_specs;
