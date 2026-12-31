//! Messages on their way, the same as the apps' outbox (mobile-web
//! features/chat/outbox.tsx): shown in their chat at once, sent in the
//! background, and kept and sent again while there is no network, also
//! after the app is restarted (kept encrypted on this device, in the apps'
//! layout). The client chooses each message's id, so sending one twice is
//! harmless: the server answers 409 for the second. A group message refused
//! because the group's key has changed is encrypted again with the new key.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ostrich_core::api::{ApiError, Message, NewMessage, ReplyPreview};
use ostrich_core::crypto::Decrypted;
use serde::{Deserialize, Serialize};

use super::{Controller, error_text, is_group_key_error, view};

/// How often what waits is tried again.
const RETRY: Duration = Duration::from_secs(15);
/// How many times a group message is encrypted again before giving up
/// (members changing the key at the same moment).
const REENCRYPT_TRIES: usize = 3;
/// Each sign-in's retrying, told apart (one stops when another starts).
static ROUNDS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Outgoing {
    pub id: String,
    pub chat_id: String,
    pub sender_id: String,
    /// Encrypted.
    pub content: String,
    #[serde(default)]
    pub reply_to: Option<ReplyPreview>,
    /// Its encrypted files, already uploaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Groups: members it mentions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// A sealed letter sent as a surprise: when the server delivers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_at: Option<String>,
    pub created_at: String,
    /// "sending": in flight or waiting for the network; "failed": refused.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What was encrypted, to encrypt it again (kept in memory only).
    #[serde(skip)]
    pub plain: Option<String>,
}

impl Outgoing {
    pub fn failed(&self) -> bool {
        self.state == "failed"
    }

    /// As its chat shows it.
    pub fn as_message(&self) -> Message {
        Message {
            id: self.id.clone(),
            chat_id: self.chat_id.clone(),
            sender_id: self.sender_id.clone(),
            content: self.content.clone(),
            // A surprise is dated when it arrives, as the server dates it.
            created_at: self.deliver_at.clone().unwrap_or_else(|| self.created_at.clone()),
            reply_to: self.reply_to.clone(),
            deliver_at: self.deliver_at.clone(),
            ..Default::default()
        }
    }
}

fn key(user: &str) -> String {
    format!("{user}:outbox")
}

/// What became of one try.
enum Outcome {
    Sent(Box<Message>),
    /// Sent before, the answer got lost: the history has it.
    Duplicate,
    /// No network: it waits.
    Waiting,
    Failed(String),
}

impl Controller {
    /// Signed in: what was waiting goes, and is tried again every little
    /// while until logging out.
    pub(super) fn load_outbox(&self, user: &str) {
        let saved: Vec<Outgoing> = self
            .store
            .read(&key(user))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        {
            let mut s = self.state.lock().unwrap();
            let now = std::mem::take(&mut s.outbox);
            s.outbox = saved.into_iter().filter(|o| !now.iter().any(|n| n.id == o.id)).collect();
            s.outbox.extend(now);
            s.outbox_round = ROUNDS.fetch_add(1, Ordering::Relaxed) + 1;
        }
        let round = self.state.lock().unwrap().outbox_round;
        let c = self.clone();
        self.rt.spawn(async move {
            loop {
                tokio::time::sleep(RETRY).await;
                if c.state.lock().unwrap().outbox_round != round {
                    return;
                }
                c.flush_outbox();
            }
        });
        self.flush_outbox();
    }

    /// Logging out: what waited is not sent.
    pub(super) fn forget_outbox(&self, user: &str) {
        let _ = self.store.remove(&key(user));
    }

    fn save_outbox(&self) {
        let (user, data) = {
            let s = self.state.lock().unwrap();
            let Some(acc) = s.account.as_ref() else { return };
            (acc.user_id.clone(), serde_json::to_vec(&s.outbox).unwrap_or_default())
        };
        let result = if data == b"[]" {
            self.store.remove(&key(&user))
        } else {
            self.store.write(&key(&user), &data)
        };
        if let Err(e) = result {
            let t = e.to_string();
            self.ui(move |w| w.set_status(format!("The message waiting to be sent was not saved: {t}").into()));
        }
    }

    /// A message to send: shown at once, then sent.
    pub(super) fn enqueue(&self, item: Outgoing) {
        let (open, id) = {
            let mut s = self.state.lock().unwrap();
            let open = s.open.as_deref() == Some(item.chat_id.as_str());
            let id = item.id.clone();
            s.outbox.push(item);
            (open, id)
        };
        self.save_outbox();
        if open {
            self.render_messages(true);
        }
        self.attempt(id);
    }

    /// Back online, and every little while: sends what is waiting.
    pub(super) fn flush_outbox(&self) {
        let waiting: Vec<String> = {
            let s = self.state.lock().unwrap();
            s.outbox.iter().filter(|o| !o.failed()).map(|o| o.id.clone()).collect()
        };
        for id in waiting {
            self.attempt(id);
        }
    }

