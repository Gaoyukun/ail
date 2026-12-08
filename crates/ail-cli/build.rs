use std::env;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("ail-cli build: cannot run `git {}`: {e}", args.join(" ")));
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).unwrap_or_else(|e| {
        panic!(
            "ail-cli build: `git {}` printed non-UTF-8: {e}",
            args.join(" ")
        )
    });
    Some(text.trim().to_string())
}

fn main() {
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| {
        panic!("ail-cli build: `git rev-parse --short=12 HEAD` failed; build from a git checkout")
    });
    let target = env::var("TARGET").expect("cargo sets TARGET for build scripts");
    println!("cargo:rustc-env=AIL_COMMIT={commit}");
    println!("cargo:rustc-env=AIL_TARGET={target}");
    let watched = git(&["rev-parse", "--git-path", "HEAD"])
        .expect("ail-cli build: `git rev-parse --git-path HEAD` failed");
    println!("cargo:rerun-if-changed={watched}");
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        for path in [reference.as_str(), "packed-refs"] {
            let watched = git(&["rev-parse", "--git-path", path]).unwrap_or_else(|| {
                panic!("ail-cli build: `git rev-parse --git-path {path}` failed")
            });
            println!("cargo:rerun-if-changed={watched}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
