//! Replying to, reacting to and forwarding messages.

use ostrich_core::api::{Chat, Reaction};
use ostrich_core::payload::Payload;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Account, Controller, error_text};
use crate::view;
use crate::{AppWindow, ChatChoice, Groups, Talk};
use std::sync::Arc;

impl Controller {
    pub(super) fn wire_talk(&self, w: &AppWindow) {
        let t = w.global::<Talk>();
        let c = self.clone();
        t.on_cancel_reply(move || c.cancel_reply());
        let c = self.clone();
        t.on_forward_to(move |id| c.forward_to(id.to_string()));
        let c = self.clone();
        t.on_filter_targets(move |words| c.filter_targets(&words));
        let c = self.clone();
        t.on_unpin(move || c.pin(None));
        let c = self.clone();
        t.on_mention(move |name| c.complete_mention(name.to_string()));
    }

    /// The ids of the group's members the text mentions (not this account),
    /// for the server to notify them.
    pub(super) fn mentions_in(&self, chat_id: &str, text: &str) -> Vec<String> {
        let names = ostrich_core::markup::mentioned_usernames(text);
        if names.is_empty() {
            return Vec::new();
        }
        let s = self.state.lock().unwrap();
        let me = s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default();
        s.signed
            .get(chat_id)
            .map(|g| {
                g.listed
                    .iter()
                    .filter(|m| m.user.id != me && names.contains(&m.user.username.to_lowercase()))
                    .map(|m| m.user.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The "@name" being typed at the end of the text, if any.
    fn mention_typed(text: &str) -> Option<&str> {
        let at = text.rfind('@')?;
        let before = text[..at].chars().next_back();
        let name = &text[at + 1..];
        let fits = before.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '@'))
            && name.len() <= 32
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        fits.then_some(name)
    }

    /// In a group, the members whose name starts with what follows a typed "@".
    pub(super) fn suggest_mentions(&self, text: &str) {
        let choices: Vec<slint::SharedString> = {
            let s = self.state.lock().unwrap();
            let me = s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default();
            match (s.open_chat(), Self::mention_typed(text)) {
                (Some(chat), Some(typed)) if chat.kind == "group" => {
                    let typed = typed.to_lowercase();
                    s.signed
                        .get(&chat.id)
                        .map(|g| {
                            g.listed
                                .iter()
                                .filter(|m| m.user.id != me && !m.user.username.is_empty())
                                .filter(|m| m.user.username.to_lowercase().starts_with(&typed))
                                .take(5)
                                .map(|m| m.user.username.clone().into())
                                .collect()
                        })
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            }
        };
        self.ui(move |w| w.global::<Talk>().set_mention_choices(ModelRc::new(VecModel::from(choices))));
    }

    fn complete_mention(&self, name: String) {
        let Some(w) = self.window.upgrade() else { return };
        let text = w.get_draft().to_string();
        let Some(typed) = Self::mention_typed(&text) else { return };
        let start = text.len() - typed.len();
        let done = format!("{}{name} ", &text[..start]);
        w.set_draft(done.clone().into());
        w.global::<Talk>().set_mention_choices(ModelRc::default());
        self.keep_draft(done);
    }

    /// The bar with the open chat's pinned message, and whether this account
    /// may pin (in groups only admins do).
    pub(super) fn render_pinned(&self) {
        let (id, text, can, room) = {
            let s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            let can = !chat.blocked && !chat.blocked_by_me && (!chat.keyed() || matches!(chat.role.as_str(), "owner" | "admin"));
            let room = chat.kind == "room";
            match &chat.pinned_message {
                Some(m) => (m.id.clone(), view::summary(&me, chat, m), can, room),
                None => (String::new(), String::new(), can, room),
            }
        };
        self.ui(move |w| {
            let t = w.global::<Talk>();
            t.set_room(room);
            t.set_pinned_id(id.into());
            t.set_pinned_text(text.into());
            t.set_can_pin(can);
        });
    }

    /// Pins a message of the open chat for its members, or unpins (`None`).
    pub(super) fn pin(&self, id: Option<String>) {
        let (Some(acc), Some(chat)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.set_pinned_message(&chat, id.as_deref()).await {
                Ok(message) => c.set_pinned(&chat, message),
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.set_status(t.into()));
                }
            }
        });
    }

