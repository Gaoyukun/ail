mod copy;
mod jobs;
mod machines;

use crate::zones::Messages;

pub(crate) fn messages() -> Messages {
    [jobs::messages(), machines::messages(), copy::messages()]
        .into_iter()
        .flatten()
        .collect()
}
