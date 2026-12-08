use std::collections::BTreeSet;
use std::path::Path;

use ail_proto::fam::tool::MachineDir;

use crate::output::ToolError;
use crate::workspace::INVALID_ARGUMENT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineSet {
    machines: Vec<MachineDir>,
}

impl MachineSet {
    pub fn new(home: MachineDir, others: Vec<MachineDir>) -> Result<MachineSet, ToolError> {
        let machines: Vec<MachineDir> = std::iter::once(home).chain(others).collect();
        let mut seen = BTreeSet::new();
        if let Some(twice) = machines.iter().find(|machine| !seen.insert(machine.name.as_str())) {
            return Err(ToolError::new(
                INVALID_ARGUMENT,
                format!(
                    "machine {} is named more than once in the machine set {machines:?}",
                    twice.name
                ),
            ));
        }
        Ok(MachineSet { machines })
    }

    pub fn home(&self) -> &str {
        &self.machines[0].name
    }

    pub fn machines(&self) -> &[MachineDir] {
        &self.machines
    }

    pub fn names(&self) -> Vec<&str> {
        self.machines.iter().map(|machine| machine.name.as_str()).collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.machines.iter().any(|machine| machine.name == name)
    }

    pub fn cwd(&self, name: &str) -> Option<&str> {
        self.machines
            .iter()
            .find(|machine| machine.name == name)
            .map(|machine| machine.cwd.as_str())
    }

    pub fn is_multi(&self) -> bool {
        self.machines.len() > 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCtx {
    pub session_id: String,
    pub machine_set: MachineSet,
    pub permissions: BTreeSet<String>,
}

impl ToolCtx {
    pub fn cwd(&self) -> &Path {
        Path::new(&self.machine_set.machines[0].cwd)
    }
}
