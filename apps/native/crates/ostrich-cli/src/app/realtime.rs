//! The session's websocket: new messages and events of all chats, presence,
//! "typing…". It reconnects by itself; once connected again the chats and
//! the open chat's history are loaded again, so nothing is missed.

use std::time::Duration;

use ostrich_core::api::{ApiError, Chat, LastMessage, Message};
use ostrich_core::groups::Me as GroupMe;
use ostrich_core::groups::unwrap_keys;
use ostrich_core::realtime::{Connection, Event};
use tokio::sync::mpsc;

use super::{App, Conn, Msg, RealtimeMsg};
use crate::known;
use crate::text::sanitize;

/// What the main task asks of the connection.
pub enum Command {
    Join(String),
    Leave(String),
    Typing(String),
}

const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MOST: Duration = Duration::from_secs(30);

impl App {
    /// Opens the session's websocket, and opens it again whenever it drops.
    pub(super) fn connect(&mut self) {
        self.close_connection();
        let Some(user) = &self.user else { return };
        let client = user.client.clone();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        self.ws = Some(cmd_tx);
        self.conn = Conn::Connecting;
        let generation = self.conn_gen;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let send = |msg| tx.send(Msg::Realtime(generation, msg)).is_ok();
            let mut backoff = RETRY_FIRST;
            loop {
                let mut conn = match Connection::open(&client).await {
                    Ok(conn) => conn,
                    Err(ApiError::SessionExpired) => {
                        send(RealtimeMsg::Expired);
                        return;
                    }
                    Err(_) => {
                        if !send(RealtimeMsg::Offline) {
                            return;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(backoff) => {}
                            cmd = cmd_rx.recv() => if cmd.is_none() { return },
                        }
                        backoff = (backoff * 2).min(RETRY_MOST);
                        continue;
                    }
                };
                backoff = RETRY_FIRST;
                if !send(RealtimeMsg::Connected) {
                    conn.close().await;
                    return;
                }
                loop {
                    tokio::select! {
                        event = conn.next_event() => match event {
                            Some(event) => {
                                if !send(RealtimeMsg::Event(Box::new(event))) {
                                    conn.close().await;
                                    return;
                                }
                            }
                            None => break,
                        },
                        cmd = cmd_rx.recv() => {
                            let result = match cmd {
                                None => {
                                    conn.close().await;
                                    return;
                                }
                                Some(Command::Join(id)) => conn.join(&id).await,
                                Some(Command::Leave(id)) => conn.leave(&id).await,
                                Some(Command::Typing(id)) => conn.typing(&id).await,
                            };
                            if result.is_err() {
                                break;
                            }
                        }
                    }
                }
                if !send(RealtimeMsg::Offline) {
                    return;
                }
            }
        });
    }

    /// Closes the websocket; what its task still sends is ignored.
    pub(super) fn close_connection(&mut self) {
        self.conn_gen += 1;
        self.ws = None;
        self.conn = Conn::Offline;
    }

    /// Writes to the websocket if it is open.
    pub(super) fn ws_send(&self, cmd: Command) {
        if let Some(ws) = &self.ws {
            let _ = ws.send(cmd);
        }
    }

    pub(super) fn realtime(&mut self, msg: RealtimeMsg) {
        match msg {
            RealtimeMsg::Connected => {
                self.conn = Conn::Online;
                // The open chat again; its "joined" loads what was missed.
                if let Some(c) = &self.chat {
                    self.ws_send(Command::Join(c.id.clone()));
                }
                self.load_chats();
                self.flush_outbox();
            }
            RealtimeMsg::Offline => self.conn = Conn::Connecting,
            RealtimeMsg::Expired => self.sign_out("Your session has ended, please log in again"),
            RealtimeMsg::Event(event) => self.handle_event(*event),
        }
    }

    // --- the chats ---

    pub(super) fn load_chats(&mut self) {
        self.with_client(
            |c| async move { c.chats().await },
            |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(chats) => app.set_chats(chats),
            },
        );
    }

    /// The chats list, the cursor kept on the same chat.
    pub(super) fn set_chats(&mut self, chats: Vec<Chat>) {
        let selected = self.selected_chat_id();
        self.chats = chats;
        self.chats_loaded = true;
        for chat in &self.chats {
            if !chat.user_id.is_empty() {
                self.presence.insert(chat.user_id.clone(), (chat.online, chat.last_seen_at.clone()));
            }
        }
        self.check_peer_keys();
        self.select_chat(selected.as_deref());
        // The open chat may have been deleted elsewhere.
        if let Some(c) = &self.chat
            && self.chat_by_id(&c.id).is_none()
        {
            self.close_chat();
        }
        self.load_group_keys();
        self.load_members();
    }

    /// Fetches the keys of groups this device has no key for yet.
    pub(super) fn load_group_keys(&mut self) {
        let wanted: Vec<String> = self
            .chats
            .iter()
            .filter(|c| c.kind == "group")
            .filter(|c| !self.group_keys.get(&c.id).is_some_and(|k| k.contains_key(&c.key_epoch)))
            .filter(|c| !self.keys_loading.contains(&c.id))
            .map(|c| c.id.clone())
            .collect();
        for id in wanted {
            self.keys_loading.insert(id.clone());
            let chat_id = id.clone();
            self.with_client(
                move |c| async move { c.group_keys(&chat_id).await },
                move |app, result| {
                    app.keys_loading.remove(&id);
                    let Ok(wrapped) = result else { return };
                    let Some(u) = &app.user else { return };
                    let have = app.group_keys.get(&id).cloned().unwrap_or_default();
                    let me = GroupMe {
                        id: &u.account.id,
                        private_key: &u.private_key,
                    };
                    let got = unwrap_keys(&id, &wrapped, me, &mut app.known, |e| have.contains_key(&e));
                    if got.distrusted {
                        app.distrusted.insert(id.clone());
                    }
                    app.group_keys.entry(id.clone()).or_default().extend(got.keys);
                    if got.known_changed {
                        known::save(app.own_id(), &app.known);
                    }
                    if let Some(c) = &mut app.chat {
                        c.drawn.clear();
                    }
                },
            );
        }
    }

    // --- events ---

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Joined { chat_id } => {
                if self.chat.as_ref().is_some_and(|c| c.id == chat_id) {
                    self.load_history(&chat_id, None);
                }
            }
            Event::Message { message, .. } => self.message_arrived(*message),
            Event::MessageUpdated { message, .. } => self.message_updated(*message),
            Event::MessageDeleted { chat_id, message_id } => {
                if let Some(c) = &mut self.chat
                    && c.id == chat_id
                {
                    c.remove_message(&message_id);
                }
                let mut reload = false;
                if let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) {
                    // A deleted pinned message is unpinned.
                    if chat.pinned_message.as_ref().is_some_and(|p| p.id == message_id) {
                        chat.pinned_message = None;
                    }
                    // The preview may need the message before it.
                    reload = chat.last_message.as_ref().is_some_and(|l| l.id == message_id);
                }
                if reload {
                    self.load_chats();
                }
            }
            Event::Reactions {
                chat_id,
                message_id,
                reactions,
            } => {
                if let Some(c) = &mut self.chat
                    && c.id == chat_id
                {
                    c.set_reactions(&message_id, reactions);
                }
            }
            Event::Typing { chat_id, user_id } => self.typing(&chat_id, &user_id),
            Event::Read {
                chat_id,
                user_id,
                last_read_at,
            } => self.read_event(&chat_id, &user_id, last_read_at),
            Event::Presence {
                user_id,
                online,
                last_seen_at,
            } => {
                if !user_id.is_empty() {
                    self.presence.insert(user_id, (online, last_seen_at));
                }
            }
            Event::Profile { user_id, username, .. } => self.profile_changed(&user_id, username),
            Event::ChatDeleted { chat_id } => {
                self.chats.retain(|c| c.id != chat_id);
                if self.chat.as_ref().is_some_and(|c| c.id == chat_id) {
                    self.close_chat();
                    self.show_toast("This chat was deleted", true);
                }
            }
            Event::PinnedMessage { chat_id, message } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) {
                    chat.pinned_message = message;
                }
            }
            Event::ChatsChanged => self.load_chats(),
            Event::SettingsChanged { .. } => self.load_synced_look(),
            Event::Other { kind, .. } if kind == "recovery" => self.load_recovery(),
            Event::Other { kind, raw } if kind == "call_incoming" => {
                let chat_id = raw.pointer("/call/chatId").and_then(|v| v.as_str()).unwrap_or_default();
                if let Some(chat) = self.chat_by_id(chat_id) {
                    let name = sanitize(&self.chat_name(chat));
                    self.show_toast(format!("@{name} is calling: answer in the desktop, web or mobile app"), false);
                }
            }
            Event::Error { error } => self.show_toast(format!("Server: {error}"), true),
            _ => {}
        }
    }

    /// A new message: the list and the open chat.
    fn message_arrived(&mut self, message: Message) {
        let Some(i) = self.chats.iter().position(|c| c.id == message.chat_id) else {
            // A chat someone has just started.
            return self.load_chats();
        };
        let own = self.chats[i].own_id(self.own_id()) == message.sender_id;
        let viewing = self.viewing(&message.chat_id);
        if !own {
            self.stop_typing(&message.chat_id, &message.sender_id);
        }
        let mut chat = self.chats[i].clone();
        if chat.last_message.as_ref().is_none_or(|l| l.id != message.id) {
            chat.last_message = Some(LastMessage {
                id: message.id.clone(),
                sender_id: message.sender_id.clone(),
                sender_username: message.sender_username.clone(),
                kind: message.kind.clone(),
                content: message.content.clone(),
                created_at: message.created_at.clone(),
            });
            chat.updated_at = message.created_at.clone();
            if own || viewing {
                chat.unread_count = 0;
                chat.unread_mentions = 0;
            } else {
                chat.unread_count += 1;
                let mentioned = message.mentions.iter().any(|id| id == self.own_id());
                if mentioned {
                    chat.unread_mentions += 1;
                }
                if (!chat.muted || mentioned) && message.kind != "system" {
                    self.bell();
                }
            }
            self.move_to_top(chat);
        }
        if let Some(c) = &mut self.chat
            && c.id == message.chat_id
        {
            let id = message.id.clone();
            let chat_id = message.chat_id.clone();
            c.merge_messages(vec![message]);
            if viewing && !own {
                self.mark_read(&chat_id, &id);
            }
        }
    }

    /// The user looks at the chat now.
    pub(super) fn viewing(&self, chat_id: &str) -> bool {
        self.chat.as_ref().is_some_and(|c| c.id == chat_id) && self.showing_chat()
    }

    /// A chat with a new message goes first: first of the pinned chats if
    /// it is pinned, else right under them. The cursor stays on its chat.
    pub(super) fn move_to_top(&mut self, chat: Chat) {
        let selected = self.selected_chat_id();
        self.chats.retain(|c| c.id != chat.id);
        let at = if chat.pinned {
            0
        } else {
            self.chats.iter().take_while(|c| c.pinned).count()
        };
        self.chats.insert(at, chat);
        self.select_chat(selected.as_deref());
    }

    fn message_updated(&mut self, message: Message) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.id == message.chat_id)
            && let Some(last) = &mut chat.last_message
            && last.id == message.id
        {
            last.content = message.content.clone();
        }
        if let Some(c) = &mut self.chat
            && c.id == message.chat_id
        {
            c.replace_message(message);
        }
    }

    /// The other member read the chat (read receipts), or this user did on
    /// another device.
    fn read_event(&mut self, chat_id: &str, user_id: &str, last_read_at: Option<String>) {
        let own = self.own_id().to_owned();
        let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) else {
            return;
        };
        let Some(at) = last_read_at else { return };
        if user_id != chat.own_id(&own) {
            if later(Some(&at), chat.peer_last_read_at.as_deref()) {
                chat.peer_last_read_at = Some(at);
            }
            if let Some(c) = &mut self.chat
                && c.id == chat_id
            {
                c.drawn.clear();
            }
            return;
        }
        if chat.last_message.as_ref().is_none_or(|l| !later(Some(&l.created_at), Some(&at))) {
            chat.unread_count = 0;
            chat.unread_mentions = 0;
        }
    }

    /// A contact (or the user elsewhere) changed name or photo.
    fn profile_changed(&mut self, user_id: &str, username: String) {
        if user_id == self.own_id() {
            return self.with_client(
                |c| async move { c.me().await },
                |app, result| {
                    if let (Ok(account), Some(u)) = (result, &mut app.user) {
                        u.account = account;
                    }
                },
            );
        }
        for chat in self.chats.iter_mut().filter(|c| c.user_id == user_id) {
            chat.username = username.clone();
        }
        if let Some(c) = &mut self.chat {
            c.drawn.clear();
        }
    }

    /// Marks the chat read up to the message.
    pub(super) fn mark_read(&mut self, chat_id: &str, message_id: &str) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.id == chat_id) {
            chat.unread_count = 0;
            chat.unread_mentions = 0;
        }
        let (chat_id, message_id) = (chat_id.to_owned(), message_id.to_owned());
        self.with_client(move |c| async move { c.mark_read(&chat_id, &message_id).await }, |_, _| {});
    }
}

/// `a` is a later time than `b` (none is the earliest). Times from the
/// server compare as moments, whatever their form.
pub fn later(a: Option<&str>, b: Option<&str>) -> bool {
    let millis = |t: Option<&str>| t.and_then(ostrich_core::show::millis_of);
    match (millis(a), millis(b)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}
