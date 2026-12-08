use std::collections::BTreeMap;

use rust_embed::Embed;

#[derive(Embed)]
#[folder = "../../web/dist"]
struct Dist;

pub fn shell() -> BTreeMap<String, Vec<u8>> {
    Dist::iter()
        .map(|path| {
            let file = Dist::get(&path).expect("rust-embed lists only files it holds");
            (path.into_owned(), file.data.into_owned())
        })
        .collect()
}
