mod copy;
mod inspect;
mod jobs;
mod workspace;

use crate::spec::ToolSpec;

pub(crate) fn specs() -> Vec<ToolSpec> {
    [workspace::specs(), jobs::specs(), copy::specs(), inspect::specs()]
        .into_iter()
        .flatten()
        .collect()
}
