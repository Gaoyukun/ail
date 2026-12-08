use std::sync::Arc;

use ail_harness::{AcpAdapter, HarnessAdapter, HarnessDef, HarnessError, OsProcessTree};

use crate::zones::Messages;

pub(crate) fn messages() -> Messages {
    Vec::new()
}

pub(crate) fn acp_adapter(
    def: &HarnessDef,
    instance: &str,
) -> Result<Arc<dyn HarnessAdapter>, HarnessError> {
    let tree = Arc::new(OsProcessTree::new());
    Ok(Arc::new(AcpAdapter::new(def, tree, instance)?))
}
