//! Messages on their way, like the apps' outbox: shown in the chat at once
//! with "sending…", sent in the background, and kept and sent again while
//! there is no network (in a remembered session also after a restart, in the
//! cache). The client chooses each message's id, so sending one twice is
//! harmless: the server answers 409 for the second. A group message refused
//! because the group's key changed is encrypted again with the new key.

use std::time::{Duration, Instant};

use ostrich_core::api::{ApiError, Message, NewMessage, ReplyPreview};
use ostrich_core::crypto::Decrypted;
use ostrich_core::group;
use ostrich_core::groups::Me as GroupMe;
use ostrich_core::show;

use super::App;
use crate::cache::CachedOutgoing;
use crate::{known, when};

/// How often what waits is tried again.
const RETRY: Duration = Duration::from_secs(15);
/// How often a group message is encrypted again before giving up (members
/// changing the key at the same moment).
const REENCRYPT_TRIES: u32 = 3;

pub struct Outgoing {
    pub message: Message,
    /// Ids of its encrypted files, already uploaded.
    pub attachments: Vec<String>,
    /// Groups: members it mentions.
    pub mentions: Vec<String>,
    /// A sealed letter sent as a surprise: when the server delivers it.
    pub deliver_at: Option<String>,
    /// "sending" (in flight or waiting for the network) or "failed".
    pub state: String,
    pub err: String,
    in_flight: bool,
    tried: Option<Instant>,
    reencrypted: u32,
}

impl Outgoing {
    pub fn from_cached(c: &CachedOutgoing) -> Outgoing {
        Outgoing {
            message: c.message.clone(),
            attachments: c.attachments.clone(),
            mentions: Vec::new(),
            deliver_at: c.message.deliver_at.clone(),
            state: if c.state == "failed" { "failed".into() } else { "sending".into() },
            err: c.err.clone(),
            in_flight: false,
            tried: None,
            reencrypted: 0,
        }
    }

    pub fn to_cached(&self) -> CachedOutgoing {
        CachedOutgoing {
            message: self.message.clone(),
            attachments: self.attachments.clone(),
            state: self.state.clone(),
            err: self.err.clone(),
        }
    }
}

impl App {
    /// A new message's place in the outbox.
    pub(super) fn new_outgoing(
        &self,
        chat_id: &str,
        id: String,
        content: String,
        reply_to: Option<ReplyPreview>,
        attachments: Vec<String>,
        mentions: Vec<String>,
    ) -> Outgoing {
        let chat = self.chat_by_id(chat_id);
        let own_id = chat.map_or(self.own_id(), |c| c.own_id(self.own_id())).to_owned();
        let username = self.user.as_ref().map(|u| u.account.username.clone()).unwrap_or_default();
        Outgoing {
            message: Message {
                id,
                chat_id: chat_id.to_owned(),
                sender_id: own_id,
                sender_username: username,
                content,
                created_at: when::now_rfc3339(),
                reply_to,
                ..Default::default()
            },
            attachments,
            mentions,
            deliver_at: None,
            state: "sending".into(),
            err: String::new(),
            in_flight: false,
            tried: None,
            reencrypted: 0,
        }
    }

    pub(super) fn queue_outgoing(&mut self, o: Outgoing) {
        let id = o.message.id.clone();
        self.outbox.push(o);
        self.attempt_send(&id);
    }

    fn find_outgoing(&mut self, id: &str) -> Option<&mut Outgoing> {
        self.outbox.iter_mut().find(|o| o.message.id == id)
    }

    pub(super) fn drop_outgoing(&mut self, id: &str) {
        self.outbox.retain(|o| o.message.id != id);
        if let Some(c) = &mut self.chat {
            c.drawn.clear();
        }
    }

    /// "sending" / "failed" for a message on its way, None for one the
    /// server has.
    pub(super) fn outgoing_state(&self, id: &str) -> Option<&str> {
        self.outbox.iter().find(|o| o.message.id == id).map(|o| o.state.as_str())
    }

    pub(super) fn outgoing_error(&self, id: &str) -> String {
        self.outbox
            .iter()
            .find(|o| o.message.id == id)
            .map(|o| o.err.clone())
            .unwrap_or_default()
    }

