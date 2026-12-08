use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ail_proto::NOT_IMPLEMENTED;
use ail_proto::fam::tool::ResourceRule;
use serde_json::{Map, Value};

use crate::copy::CopyStaging;
use crate::ctx::ToolCtx;
use crate::jobs::JobHost;
use crate::output::{ToolError, ToolOutput};
use crate::resources::ResourceMatcher;
use crate::spec::{ToolExec, ToolFn};
use crate::zones;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceCall {
    pub tool: String,
    pub args: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct MediaReader {
    pub(crate) tool: String,
    pub(crate) draft: PathBuf,
}

pub struct ToolHost {
    tools: BTreeMap<&'static str, ToolFn<ToolHost>>,
    media: Mutex<HashMap<String, MediaReader>>,
    resources: Mutex<Arc<ResourceMatcher>>,
    jobs: JobHost,
    copies: CopyStaging,
}

impl ToolHost {
    pub fn new(jobs: JobHost) -> ToolHost {
        let tools = zones::tool_specs()
            .into_iter()
            .filter_map(|spec| match spec.exec {
                ToolExec::Daemon(call) => Some((spec.name, call)),
                ToolExec::Desk => None,
            })
            .collect();
        ToolHost {
            tools,
            media: Mutex::new(HashMap::new()),
            resources: Mutex::new(Arc::new(ResourceMatcher::default())),
            jobs,
            copies: CopyStaging::new(),
        }
    }

    pub fn jobs(&self) -> &JobHost {
        &self.jobs
    }

    pub fn copies(&self) -> &CopyStaging {
        &self.copies
    }

    pub fn set_resources(&self, rules: &[ResourceRule]) -> Result<(), ToolError> {
        let matcher = Arc::new(ResourceMatcher::new(rules)?);
        *self.resources.lock().expect("resource matcher mutex poisoned") = matcher;
        Ok(())
    }

    pub(crate) fn resources(&self) -> Arc<ResourceMatcher> {
        self.resources
            .lock()
            .expect("resource matcher mutex poisoned")
            .clone()
    }

    pub async fn call(&self, ctx: &ToolCtx, call: WorkspaceCall) -> Result<ToolOutput, ToolError> {
        let Some(run) = self.tools.get(call.tool.as_str()) else {
            return Err(ToolError::new(
                NOT_IMPLEMENTED,
                format!("this daemon has no tool named {:?}", call.tool),
            ));
        };
        run(self, ctx, call.args).await
    }

    pub fn set_media_reader(&self, session_id: &str, tool: &str, draft: &Path) {
        let reader = MediaReader {
            tool: tool.to_string(),
            draft: draft.to_path_buf(),
        };
        self.media
            .lock()
            .expect("media reader mutex poisoned")
            .insert(session_id.to_string(), reader);
    }

    pub fn clear_media_reader(&self, session_id: &str) {
        self.media
            .lock()
            .expect("media reader mutex poisoned")
            .remove(session_id);
    }

    pub(crate) fn media_reader(&self, session_id: &str) -> Option<MediaReader> {
        self.media
            .lock()
            .expect("media reader mutex poisoned")
            .get(session_id)
            .cloned()
    }
}