    /// The pinned message of a chat changed (here or on the server).
    pub(super) fn set_pinned(&self, chat_id: &str, message: Option<ostrich_core::api::LastMessage>) {
        let open = {
            let mut s = self.state.lock().unwrap();
            if let Some(chat) = s.chats.iter_mut().find(|c| c.id == chat_id) {
                chat.pinned_message = message;
            }
            s.open.as_deref() == Some(chat_id)
        };
        if open {
            self.render_pinned();
        }
    }

    pub(super) fn reply_to(&self, id: &str) {
        let shown = {
            let mut s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            let me = me.in_chat(chat);
            let Some(m) = s.messages.iter().find(|m| m.id == id) else { return };
            let who = if m.sender_id == me.id {
                "yourself"
            } else if m.sender_username.is_empty() {
                &chat.username
            } else {
                &m.sender_username
            };
            let title = format!("Reply to {who}");
            let shown = view::quote_text(&me, chat, &m.id, &m.sender_id, &m.content);
            s.replying = Some(id.to_owned());
            (title, shown)
        };
        self.ui(move |w| {
            let talk = w.global::<Talk>();
            talk.set_replying_title(shown.0.into());
            talk.set_replying(shown.1.into());
        });
    }

    pub(super) fn cancel_reply(&self) {
        self.state.lock().unwrap().replying = None;
        self.ui(|w| w.global::<Talk>().set_replying("".into()));
    }

