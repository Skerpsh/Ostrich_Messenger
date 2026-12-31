//! Moving in from the Electron app (crate::legacy): the first time this app
//! starts with no session of its own, the old app's session, key, app lock
//! and settings come over, so nobody signs in again and the lock is never
//! weaker. The old profile is removed only once the session has worked with
//! the server; until then it stays, and a failed move leaves the sign-in
//! screen and tries again at the next start.

use std::collections::{BTreeMap, HashMap};

use ostrich_core::crypto;
use ostrich_core::known::KnownKeys;
use ostrich_core::lock::{self, AppLock};
use zeroize::Zeroizing;

use super::{Controller, THEME_KEY};
use crate::legacy;
use crate::secrets::StoredSession;

/// Set while the old profile is still there after a move.
const MOVED_KEY: &str = "moved-from-electron";
/// An OstrichID shown at sign-up and not yet confirmed as saved.
pub(super) const PENDING_ID: &str = "pending-id";

/// Device settings kept under the same names.
const SETTINGS: [&str; 5] = [
    THEME_KEY,
    super::prefs::PERSONALIZATION_KEY,
    super::looks::ACCENT_KEY,
    super::settings::NOTIFY_KEY,
    super::settings::PREVIEWS_KEY,
];

#[derive(serde::Deserialize)]
struct OldUser {
    id: String,
    username: String,
}

impl Controller {
    /// At start, with no session of this app: takes over the Electron
    /// app's. True if a session came over.
    pub(super) fn move_in(&self) -> bool {
        let Some(old) = legacy::find() else { return false };
        let Ok(values) = old.storage() else { return false };
        let opener = old.unsealer();
        let get = |k: &str| values.get(k).and_then(|v| opener.open(v)).map(Zeroizing::new);

        // Nothing is written unless the session and key can be read (the
        // keyring may be locked or gone: then the next start tries again).
        let (Some(token), Some(user), Some(key)) = (get("ostrich-token"), get("ostrich-user"), get("ostrich-private-key")) else {
            return false;
        };
        let Ok(user) = serde_json::from_str::<OldUser>(&user) else {
            return false;
        };
        if crypto::unb64(&key).ok().is_none_or(|k| k.len() != 32) {
            return false;
        }

        // The lock first: the PIN, its failures, the wipe and duress PINs.
        for k in [lock::CONFIG_KEY, lock::FAILURES_KEY, lock::DURESS_KEY, lock::DURESS_FAKE_KEY] {
            if let Some(v) = get(k) {
                let _ = self.store.write(k, v.as_bytes());
            }
        }
        *self.applock.lock().unwrap() = AppLock::load(self.store.clone());

        for k in SETTINGS {
            if let Some(v) = get(k) {
                let _ = self.store.write(k, v.as_bytes());
            }
        }
        if let Some(wallpaper) = get("ostrich-personalization").and_then(|p| wallpaper(&p)) {
            let _ = self.store.write(super::looks::WALLPAPER_KEY, wallpaper.as_bytes());
        }
        let _ = self.store.write(
            &super::groups::known_record(&user.id),
            known_keys(&values, &opener, &user.id).as_bytes(),
        );
        let drafts = drafts(&values, &opener, &user.id);
        if !drafts.is_empty() {
            let _ = self.store.write(
                &super::drafts::key(&user.id),
                serde_json::to_string(&drafts).unwrap_or_default().as_bytes(),
            );
        }
        if let Some(id) = get("ostrich-pending-id") {
            let _ = self.secrets.set(PENDING_ID, &id);
        }

        let stored = StoredSession {
            server: self.server.clone(),
            token: token.to_string(),
            user_id: user.id,
            username: user.username,
            private_key: key.to_string(),
        };
        if self.secrets.save_session(&stored).is_err() {
            return false;
        }
        let _ = self.store.write(MOVED_KEY, b"1");
        // The theme and the look came over after the window was drawn.
        let c = self.clone();
        self.ui(move |w| {
            super::set_dark(w, c.store.read_string(THEME_KEY).as_deref() != Some("light"));
            c.apply_prefs(w);
        });
        true
    }

    /// The session works with the server: the old profile goes, with the
    /// key the keyring kept for it.
    pub(super) fn finish_move(&self) {
        if super::trial() || self.store.read(MOVED_KEY).is_none() {
            return;
        }
        let c = self.clone();
        // Off the window's thread: removing files and the keyring call.
        std::thread::spawn(move || {
            if let Some(old) = legacy::find() {
                old.remove();
            }
            let _ = c.store.remove(MOVED_KEY);
        });
    }

    /// Wiping or signing out: nothing of the old app stays either.
    pub(super) fn forget_old_app(&self) {
        // A trial leaves the Electron app alone.
        if super::trial() {
            return;
        }
        if let Some(old) = legacy::find() {
            old.remove();
        }
        let _ = self.store.remove(MOVED_KEY);
    }
}

/// The contacts' keys as the old app remembered them ("public" or "public
/// signing", by user), in this app's record.
fn known_keys(values: &BTreeMap<String, String>, opener: &legacy::Unsealer, me: &str) -> String {
    let prefix = format!("ostrich-peer-key-{me}-");
    let known = KnownKeys(
        values
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_owned(), opener.open(v)?)))
            .collect(),
    );
    serde_json::to_string(&known).unwrap_or_default()
}

/// The wallpaper from the old app's look settings; a photo stays behind
/// (it was kept in the web cache, not with the settings).
fn wallpaper(personalization: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(personalization).ok()?;
    let wallpaper = value.get("wallpaper")?;
    (wallpaper.get("pattern")?.as_str()? != "photo").then(|| wallpaper.to_string())
}

/// Unsent text by chat.
fn drafts(values: &BTreeMap<String, String>, opener: &legacy::Unsealer, me: &str) -> HashMap<String, String> {
    let prefix = format!("ostrich-draft-{me}-");
    values
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_owned(), opener.open(v)?)))
        .filter(|(_, text)| !text.is_empty())
        .collect()
}
