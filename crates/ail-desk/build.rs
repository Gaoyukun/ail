#[path = "../ail-ui/contract.rs"]
mod contract;

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let repo = manifest_dir.join("../..");
    for source in contract::CONTRACT_SOURCES {
        println!("cargo:rerun-if-changed={}", repo.join(source).display());
    }
    let hash = contract::api_contract_at(&repo).unwrap_or_else(|e| panic!("the desk API contract: {e}"));
    println!("cargo:rustc-env=AIL_API_CONTRACT={hash}");
}
