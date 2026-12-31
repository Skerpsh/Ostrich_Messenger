//! Drafts: what was typed in a chat and not sent stays, per chat, on this
//! device (in the encrypted records), and the chat list shows it.

use std::collections::HashMap;
use std::time::Duration;

use super::Controller;

/// Saved this long after the last key press.
const SAVE_DELAY: Duration = Duration::from_millis(500);

pub(super) fn key(user_id: &str) -> String {
    format!("drafts-{user_id}")
}

impl Controller {
    /// The signed-in account's drafts, from this device.
    pub(super) fn load_drafts(&self, user_id: &str) {
        let drafts: HashMap<String, String> = self
            .store
            .read(&key(user_id))
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        self.state.lock().unwrap().drafts = drafts;
    }

    /// The draft of a chat, "" if none.
    pub(super) fn draft_of(&self, chat_id: &str) -> String {
        self.state.lock().unwrap().drafts.get(chat_id).cloned().unwrap_or_default()
    }

    /// The composer changed: kept for the open chat (not while a message is
    /// being edited, whose text is not a draft).
    pub(super) fn keep_draft(&self, text: String) {
        let generation = {
            let mut s = self.state.lock().unwrap();
            let Some(open) = s.open.clone() else { return };
            if s.editing.is_some() {
                return;
            }
            let text = text.trim_end().to_owned();
            if text.is_empty() {
                if s.drafts.remove(&open).is_none() {
                    return;
                }
            } else {
                s.drafts.insert(open, text);
            }
            s.drafts_generation += 1;
            s.drafts_generation
        };
        let c = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(SAVE_DELAY).await;
            if c.state.lock().unwrap().drafts_generation == generation {
                c.save_drafts();
            }
        });
    }

    /// A chat's draft was sent.
    pub(super) fn drop_draft(&self, chat_id: &str) {
        let removed = self.state.lock().unwrap().drafts.remove(chat_id).is_some();
        if removed {
            self.save_drafts();
        }
    }

    pub(super) fn save_drafts(&self) {
        let (user, data) = {
            let s = self.state.lock().unwrap();
            let Some(acc) = s.account.as_ref() else { return };
            (acc.user_id.clone(), serde_json::to_vec(&s.drafts).unwrap_or_default())
        };
        let result = if data == b"{}" {
            self.store.remove(&key(&user))
        } else {
            self.store.write(&key(&user), &data)
        };
        if let Err(e) = result {
            let t = e.to_string();
            self.ui(move |w| w.set_status(format!("The draft was not saved: {t}").into()));
        }
    }

    /// Logging out: the account's drafts leave this device.
    pub(super) fn forget_drafts(&self) {
        let user = self.state.lock().unwrap().account.as_ref().map(|a| a.user_id.clone());
        if let Some(user) = user {
            let _ = self.store.remove(&key(&user));
        }
    }
}