    pub(super) fn attempt_send(&mut self, id: &str) {
        let Some(o) = self.find_outgoing(id) else { return };
        if o.in_flight {
            return;
        }
        o.in_flight = true;
        o.state = "sending".into();
        o.err.clear();
        o.tried = Some(Instant::now());
        let chat_id = o.message.chat_id.clone();
        let new = NewMessage {
            id: o.message.id.clone(),
            content: o.message.content.clone(),
            reply_to: o.message.reply_to.as_ref().map(|r| r.id.clone()),
            attachments: o.attachments.clone(),
            mentions: o.mentions.clone(),
            deliver_at: o.deliver_at.clone(),
        };
        let id = id.to_owned();
        if let Some(c) = &mut self.chat {
            c.drawn.clear();
        }
        self.with_client(
            move |c| async move { c.send_message(&chat_id, &new).await },
            move |app, result| {
                let Some(o) = app.find_outgoing(&id) else { return };
                o.in_flight = false;
                match result {
                    Ok(sent) => {
                        app.drop_outgoing(&id);
                        if let Some(c) = &mut app.chat
                            && c.id == sent.chat_id
                        {
                            c.merge_messages(vec![sent]);
                        }
                    }
                    Err(ApiError::SessionExpired) => app.fail(&ApiError::SessionExpired),
                    Err(e) if is_group_key_error(&e) => app.reencrypt_outgoing(&id),
                    // Sent before; the answer got lost. The history has it.
                    Err(ApiError::Server { status: 409, .. }) => app.drop_outgoing(&id),
                    Err(ApiError::Server { message, .. }) => {
                        o.state = "failed".into();
                        o.err = message;
                        if let Some(c) = &mut app.chat {
                            c.drawn.clear();
                        }
                    }
                    // No network: it waits.
                    Err(_) => {}
                }
            },
        );
    }

    /// A refused group message, encrypted again with the group's new key
    /// (made first if someone left), then sent.
    fn reencrypt_outgoing(&mut self, id: &str) {
        let Some(user) = &self.user else { return };
        let (private_key, user_id) = (user.private_key.clone(), user.account.id.clone());
        let Some(o) = self.outbox.iter().find(|o| o.message.id == id) else {
            return;
        };
        let message = o.message.clone();
        let Some(plain) = self.plain_of(&message) else {
            return self.fail_outgoing(id, "this message can no longer be read here");
        };
        let o = self.find_outgoing(id).unwrap();
        if o.reencrypted >= REENCRYPT_TRIES {
            o.state = "failed".into();
            o.err = "the group's key keeps changing".into();
            return;
        }
        o.reencrypted += 1;
        o.in_flight = true;
        let mut keys = self.group_keys.get(&message.chat_id).cloned().unwrap_or_default();
        let mut known = self.known.clone();
        let id = id.to_owned();
        self.with_client(
            move |c| async move {
                let me = GroupMe {
                    id: &user_id,
                    private_key: &private_key,
                };
                let (chat, epoch) = c.key_to_send(me, &message.chat_id, &mut keys, &mut known).await?;
                let content = group::encrypt_group_message(&plain, &message.id, &user_id, &keys[&epoch], epoch, &message.chat_id);
                Ok::<_, ApiError>((chat, keys, known, content))
            },
            move |app, result| {
                if let Some(o) = app.find_outgoing(&id) {
                    o.in_flight = false;
                }
                match result {
                    Err(ApiError::SessionExpired) => app.fail(&ApiError::SessionExpired),
                    Err(e) => app.fail_outgoing(&id, &super::error_text(&e)),
                    Ok((chat, keys, known, content)) => {
                        app.group_keys.insert(chat.id.clone(), keys);
                        app.known = known;
                        known::save(app.own_id(), &app.known);
                        if let Some(c) = app.chats.iter_mut().find(|c| c.id == chat.id) {
                            *c = chat;
                        }
                        if let Some(o) = app.find_outgoing(&id) {
                            o.message.content = content;
                        }
                        app.attempt_send(&id);
                    }
                }
            },
        );
    }

    fn fail_outgoing(&mut self, id: &str, err: &str) {
        if let Some(o) = self.find_outgoing(id) {
            o.state = "failed".into();
            o.err = err.to_owned();
        }
        if let Some(c) = &mut self.chat {
            c.drawn.clear();
        }
    }

    /// What a message of one's own says, decrypted again.
    fn plain_of(&self, m: &Message) -> Option<String> {
        let me = self.me()?;
        let chat = self.chat_by_id(&m.chat_id)?;
        match show::decrypt(&me.in_chat(chat), chat, &m.id, &m.sender_id, &m.content) {
            Decrypted::Ok(plain) => Some(plain),
            _ => None,
        }
    }

    /// Sends again what is waiting (back online, and now and then).
    pub(super) fn flush_outbox(&mut self) {
        let due: Vec<String> = self
            .outbox
            .iter()
            .filter(|o| o.state == "sending" && !o.in_flight && o.tried.is_none_or(|t| t.elapsed() >= RETRY))
            .map(|o| o.message.id.clone())
            .collect();
        for id in due {
            self.attempt_send(&id);
        }
    }
}

/// The server refused a group message because its key changed, or someone
/// left and the next key is due.
fn is_group_key_error(e: &ApiError) -> bool {
    matches!(e, ApiError::Server { code, .. } if code == "group_key_changed" || code == "group_key_rotation_needed")
}
