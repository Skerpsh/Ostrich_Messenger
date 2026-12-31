//! The keys each contact had when this computer first saw them, one file
//! per account (known-keys-<id>.json, the Go CLI's own): a different key
//! later means the contact set up a new account key, or the server is
//! swapping keys; the CLI then asks to compare the safety code.

use std::collections::BTreeMap;

use ostrich_core::known::KnownKeys;

use crate::files;

fn path(own_id: &str) -> Option<std::path::PathBuf> {
    files::is_user_id(own_id).then(|| files::dir().map(|d| d.join(format!("known-keys-{own_id}.json"))))?
}

pub fn load(own_id: &str) -> KnownKeys {
    let map: BTreeMap<String, String> = path(own_id)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    KnownKeys(map)
}

/// Errors are ignored: the check then starts over next time.
pub fn save(own_id: &str, keys: &KnownKeys) {
    if let (Some(p), Ok(data)) = (path(own_id), serde_json::to_vec(&keys.0)) {
        let _ = files::write_private(&p, &data);
    }
}
