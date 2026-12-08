use std::process::ExitCode;

use ail_testkit::{FakeAil, fake_ail};

fn main() -> ExitCode {
    fake_ail(FakeAil::Reject)
}
