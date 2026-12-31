//! The keys each contact had when this device first saw them, by user ID:
//! "public", or "public signing" once their app has a signing key (as the
//! app keeps them, `known-keys.ts`, and the CLI, `knownkeys.go`). A
//! different key later means the contact set up a new account key, or the
//! server is swapping keys to read the chat or to sign group changes as
//! them: the app then asks to compare the safety code.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct KnownKeys(pub BTreeMap<String, String>);

fn entry(public_key: &str, signing_key: &str) -> String {
    if signing_key.is_empty() {
        public_key.to_owned()
    } else {
        format!("{public_key} {signing_key}")
    }
}

fn split(entry: &str) -> (&str, &str) {
    entry.split_once(' ').unwrap_or((entry, ""))
}

/// A key differs from the remembered entry (a signing key counts once both
/// are known).
fn changed_from(entry: &str, public_key: &str, signing_key: &str) -> bool {
    let (public, signing) = split(entry);
    public != public_key || (!signing_key.is_empty() && !signing.is_empty() && signing != signing_key)
}

impl KnownKeys {
    /// The remembered public key of a user, if any.
    pub fn public_of(&self, user_id: &str) -> Option<&str> {
        self.0.get(user_id).map(|e| split(e).0)
    }

    /// The user's keys differ from those this device knows.
    pub fn changed(&self, user_id: &str, public_key: &str, signing_key: &str) -> bool {
        self.0.get(user_id).is_some_and(|e| changed_from(e, public_key, signing_key))
    }

    /// Keeps keys seen for the first time, and a signing key that comes
    /// later; reports whether anything was added. A changed key is never
    /// taken over: only `accept` does that, after the user compared codes.
    pub fn remember(&mut self, user_id: &str, public_key: &str, signing_key: &str) -> bool {
        if public_key.is_empty() {
            return false;
        }
        if let Some(e) = self.0.get(user_id)
            && (changed_from(e, public_key, signing_key) || signing_key.is_empty() || e.contains(' '))
        {
            return false;
        }
        self.0.insert(user_id.to_owned(), entry(public_key, signing_key));
        true
    }

    /// The user compared safety codes: their current keys are the ones.
    pub fn accept(&mut self, user_id: &str, public_key: &str, signing_key: &str) {
        self.0.insert(user_id.to_owned(), entry(public_key, signing_key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_first_and_flags_changes() {
        let mut k = KnownKeys::default();
        assert!(k.remember("u", "P", ""));
        assert!(!k.changed("u", "P", "S"));
        assert!(k.remember("u", "P", "S"));
        assert_eq!(k.0["u"], "P S");
        assert!(!k.remember("u", "P", "S"));
        assert!(k.changed("u", "Q", "S"));
        assert!(k.changed("u", "P", "T"));
        assert!(!k.remember("u", "Q", "S"));
        k.accept("u", "Q", "S");
        assert!(!k.changed("u", "Q", "S"));
        assert!(!k.changed("other", "X", ""));
    }
}
