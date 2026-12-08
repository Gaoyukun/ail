use std::sync::Arc;

use ail_harness::{AdapterKind, HarnessAdapter, HarnessDef, HarnessError};

use crate::zones;

pub trait AdapterSelect: Send + Sync {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError>;
}

pub struct BuiltinAdapters {
    instance: String,
}

impl BuiltinAdapters {
    pub fn new(instance: impl Into<String>) -> BuiltinAdapters {
        BuiltinAdapters {
            instance: instance.into(),
        }
    }
}

impl AdapterSelect for BuiltinAdapters {
    fn select(&self, def: &HarnessDef) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
        match def.kind {
            AdapterKind::Script => zones::sessions::script_adapter(def),
            AdapterKind::Acp => zones::harness::acp_adapter(def, &self.instance),
        }
    }
}