    /// A refused message, sent again.
    pub(super) fn retry_outgoing(&self, id: &str) {
        {
            let mut s = self.state.lock().unwrap();
            let Some(o) = s.outbox.iter_mut().find(|o| o.id == id) else {
                return;
            };
            o.state = "sending".into();
            o.error = None;
        }
        self.save_outbox();
        self.render_messages(false);
        self.attempt(id.to_owned());
    }

    /// A refused message, given up.
    pub(super) fn discard_outgoing(&self, id: &str) {
        self.state.lock().unwrap().outbox.retain(|o| o.id != id);
        self.save_outbox();
        self.render_messages(false);
    }

    fn attempt(&self, id: String) {
        let (item, acc, group) = {
            let mut s = self.state.lock().unwrap();
            let Some(item) = s.outbox.iter().find(|o| o.id == id).cloned() else {
                return;
            };
            if item.failed() || !s.in_flight.insert(id.clone()) {
                return;
            }
            let group = s.chats.iter().find(|c| c.id == item.chat_id).is_some_and(|c| c.kind == "group");
            let Some(acc) = s.account.clone() else {
                s.in_flight.remove(&id);
                return;
            };
            (item, acc, group)
        };
        let c = self.clone();
        self.rt.spawn(async move {
            let outcome = c.try_send(&acc, item, group).await;
            c.state.lock().unwrap().in_flight.remove(&id);
            match outcome {
                Outcome::Sent(sent) => {
                    c.state.lock().unwrap().outbox.retain(|o| o.id != id);
                    c.save_outbox();
                    c.upsert(*sent);
                }
                Outcome::Duplicate => {
                    c.state.lock().unwrap().outbox.retain(|o| o.id != id);
                    c.save_outbox();
                    c.render_messages(false);
                }
                Outcome::Waiting => {}
                Outcome::Failed(error) => {
                    if let Some(o) = c.state.lock().unwrap().outbox.iter_mut().find(|o| o.id == id) {
                        o.state = "failed".into();
                        o.error = Some(error.clone());
                    }
                    c.save_outbox();
                    c.ui(move |w| w.set_status(error.into()));
                    c.render_messages(false);
                }
            }
        });
    }

    async fn try_send(&self, acc: &super::Account, mut item: Outgoing, group: bool) -> Outcome {
        let mut tries = 0;
        loop {
            let new = NewMessage {
                id: item.id.clone(),
                content: item.content.clone(),
                attachments: item.attachments.clone(),
                reply_to: item.reply_to.as_ref().map(|r| r.id.clone()),
                mentions: item.mentions.clone(),
                deliver_at: item.deliver_at.clone(),
            };
            let result = acc.client.send_message(&item.chat_id, &new).await;
            if group && is_group_key_error(&result) && tries < REENCRYPT_TRIES {
                tries += 1;
                let Some(plain) = item.plain.clone().or_else(|| self.plain_of(&item)) else {
                    return Outcome::Failed("The message could not be encrypted for the group again".into());
                };
                match self.encrypt_again(acc, &item.chat_id, &item.id, &plain).await {
                    Ok(again) => {
                        item.content = again.clone();
                        item.plain = Some(plain);
                        if let Some(o) = self.state.lock().unwrap().outbox.iter_mut().find(|o| o.id == item.id) {
                            o.content = again;
                            o.plain = item.plain.clone();
                        }
                        self.save_outbox();
                        continue;
                    }
                    Err(e) => return Outcome::Failed(e),
                }
            }
            return match result {
                Ok(sent) => Outcome::Sent(Box::new(sent)),
                Err(ApiError::Server { status: 409, .. }) => Outcome::Duplicate,
                Err(ApiError::Network(_)) => Outcome::Waiting,
                Err(e) => Outcome::Failed(error_text(&e)),
            };
        }
    }

    /// A waiting message's text, decrypted again (after a restart).
    fn plain_of(&self, item: &Outgoing) -> Option<String> {
        let s = self.state.lock().unwrap();
        let me = s.me()?;
        let chat = s.chats.iter().find(|c| c.id == item.chat_id)?;
        match view::decrypt(&me.in_chat(chat), chat, &item.id, &item.sender_id, &item.content) {
            Decrypted::Ok(plain) => Some(plain),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_as_the_apps_keep_it() {
        let json = r#"[{"id":"m1","chatId":"c1","senderId":"u1","content":"x","replyTo":null,"createdAt":"2026-12-31T00:00:00.000Z","state":"sending"}]"#;
        let items: Vec<Outgoing> = serde_json::from_str(json).unwrap();
        assert_eq!(items[0].chat_id, "c1");
        assert!(!items[0].failed());
        let again = serde_json::to_string(&items).unwrap();
        assert!(again.contains("\"chatId\":\"c1\"") && !again.contains("plain"), "{again}");
    }
}
