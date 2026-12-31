//! What this device keeps of the chats, as the server sent them (messages
//! still end-to-end encrypted), in the encrypted records: the chat list and
//! the newest messages of each chat seen here. They show at once on start
//! and when a chat opens, without the network, and search reads them (the
//! server cannot search: it only has ciphertext).

use std::collections::BTreeSet;
use std::time::Duration;

use ostrich_core::api::{Chat, Message};

use super::Controller;

/// Kept per chat, as the apps do.
const MESSAGES_KEPT: usize = 300;
const SAVE_DELAY: Duration = Duration::from_secs(1);

fn chats_key(user: &str) -> String {
    format!("cache-{user}-chats")
}

fn messages_key(user: &str, chat: &str) -> String {
    format!("cache-{user}-messages-{chat}")
}

/// The chats with saved messages, to remove them all on logout.
fn index_key(user: &str) -> String {
    format!("cache-{user}-index")
}

impl Controller {
    fn user_id(&self) -> Option<String> {
        self.state.lock().unwrap().account.as_ref().map(|a| a.user_id.clone())
    }

    fn read_json<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.store.read(key).and_then(|v| serde_json::from_slice(&v).ok())
    }

    /// The chat list as last seen, until the server answers.
    pub(super) fn cached_chats(&self) -> Vec<Chat> {
        let Some(user) = self.user_id() else { return Vec::new() };
        self.read_json(&chats_key(&user)).unwrap_or_default()
    }

    pub(super) fn cache_chats(&self, chats: &[Chat]) {
        let Some(user) = self.user_id() else { return };
        if let Ok(data) = serde_json::to_vec(chats) {
            let _ = self.store.write(&chats_key(&user), &data);
        }
    }

    /// A chat's saved messages, oldest first.
    pub(super) fn cached_messages(&self, chat_id: &str) -> Vec<Message> {
        let Some(user) = self.user_id() else { return Vec::new() };
        self.read_json(&messages_key(&user, chat_id)).unwrap_or_default()
    }

    fn write_messages(&self, user: &str, chat_id: &str, messages: &[Message]) {
        let start = messages.len().saturating_sub(MESSAGES_KEPT);
        let Ok(data) = serde_json::to_vec(&messages[start..]) else { return };
        if self.store.write(&messages_key(user, chat_id), &data).is_err() {
            return;
        }
        let mut index: BTreeSet<String> = self.read_json(&index_key(user)).unwrap_or_default();
        if index.insert(chat_id.to_owned())
            && let Ok(data) = serde_json::to_vec(&index)
        {
            let _ = self.store.write(&index_key(user), &data);
        }
    }

    /// The open chat's messages changed: saved once they settle.
    pub(super) fn cache_open_chat_soon(&self) {
        let generation = {
            let mut s = self.state.lock().unwrap();
            s.cache_generation += 1;
            s.cache_generation
        };
        let c = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(SAVE_DELAY).await;
            let (user, chat, messages) = {
                let s = c.state.lock().unwrap();
                if s.cache_generation != generation {
                    return;
                }
                let (Some(acc), Some(open)) = (s.account.as_ref(), s.open.as_ref()) else {
                    return;
                };
                // Rooms are not kept on the device, as in the apps.
                if s.messages.is_empty() || s.open_chat().is_some_and(|c| c.kind == "room") {
                    return;
                }
                (acc.user_id.clone(), open.clone(), s.messages.clone())
            };
            // Older pages loaded here may go past what is kept: the newest stay.
            let _ = tokio::task::spawn_blocking(move || c.write_messages(&user, &chat, &messages)).await;
        });
    }

    /// A message, new or changed, for a chat that is not open: kept with
    /// what is saved of it.
    pub(super) fn cache_message(&self, chat_id: &str, message: Message) {
        let Some(user) = self.user_id() else { return };
        if self.state.lock().unwrap().chats.iter().any(|c| c.id == chat_id && c.kind == "room") {
            return;
        }
        let mut messages = self.cached_messages(chat_id);
        match messages.iter_mut().find(|m| m.id == message.id) {
            Some(m) => *m = message,
            None => messages.push(message),
        }
        self.write_messages(&user, chat_id, &messages);
    }

    /// A message deleted in a chat that is not open.
    pub(super) fn uncache_message(&self, chat_id: &str, message_id: &str) {
        let Some(user) = self.user_id() else { return };
        let mut messages = self.cached_messages(chat_id);
        let before = messages.len();
        messages.retain(|m| m.id != message_id);
        if messages.len() != before {
            self.write_messages(&user, chat_id, &messages);
        }
    }

    /// A chat deleted or left: its saved messages go.
    pub(super) fn forget_cached_chat(&self, chat_id: &str) {
        let Some(user) = self.user_id() else { return };
        let _ = self.store.remove(&messages_key(&user, chat_id));
    }

    /// Logging out: everything saved of the account leaves this device.
    pub(super) fn forget_cache(&self) {
        let Some(user) = self.user_id() else { return };
        let index: BTreeSet<String> = self.read_json(&index_key(&user)).unwrap_or_default();
        for chat in index {
            let _ = self.store.remove(&messages_key(&user, &chat));
        }
        let _ = self.store.remove(&index_key(&user));
        let _ = self.store.remove(&chats_key(&user));
    }
}
