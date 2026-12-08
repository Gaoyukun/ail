use std::env;
use std::path::PathBuf;
use std::process::Command;

const FIXTURE_SOURCE: &str = "fixtures/script_fixture.rs";

fn main() {
    println!("cargo:rerun-if-changed={FIXTURE_SOURCE}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let target = env::var("TARGET").expect("cargo sets TARGET");
    let suffix = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        ".exe"
    } else {
        ""
    };
    let exe = out.join(format!("script-fixture{suffix}"));
    let rustc = env::var_os("RUSTC").expect("cargo sets RUSTC");
    let status = Command::new(&rustc)
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "bin",
            "--crate-name",
            "script_fixture",
            "--target",
            &target,
            FIXTURE_SOURCE,
            "-o",
        ])
        .arg(&exe)
        .status()
        .unwrap_or_else(|e| panic!("run {} for {FIXTURE_SOURCE}: {e}", rustc.display()));
    assert!(status.success(), "building {FIXTURE_SOURCE} failed: {status}");
    println!("cargo:rustc-env=AIL_SCRIPT_FIXTURE={}", exe.display());
}