    /// Tapping one's own reaction takes it back; another emoji replaces it.
    pub(super) fn react(&self, id: &str, emoji: &str) {
        let Some(acc) = self.client() else { return };
        let (chat_id, before, next) = {
            let mut s = self.state.lock().unwrap();
            let Some(chat_id) = s.open.clone() else { return };
            // A persona in a room.
            let own = s.open_chat().map_or(acc.user_id.clone(), |c| c.own_id(&acc.user_id).to_owned());
            let Some(m) = s.messages.iter_mut().find(|m| m.id == id) else {
                return;
            };
            let before = m.reactions.clone();
            let mine = before.iter().find(|r| r.user_id == own).map(|r| r.emoji.clone());
            let next = (mine.as_deref() != Some(emoji)).then(|| emoji.to_owned());
            m.reactions.retain(|r| r.user_id != own);
            if let Some(e) = &next {
                m.reactions.push(Reaction {
                    emoji: e.clone(),
                    user_id: own.clone(),
                });
            }
            (chat_id, before, next)
        };
        self.render_messages(false);
        let c = self.clone();
        let id = id.to_owned();
        self.rt.spawn(async move {
            let result = acc.client.set_reaction(&chat_id, &id, next.as_deref()).await;
            let reactions = match result {
                Ok(r) => r,
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.set_status(t.into()));
                    before
                }
            };
            c.set_reactions(&chat_id, &id, reactions);
        });
    }

    /// The reactions of a message as the server has them now.
    pub(super) fn set_reactions(&self, chat_id: &str, id: &str, reactions: Vec<Reaction>) {
        {
            let mut s = self.state.lock().unwrap();
            if s.open.as_deref() != Some(chat_id) {
                return;
            }
            let Some(m) = s.messages.iter_mut().find(|m| m.id == id) else {
                return;
            };
            m.reactions = reactions;
        }
        self.render_messages(false);
    }

    /// Asks where to forward messages.
    pub(super) fn choose_forward(&self, ids: Vec<String>) {
        // Opened with the duress PIN, only the safe chats are offered.
        let filter = self.shown_filter();
        let targets = {
            let mut s = self.state.lock().unwrap();
            s.forwarding = ids;
            let Some(me) = s.me() else { return };
            // With what their avatars show (the chat list's items).
            let targets: Vec<(String, String, String, String, String)> = s
                .chats
                .iter()
                .filter(|c| c.kind != "room" && c.kind != "anon")
                .filter(|c| filter.as_ref().is_none_or(|f| f.shows(&c.id)))
                .map(|c| {
                    let item = view::chat_item(&me, c, None);
                    let icon = crate::icons::chat_icon(&c.kind);
                    (
                        c.id.clone(),
                        item.title.to_string(),
                        item.initial.to_string(),
                        icon.to_owned(),
                        item.avatar_id.to_string(),
                    )
                })
                .collect();
            targets
        };
        self.state.lock().unwrap().forward_targets = targets.clone();
        self.ui(move |w| {
            let rows: Vec<ChatChoice> = targets
                .into_iter()
                .map(|(id, title, initial, icon, avatar_id)| ChatChoice {
                    id: id.into(),
                    title: title.into(),
                    picked: false,
                    initial: initial.into(),
                    icon: icon.into(),
                    avatar_id: avatar_id.into(),
                })
                .collect();
            let t = w.global::<Talk>();
            t.set_targets(ModelRc::new(VecModel::from(rows)));
            t.set_target_search("".into());
            w.global::<Groups>().set_overlay("forward".into());
        });
    }

    /// The chats to forward to whose names hold the words searched.
    fn filter_targets(&self, words: &str) {
        let words = words.trim().to_lowercase();
        let rows: Vec<ChatChoice> = self
            .state
            .lock()
            .unwrap()
            .forward_targets
            .iter()
            .filter(|(_, title, ..)| words.is_empty() || title.to_lowercase().contains(&words))
            .map(|(id, title, initial, icon, avatar_id)| ChatChoice {
                id: id.into(),
                title: title.into(),
                picked: false,
                initial: initial.into(),
                icon: icon.into(),
                avatar_id: avatar_id.into(),
            })
            .collect();
        self.ui(move |w| w.global::<Talk>().set_targets(ModelRc::new(VecModel::from(rows))));
    }

    /// Sends the message again to another chat: its text and files (copied
    /// on the server, same keys), saying whom it comes from.
    fn forward_to(&self, target_id: String) {
        self.ui(|w| w.global::<Groups>().set_overlay("".into()));
        let Some(acc) = self.client() else { return };
        let Some(username) = self.window.upgrade().map(|w| w.get_username().to_string()) else {
            return;
        };
        let (list, target): (Vec<(Payload, String)>, Chat) = {
            let mut s = self.state.lock().unwrap();
            let ids = std::mem::take(&mut s.forwarding);
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            let Some(target) = s.chats.iter().find(|c| c.id == target_id).cloned() else {
                return;
            };
            let me_in = me.in_chat(chat);
            // In the chat's order, whatever order they were chosen in.
            let list = s
                .messages
                .iter()
                .filter(|m| ids.contains(&m.id))
                .filter_map(|m| {
                    let p = view::payload_of(&me, chat, m)?;
                    let from = if !p.forwarded_from.is_empty() {
                        p.forwarded_from.clone()
                    } else if m.sender_id == me_in.id {
                        username.clone()
                    } else if chat.kind == "direct" {
                        chat.username.clone()
                    } else {
                        m.sender_username.clone()
                    };
                    Some((p, from))
                })
                .collect();
            (list, target)
        };
        if list.iter().any(|(p, _)| p.sealed.is_some()) {
            return self.ui(|w| w.set_status("A sealed letter can be forwarded once it opens".into()));
        }
        let c = self.clone();
        self.rt.spawn(async move {
            for (payload, from) in list {
                if !c.forward_one(&acc, &target, payload, from).await {
                    return;
                }
            }
            let title = target.username.clone();
            let line = if title.is_empty() {
                "Forwarded".to_owned()
            } else {
                format!("Forwarded to @{title}")
            };
            c.ui(move |w| w.set_status(line.into()));
        });
    }

    /// Sends one message again; false (and says why) if its files fail.
    async fn forward_one(&self, acc: &Arc<Account>, target: &Chat, payload: Payload, from: String) -> bool {
        let c = self;
        {
            let mut attachments = Vec::with_capacity(payload.attachments.len());
            for a in &payload.attachments {
                match acc.client.copy_attachment(&a.id).await {
                    Ok(id) => attachments.push(ostrich_core::payload::Attachment { id, ..a.clone() }),
                    Err(e) => {
                        let t = format!("Failed to forward the files: {}", error_text(&e));
                        c.ui(move |w| w.set_status(t.into()));
                        return false;
                    }
                }
            }
            // The preview's picture too; without it if that fails.
            let mut link = payload.link.clone();
            if let Some(l) = &mut link
                && let Some(image) = l.image.take()
                && let Ok(id) = acc.client.copy_attachment(&image.id).await
            {
                l.image = Some(ostrich_core::payload::Attachment { id, ..image });
            }
            c.send_payload(
                acc.clone(),
                target.clone(),
                Payload {
                    text: payload.text,
                    forwarded_from: from,
                    attachments,
                    link,
                    ..Default::default()
                },
                None,
            );
            true
        }
    }
}
