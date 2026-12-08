use std::path::Path;

use sha2::{Digest, Sha256};

pub const CONTRACT_SOURCES: [&str; 2] = ["spec/contracts/api/routes.yaml", "spec/contracts/api/live.yaml"];

pub fn api_contract(texts: &[Vec<u8>]) -> String {
    let mut hash = Sha256::new();
    for text in texts {
        let mut normalized = Vec::with_capacity(text.len());
        for (at, byte) in text.iter().enumerate() {
            if *byte == b'\r' && text.get(at + 1) == Some(&b'\n') {
                continue;
            }
            normalized.push(*byte);
        }
        hash.update((normalized.len() as u64).to_be_bytes());
        hash.update(&normalized);
    }
    hash.finalize()[..6].iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn api_contract_at(repo: &Path) -> Result<String, String> {
    let texts = CONTRACT_SOURCES
        .iter()
        .map(|source| {
            let path = repo.join(source);
            std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(api_contract(&texts))
}
