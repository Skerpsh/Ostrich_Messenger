//! The open chat: its history (older pages while scrolling up), writing,
//! replies, edits, reactions, deleting, forwarding, search in the chat; and
//! drawing it: the header, the messages one after another (who and when on
//! a line, then what they wrote), what is going on, the line to write in.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{ApiError, Chat, Message, REACTIONS, Reaction, ReplyPreview};
use ostrich_core::groups::GroupMember;
use ostrich_core::payload::{self, Attachment, Payload};
use ostrich_core::{crypto, markup, show};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};

use super::frame::{Para, center, row, style};
use super::realtime::{Command, later};
use super::{App, Conn, Pane, Zone};
use crate::input::Input;
use crate::text::{clip, one_line, sanitize, width, wrap};
use crate::when;

const MAX_MESSAGE: usize = 4096;
const COMPOSER_LINES: usize = 6;
/// Lines scrolled per wheel step.
const WHEEL_LINES: usize = 3;
/// "typing…" is sent at most this often.
const TYPING_EVERY: Duration = Duration::from_secs(3);
/// Messages of one sender closer than this go under one name.
const GROUP_GAP_MINUTES: i64 = 5;

pub struct ChatState {
    pub id: String,
    pub messages: Vec<Message>,
    pub loaded: bool,
    /// Older history to load (scrolling up).
    pub has_more: bool,
    loading_older: bool,
    first_load: bool,
    /// Where the unread messages started when the chat was opened.
    unread_after: Option<String>,
    pub composer: Input,
    pub reply_to: Option<Message>,
    pub editing: Option<Message>,
    sending: bool,
    /// The message chosen with the keyboard (↑ in an empty composer).
    pub selected: Option<String>,
    /// Lines scrolled up from the newest.
    scroll: usize,
    pub searching: bool,
    search: Input,
    match_index: usize,
    /// Marked for a moment after jumping to it.
    pub highlight: Option<(String, Instant)>,
    pub(super) err: String,
    last_typing: Option<Instant>,
    /// Files to go with the next message; the path being typed for one.
    pub(super) picked: Vec<super::files::Picked>,
    /// The next message goes sealed until then (and as a surprise).
    pub(super) seal: Option<(std::time::SystemTime, bool)>,
    pub(super) attaching: bool,
    pub(super) attach: Input,
    pub(super) uploading: bool,
    /// The group's members (mentions).
    pub(super) members: Vec<GroupMember>,
    /// Drawn messages, by everything that changes them.
    pub drawn: HashMap<String, Vec<Line<'static>>>,
}

impl ChatState {
    fn new(id: &str) -> ChatState {
        ChatState {
            id: id.to_owned(),
            messages: Vec::new(),
            loaded: false,
            has_more: false,
            loading_older: false,
            first_load: true,
            unread_after: None,
            composer: Input::new("Message", MAX_MESSAGE).multiline(),
            reply_to: None,
            editing: None,
            sending: false,
            selected: None,
            scroll: 0,
            searching: false,
            search: Input::new("Search messages", 100),
            match_index: 0,
            highlight: None,
            err: String::new(),
            last_typing: None,
            picked: Vec::new(),
            seal: None,
            attaching: false,
            attach: Input::new("Path of a file (or drop it here), Enter to add", 4096),
            uploading: false,
            members: Vec::new(),
            drawn: HashMap::new(),
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.messages.iter().position(|m| m.id == id)
    }

    /// Adds messages (or newer versions of them), oldest first.
    pub fn merge_messages(&mut self, messages: Vec<Message>) {
        for m in messages {
            match self.index_of(&m.id) {
                Some(i) => self.messages[i] = m,
                None => self.messages.push(m),
            }
        }
        sort_messages(&mut self.messages);
    }

    /// Merges a fresh page of the newest history: messages within its time
    /// span that are not in it were deleted meanwhile. `complete`: the page
    /// reaches back to the start.
    fn reconcile(&mut self, page: Vec<Message>, complete: bool) {
        if page.is_empty() {
            if complete {
                self.messages.clear();
                self.selected = None;
            }
            return;
        }
        let from = page[0].created_at.clone();
        let to = page[page.len() - 1].created_at.clone();
        self.messages.retain(|m| {
            page.iter().any(|p| p.id == m.id)
                || (!complete && later(Some(&from), Some(&m.created_at)))
                || later(Some(&m.created_at), Some(&to))
        });
        self.merge_messages(page);
    }

    pub fn remove_message(&mut self, id: &str) {
        let Some(i) = self.index_of(id) else { return };
        self.messages.remove(i);
        if self.editing.as_ref().is_some_and(|m| m.id == id) {
            self.editing = None;
            self.composer.clear();
        }
        if self.reply_to.as_ref().is_some_and(|m| m.id == id) {
            self.reply_to = None;
        }
        // The choice moves to the message before.
        if self.selected.as_deref() == Some(id) {
            self.selected = self.messages.get(i.saturating_sub(1)).map(|m| m.id.clone());
        }
    }

    pub fn replace_message(&mut self, m: Message) {
        if let Some(i) = self.index_of(&m.id) {
            self.messages[i] = m;
        }
    }

    pub fn set_reactions(&mut self, id: &str, reactions: Vec<Reaction>) {
        if let Some(i) = self.index_of(id) {
            self.messages[i].reactions = reactions;
        }
    }
}

fn sort_messages(list: &mut [Message]) {
    list.sort_by(|a, b| {
        let (x, y) = (show::millis_of(&a.created_at), show::millis_of(&b.created_at));
        match (x, y) {
            (Some(x), Some(y)) if x != y => x.cmp(&y),
            _ => a.id.cmp(&b.id),
        }
    });
}

/// A drawn line of the messages and what it shows: a message (by its
/// place in `shown_messages`), and whether it is a reply's quote.
struct ChatLine {
    line: Line<'static>,
    message: Option<usize>,
    quote: bool,
}

impl App {
    // --- opening and loading ---

    pub(super) fn open_chat(&mut self, chat: &Chat) {
        let same = self.chat.as_ref().is_some_and(|c| c.id == chat.id);
        if !same {
            if let Some(c) = &self.chat {
                self.ws_send(Command::Leave(c.id.clone()));
            }
            self.save_draft();
            self.snapshot_cache_now();
            let mut c = ChatState::new(&chat.id);
            // The saved history shows until the server answers.
            if let Some(cached) = self.cached_messages(&chat.id)
                && !cached.is_empty()
            {
                c.messages = cached;
                c.loaded = true;
            }
            if let Some(d) = self.drafts.get(&chat.id) {
                c.composer.set(d);
            }
            self.chat = Some(c);
            self.ws_send(Command::Join(chat.id.clone()));
        }
        self.settings = None;
        self.focus = Pane::Chat;
        self.select_chat(Some(&chat.id));
        self.load_history(&chat.id, None);
        self.load_members();
        if chat.kind == "group" {
            self.load_group_keys();
        }
    }

    /// Keeps the open chat's unsent text for when it is opened again.
    fn save_draft(&mut self) {
        let Some(c) = &self.chat else { return };
        if c.editing.is_some() {
            return;
        }
        let text = c.composer.value();
        if text.trim().is_empty() {
            self.drafts.remove(&c.id);
        } else {
            self.drafts.insert(c.id.clone(), text);
        }
    }

    pub(super) fn close_chat(&mut self) {
        self.save_draft();
        self.snapshot_cache_now();
        if let Some(c) = self.chat.take() {
            self.ws_send(Command::Leave(c.id));
        }
        self.focus = Pane::List;
    }

    /// The newest messages, or those before `before`.
    pub(super) fn load_history(&mut self, chat_id: &str, before: Option<&str>) {
        if before.is_some()
            && let Some(c) = &mut self.chat
        {
            c.loading_older = true;
        }
        let (id, before) = (chat_id.to_owned(), before.map(str::to_owned));
        let older = before.is_some();
        self.with_client(move |c| async move { c.messages(&id, before.as_deref()).await }, {
            let chat_id = chat_id.to_owned();
            move |app, result| app.history_loaded(&chat_id, older, result)
        });
    }

    fn history_loaded(&mut self, chat_id: &str, older: bool, result: Result<ostrich_core::api::MessagesPage, ApiError>) {
        let viewing = self.viewing(chat_id);
        let Some(c) = &mut self.chat else { return };
        if c.id != chat_id {
            return;
        }
        if older {
            c.loading_older = false;
        }
        let page = match result {
            Ok(page) => page,
            Err(e) => {
                c.loaded = true;
                return self.fail(&e);
            }
        };
        if older {
            c.merge_messages(page.messages);
            c.has_more = page.has_more;
            return;
        }
        let newest = page.messages.last().cloned();
        c.reconcile(page.messages, !page.has_more);
        c.loaded = true;
        if c.first_load {
            c.first_load = false;
            c.unread_after = page.last_read_at.clone();
            c.has_more = page.has_more;
        }
        if let Some(chat) = self.chats.iter_mut().find(|ch| ch.id == chat_id)
            && later(page.peer_last_read_at.as_deref(), chat.peer_last_read_at.as_deref())
        {
            chat.peer_last_read_at = page.peer_last_read_at.clone();
        }
        // What came while away is read now.
        let own = self
            .chat_by_id(chat_id)
            .map_or(self.own_id().to_owned(), |ch| ch.own_id(self.own_id()).to_owned());
        if let Some(newest) = newest
            && viewing
            && newest.sender_id != own
            && later(Some(&newest.created_at), page.last_read_at.as_deref())
        {
            self.mark_read(chat_id, &newest.id);
        }
    }

    /// The open group's members, for mentions.
    pub(super) fn load_members(&mut self) {
        let Some(c) = &self.chat else { return };
        if self.chat_by_id(&c.id).is_none_or(|chat| chat.kind != "group") {
            return;
        }
        let id = c.id.clone();
        self.check_group(&id);
    }

    /// Older history once scrolled to the top.
    fn maybe_load_older(&mut self, at_top: bool) {
        let Some(c) = &self.chat else { return };
        if !c.has_more || c.loading_older || c.messages.is_empty() || !at_top {
            return;
        }
        let (id, first) = (c.id.clone(), c.messages[0].id.clone());
        self.load_history(&id, Some(&first));
    }

    /// The open chat's history with one's own messages still on their way.
    pub(super) fn shown_messages(&self) -> Vec<Message> {
        let Some(c) = &self.chat else { return Vec::new() };
        let pending: Vec<Message> = self
            .outbox
            .iter()
            .filter(|o| o.message.chat_id == c.id && c.index_of(&o.message.id).is_none())
            .map(|o| o.message.clone())
            .collect();
        if pending.is_empty() {
            return c.messages.clone();
        }
        let mut all = c.messages.clone();
        all.extend(pending);
        sort_messages(&mut all);
        all
    }

    fn open_chat_value(&self) -> Option<Chat> {
        self.chat.as_ref().and_then(|c| self.chat_by_id(&c.id).cloned())
    }

    // --- keys ---

    pub(super) fn chat_key(&mut self, key: KeyEvent) {
        let Some(chat) = self.open_chat_value() else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let c = self.chat.as_mut().unwrap();
        if c.searching {
            return self.chat_search_key(key);
        }
        if c.selected.is_some() {
            return self.selecting_key(key, &chat);
        }
        if c.attaching {
            return self.attach_key(key);
        }
        let page = self.chat_area_height().saturating_sub(2).max(1);
        let c = self.chat.as_mut().unwrap();
        match key.code {
            KeyCode::Esc => {
                if c.reply_to.is_some() {
                    c.reply_to = None;
                } else if c.editing.is_some() {
                    self.cancel_edit();
                } else if !c.err.is_empty() {
                    c.err.clear();
                } else {
                    self.focus = Pane::List;
                    if !self.wide() {
                        self.close_chat();
                    }
                }
            }
            KeyCode::Tab => {
                // Groups: completes the @mention being typed.
                if let Some(name) = self.mention_suggestions(&chat).into_iter().next() {
                    let c = self.chat.as_mut().unwrap();
                    let value = c.composer.value();
                    let at = value.rfind('@').unwrap_or(value.len());
                    c.composer.set(&format!("{}@{name} ", &value[..at]));
                } else if self.wide() {
                    self.focus = Pane::List;
                }
            }
            KeyCode::Enter if !key.modifiers.contains(KeyModifiers::ALT) => self.send_composer(&chat),
            KeyCode::Up if c.composer.is_empty() => {
                if let Some(last) = self.shown_messages().last() {
                    let id = last.id.clone();
                    self.chat.as_mut().unwrap().selected = Some(id.clone());
                    self.scroll_to_message(&id);
                }
            }
            KeyCode::PageUp => {
                c.scroll += page;
                self.clamp_scroll();
                let at_top = self.at_top();
                self.maybe_load_older(at_top);
            }
            KeyCode::PageDown => c.scroll = c.scroll.saturating_sub(page),
            KeyCode::Char('f') if ctrl => self.open_chat_search(),
            KeyCode::Char('k' | 'g') if ctrl && chat.kind == "group" => self.open_group_info(&chat),
            KeyCode::Char('k' | 'g') if ctrl => self.open_safety(&chat),
            KeyCode::Char('o') if ctrl => self.open_chat_menu(&chat, true),
            KeyCode::Char('a') if ctrl && !chat.blocked => self.start_attaching(),
            KeyCode::Char('x') if ctrl => self.unpick(None),
            _ => {
                let before = c.composer.value();
                c.composer.key(&key);
                let value = c.composer.value();
                // "typing…" for the others, every few seconds at most.
                if value != before
                    && !value.trim().is_empty()
                    && c.editing.is_none()
                    && c.last_typing.is_none_or(|t| t.elapsed() > TYPING_EVERY)
                {
                    c.last_typing = Some(Instant::now());
                    let id = c.id.clone();
                    self.ws_send(Command::Typing(id));
                }
            }
        }
    }

    fn selecting_key(&mut self, key: KeyEvent, chat: &Chat) {
        let shown = self.shown_messages();
        let c = self.chat.as_mut().unwrap();
        let Some(index) = shown.iter().position(|m| Some(&m.id) == c.selected.as_ref()) else {
            return self.reset_selection();
        };
        let message = shown[index].clone();
        let own = message.sender_id == chat.own_id(self.own_id());
        let system = message.kind == "system";
        // A message on its way has only its menu.
        let pending = self.outgoing_state(&message.id).is_some();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                let to = index.saturating_sub(1);
                let id = shown[to].id.clone();
                self.chat.as_mut().unwrap().selected = Some(id.clone());
                self.scroll_to_message(&id);
                if to == 0 {
                    self.maybe_load_older(true);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => match shown.get(index + 1) {
                Some(next) => {
                    let id = next.id.clone();
                    self.chat.as_mut().unwrap().selected = Some(id.clone());
                    self.scroll_to_message(&id);
                }
                None => self.reset_selection(),
            },
            KeyCode::Esc | KeyCode::Char('i') => self.reset_selection(),
            _ if system => {}
            KeyCode::Enter | KeyCode::Char(' ' | 'm') => {
                let menu = self.message_menu(chat, &message);
                self.open_menu(menu);
            }
            _ if pending => {
                if matches!(key.code, KeyCode::Char('r' | 'e' | 'd' | '1'..='8')) {
                    let menu = self.message_menu(chat, &message);
                    self.open_menu(menu);
                }
            }
            KeyCode::Char('r') => self.start_reply(&message),
            KeyCode::Char('e') if own => self.start_edit(chat, &message),
            KeyCode::Char('d') if own || chat.role == "admin" => {
                let mut menu = self.message_menu(chat, &message);
                menu.focus_label("Delete");
                self.open_menu(menu);
            }
            KeyCode::Char('c') => self.copy_message(chat, &message),
            KeyCode::Char(n @ '1'..='8') => self.react(&message, REACTIONS[n as usize - '1' as usize]),
            KeyCode::PageUp => {
                let page = self.chat_area_height().saturating_sub(2).max(1);
                self.chat.as_mut().unwrap().scroll += page;
                self.clamp_scroll();
                let at_top = self.at_top();
                self.maybe_load_older(at_top);
            }
            KeyCode::PageDown => {
                let page = self.chat_area_height().saturating_sub(2).max(1);
                let c = self.chat.as_mut().unwrap();
                c.scroll = c.scroll.saturating_sub(page);
            }
            _ => {}
        }
    }

    pub(super) fn reset_selection(&mut self) {
        if let Some(c) = &mut self.chat {
            c.selected = None;
            c.scroll = 0;
        }
    }

    // --- search in the chat ---

    pub(super) fn open_chat_search(&mut self) {
        let Some(c) = &mut self.chat else { return };
        self.focus = Pane::Chat;
        c.searching = true;
        c.search.clear();
        c.match_index = 0;
        c.selected = None;
    }

    fn close_chat_search(&mut self) {
        if let Some(c) = &mut self.chat {
            c.searching = false;
            c.highlight = None;
        }
    }

    /// Loaded messages with the search text, newest first.
    fn matches(&self) -> Vec<String> {
        let Some(c) = &self.chat else { return Vec::new() };
        let query = c.search.value().trim().to_lowercase();
        let (Some(me), Some(chat)) = (self.me(), self.chat_by_id(&c.id)) else {
            return Vec::new();
        };
        if query.is_empty() {
            return Vec::new();
        }
        self.shown_messages()
            .iter()
            .rev()
            .filter(|m| m.kind != "system")
            .filter(|m| {
                show::payload_of(&me, chat, m).is_some_and(|p| {
                    let text = if p.text.trim().is_empty() {
                        show::attachments_label(&p.attachments)
                    } else {
                        p.text
                    };
                    text.to_lowercase().contains(&query)
                })
            })
            .map(|m| m.id.clone())
            .collect()
    }

    fn chat_search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let index = self.chat.as_ref().map_or(0, |c| c.match_index);
        match key.code {
            KeyCode::Esc => self.close_chat_search(),
            KeyCode::Enter | KeyCode::Up => self.go_to_match(index + 1),
            KeyCode::Down => self.go_to_match(index.saturating_sub(1)),
            KeyCode::Char('l') if ctrl => self.maybe_load_older(true),
            _ => {
                let c = self.chat.as_mut().unwrap();
                let before = c.search.value();
                c.search.key(&key);
                if c.search.value() != before {
                    self.go_to_match(0);
                }
            }
        }
    }

    /// Shows the n-th match (0: the newest); past the oldest loaded one,
    /// older history is loaded.
    fn go_to_match(&mut self, n: usize) {
        let matches = self.matches();
        let Some(c) = &mut self.chat else { return };
        if matches.is_empty() {
            c.highlight = None;
            return;
        }
        let mut n = n;
        if n >= matches.len() {
            n = matches.len() - 1;
            if c.has_more && !c.loading_older {
                self.maybe_load_older(true);
                self.show_toast("Loading older messages…", false);
            }
        }
        let c = self.chat.as_mut().unwrap();
        c.match_index = n;
        // Kept while searching (the tick leaves it alone).
        c.highlight = Some((matches[n].clone(), Instant::now() + Duration::from_secs(3600)));
        let id = matches[n].clone();
        self.scroll_to_message(&id);
    }

    // --- writing ---

    fn send_composer(&mut self, chat: &Chat) {
        let Some(c) = &mut self.chat else { return };
        let text = c.composer.value().trim().to_owned();
        let with_files = !c.picked.is_empty() && c.editing.is_none();
        if text.is_empty() && !with_files || c.sending || c.uploading {
            return;
        }
        let key_ready = !chat.keyed() || self.group_keys.get(&chat.id).is_some_and(|k| k.contains_key(&chat.key_epoch));
        let err = if !key_ready {
            Some("The group's key has not reached this device yet".to_owned())
        } else if chat.blocked {
            Some(format!("You can't message @{}", chat.username))
        } else if chat.kind == "direct" && self.key_changed.contains(&chat.user_id) {
            Some(format!(
                "The security key of @{} has changed: compare the safety code first (Ctrl+K)",
                chat.username
            ))
        } else if chat.kind == "direct" && chat.public_key.is_empty() {
            Some(format!("@{} has not set up end-to-end encryption yet", chat.username))
        } else {
            None
        };
        if let Some(err) = err {
            if !key_ready {
                self.load_group_keys();
            }
            self.chat.as_mut().unwrap().err = err;
            return;
        }
        if self.chat.as_ref().unwrap().editing.is_some() {
            return self.send_edit(chat, text);
        }
        // Files are encrypted and uploaded first (that needs the network).
        if with_files {
            return self.upload_and_send(chat, text);
        }
        self.queue_text(chat, &text, Vec::new(), true);
    }

    /// Encrypts a new message and puts it into the outbox (shown at once,
    /// sent in the background, again later if offline); `sent` clears the
    /// composer.
    pub(super) fn queue_text(&mut self, chat: &Chat, text: &str, attachments: Vec<Attachment>, sent: bool) {
        let reply = self
            .chat
            .as_ref()
            .and_then(|c| c.reply_to.clone())
            .map(|m| self.reply_preview(chat, &m));
        let id = crypto::new_message_id();
        let ids: Vec<String> = attachments.iter().map(|a| a.id.clone()).collect();
        let inner = Payload {
            text: text.to_owned(),
            attachments,
            ..Default::default()
        };
        // Sealed: the payload goes time-locked inside the one sent.
        let seal = self.chat.as_ref().filter(|c| c.id == chat.id).and_then(|c| c.seal);
        let (inner, deliver_at) = match seal {
            None => (inner, None),
            Some((at, surprise)) => match ostrich_core::sealed::seal_payload(&inner, at, surprise) {
                Ok(sealed) => sealed,
                Err(e) => {
                    if let Some(c) = &mut self.chat {
                        c.err = format!("Not sealed: {e}");
                    }
                    return;
                }
            },
        };
        let plain = payload::encode_payload(&inner);
        let content = match self.me().map(|me| show::encrypt_for(&me, chat, &id, &plain)) {
            Some(Ok(c)) => c,
            Some(Err(e)) => {
                if let Some(c) = &mut self.chat {
                    c.err = e;
                }
                return;
            }
            None => return,
        };
        let mentions = self.mentions_in(chat, text);
        let mut o = self.new_outgoing(&chat.id, id, content, reply, ids, mentions);
        o.message.deliver_at = deliver_at.clone();
        o.deliver_at = deliver_at;
        self.queue_outgoing(o);
        let Some(c) = &mut self.chat else { return };
        if seal.is_some() && c.id == chat.id {
            c.seal = None;
        }
        c.err.clear();
        c.reply_to = None;
        // One's own message ends the unread part.
        c.unread_after = None;
        c.scroll = 0;
        if sent {
            c.composer.clear();
            self.drafts.remove(&chat.id);
        }
    }

    /// The quote of a reply, as the server sends it.
    fn reply_preview(&self, chat: &Chat, m: &Message) -> ReplyPreview {
        let own = m.sender_id == chat.own_id(self.own_id());
        ReplyPreview {
            id: m.id.clone(),
            sender_id: m.sender_id.clone(),
            sender_username: if own {
                self.user.as_ref().map(|u| u.account.username.clone()).unwrap_or_default()
            } else if chat.keyed() {
                m.sender_username.clone()
            } else {
                chat.username.clone()
            },
            content: m.content.clone(),
        }
    }

    /// In a group, the members whose username starts with the "@…" at the
    /// end of the message being written.
    fn mention_suggestions(&self, chat: &Chat) -> Vec<String> {
        let Some(c) = &self.chat else { return Vec::new() };
        if chat.kind != "group" || c.editing.is_some() {
            return Vec::new();
        }
        let value = c.composer.value();
        let Some(at) = value.rfind('@') else { return Vec::new() };
        let before_ok = value[..at]
            .chars()
            .last()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '@'));
        let prefix = value[at + 1..].to_lowercase();
        let name_ok = prefix.len() <= 32 && prefix.chars().all(|ch| ch.is_ascii_alphanumeric() || "_.-".contains(ch));
        if !before_ok || !name_ok {
            return Vec::new();
        }
        let own = self.own_id();
        c.members
            .iter()
            .filter(|m| m.user.id != own && m.user.username.to_lowercase().starts_with(&prefix))
            .map(|m| m.user.username.clone())
            .take(5)
            .collect()
    }

    /// The group's members the text mentions.
    fn mentions_in(&self, chat: &Chat, text: &str) -> Vec<String> {
        let Some(c) = &self.chat else { return Vec::new() };
        if chat.kind != "group" {
            return Vec::new();
        }
        let named = markup::mentioned_usernames(text);
        let own = self.own_id();
        c.members
            .iter()
            .filter(|m| m.user.id != own && named.contains(&m.user.username.to_lowercase()))
            .map(|m| m.user.id.clone())
            .collect()
    }

    /// The new text of one's own message; its files and the rest stay.
    fn send_edit(&mut self, chat: &Chat, text: String) {
        let editing = self.chat.as_ref().unwrap().editing.clone().unwrap();
        let Some(me) = self.me() else { return };
        let Some(mut p) = show::payload_of(&me, chat, &editing) else {
            return;
        };
        p.text = text;
        let content = match show::encrypt_for(&me, chat, &editing.id, &payload::encode_payload(&p)) {
            Ok(c) => c,
            Err(e) => {
                self.chat.as_mut().unwrap().err = e;
                return;
            }
        };
        let draft = self.drafts.get(&chat.id).cloned().unwrap_or_default();
        let c = self.chat.as_mut().unwrap();
        c.err.clear();
        c.editing = None;
        c.sending = true;
        // The draft comes back after editing.
        c.composer.set(&draft);
        let (chat_id, id) = (chat.id.clone(), editing.id.clone());
        self.with_client(
            move |c| async move { c.edit_message(&chat_id, &id, &content).await },
            |app, result| {
                let Some(c) = &mut app.chat else { return };
                c.sending = false;
                match result {
                    Ok(m) => c.merge_messages(vec![m]),
                    Err(ApiError::SessionExpired) => app.fail(&ApiError::SessionExpired),
                    Err(e) => c.err = super::error_text(&e),
                }
            },
        );
    }

    pub(super) fn start_reply(&mut self, message: &Message) {
        let Some(c) = &mut self.chat else { return };
        c.selected = None;
        c.editing = None;
        c.reply_to = Some(message.clone());
        c.scroll = 0;
        self.focus = Pane::Chat;
    }

    pub(super) fn start_edit(&mut self, chat: &Chat, message: &Message) {
        let Some(me) = self.me() else { return };
        let Some(p) = show::payload_of(&me, chat, message) else { return };
        if p.sealed.is_some() {
            return self.show_toast("A sealed letter cannot be edited", true);
        }
        self.save_draft();
        let Some(c) = &mut self.chat else { return };
        c.selected = None;
        c.reply_to = None;
        c.editing = Some(message.clone());
        c.composer.set(&p.text);
        c.scroll = 0;
        self.focus = Pane::Chat;
    }

    fn cancel_edit(&mut self) {
        let Some(c) = &mut self.chat else { return };
        c.editing = None;
        let draft = self.drafts.get(&c.id).cloned().unwrap_or_default();
        c.composer.set(&draft);
    }

    pub(super) fn copy_message(&mut self, chat: &Chat, message: &Message) {
        let text = self
            .me()
            .and_then(|me| show::payload_of(&me, chat, message))
            .map(|p| p.text)
            .unwrap_or_default();
        if self.copy_text(&text) {
            self.show_toast("Copied", false);
        } else {
            self.show_toast("Couldn't copy", true);
        }
    }

    /// The same emoji again takes the reaction back.
    pub(super) fn react(&mut self, message: &Message, emoji: &str) {
        let Some(chat_id) = self.chat.as_ref().map(|c| c.id.clone()) else {
            return;
        };
        let own = self
            .chat_by_id(&chat_id)
            .map_or(self.own_id(), |ch| ch.own_id(self.own_id()))
            .to_owned();
        let c = self.chat.as_mut().unwrap();
        let mut next = Some(emoji.to_owned());
        let current = c.index_of(&message.id).map(|i| c.messages[i].reactions.clone()).unwrap_or_default();
        let mut reactions = Vec::new();
        for r in &current {
            if r.user_id == own {
                if r.emoji == emoji {
                    next = None;
                }
                continue;
            }
            reactions.push(r.clone());
        }
        if let Some(e) = &next {
            reactions.push(Reaction {
                emoji: e.clone(),
                user_id: own,
            });
        }
        c.set_reactions(&message.id, reactions);
        let (chat_id, id) = (c.id.clone(), message.id.clone());
        let back = (id.clone(), current);
        self.with_client(
            move |c| async move { c.set_reaction(&chat_id, &id, next.as_deref()).await },
            move |app, result| {
                let Some(c) = &mut app.chat else { return };
                match result {
                    Ok(list) => c.set_reactions(&back.0, list),
                    Err(e) => {
                        c.set_reactions(&back.0, back.1);
                        app.fail(&e);
                    }
                }
            },
        );
    }

    pub(super) fn delete_message(&mut self, message: &Message) {
        let (chat_id, id) = (message.chat_id.clone(), message.id.clone());
        let (cid, mid) = (chat_id.clone(), id.clone());
        self.with_client(
            move |c| async move { c.delete_message(&cid, &mid).await },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(()) => {
                    if let Some(c) = &mut app.chat
                        && c.id == chat_id
                    {
                        c.remove_message(&id);
                    }
                }
            },
        );
    }

    pub(super) fn pin_message(&mut self, chat_id: &str, message_id: Option<String>) {
        let id = chat_id.to_owned();
        self.with_client(
            move |c| async move { c.set_pinned_message(&id, message_id.as_deref()).await },
            |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(_) => app.load_chats(),
            },
        );
    }

    /// The message's text and files in another chat, with whom it comes
    /// from; then that chat opens.
    pub(super) fn forward(&mut self, from: &Chat, message: &Message, to: &Chat) {
        let Some(me) = self.me() else { return };
        let Some(p) = show::payload_of(&me, from, message) else { return };
        let own = message.sender_id == from.own_id(self.own_id());
        let origin = if !p.forwarded_from.is_empty() {
            p.forwarded_from.clone()
        } else if own {
            self.user.as_ref().map(|u| u.account.username.clone()).unwrap_or_default()
        } else if from.keyed() {
            message.sender_username.clone()
        } else {
            from.username.clone()
        };
        self.reset_selection();
        let to = to.clone();
        // Files are copied on the server first (same keys, new ids).
        let files = p.attachments.clone();
        self.with_client(
            move |c| async move {
                let mut copied = Vec::new();
                for mut a in files {
                    a.id = c.copy_attachment(&a.id).await?;
                    copied.push(a);
                }
                Ok::<_, ApiError>(copied)
            },
            move |app, result| {
                let attachments = match result {
                    Ok(a) => a,
                    Err(e) => return app.fail(&e),
                };
                let ids: Vec<String> = attachments.iter().map(|a| a.id.clone()).collect();
                let forwarded = Payload {
                    text: p.text.clone(),
                    forwarded_from: origin,
                    attachments,
                    ..Default::default()
                };
                let id = crypto::new_message_id();
                let content = match app
                    .me()
                    .map(|me| show::encrypt_for(&me, &to, &id, &payload::encode_payload(&forwarded)))
                {
                    Some(Ok(c)) => c,
                    Some(Err(e)) => return app.show_toast(e, true),
                    None => return,
                };
                let o = app.new_outgoing(&to.id, id, content, None, ids, Vec::new());
                app.queue_outgoing(o);
                app.open_chat(&to);
            },
        );
    }

    /// Jumps to a loaded message and marks it for a moment.
    pub(super) fn show_message(&mut self, id: &str) {
        if !self.shown_messages().iter().any(|m| m.id == id) {
            return self.show_toast("The message is not loaded: scroll up", true);
        }
        if let Some(c) = &mut self.chat {
            c.highlight = Some((id.to_owned(), Instant::now()));
        }
        self.scroll_to_message(id);
    }

    // --- the chat's settings ---

    pub(super) fn chat_settings(&mut self, chat_id: &str, pinned: Option<bool>, muted: Option<bool>) {
        let id = chat_id.to_owned();
        self.with_client(
            move |c| async move { c.set_chat_settings(&id, pinned, muted).await },
            |app, result| {
                if let Err(e) = result {
                    app.fail(&e);
                }
                app.load_chats();
            },
        );
    }

    pub(super) fn set_blocked(&mut self, user_id: &str, name: &str, blocked: bool) {
        let id = user_id.to_owned();
        let done = format!("@{name} is {}", if blocked { "blocked" } else { "unblocked" });
        self.with_client(
            move |c| async move { c.set_blocked(&id, blocked).await },
            move |app, result| {
                match result {
                    Err(e) => app.fail(&e),
                    Ok(()) => app.show_toast(done, false),
                }
                app.load_chats();
            },
        );
    }

    /// Deletes the chat for both, or clears it for this user.
    pub(super) fn remove_chat(&mut self, chat_id: &str, everyone: bool) {
        let id = chat_id.to_owned();
        let chat_id = id.clone();
        self.with_client(
            move |c| async move { c.delete_chat(&id, everyone).await },
            move |app, result| {
                if let Err(e) = result {
                    return app.fail(&e);
                }
                app.chats.retain(|c| c.id != chat_id);
                if app.chat.as_ref().is_some_and(|c| c.id == chat_id) {
                    app.close_chat();
                }
                app.drafts.remove(&chat_id);
                app.forget_cached(&chat_id);
                app.select_chat(None);
                app.show_toast(if everyone { "Chat deleted" } else { "History cleared" }, false);
            },
        );
    }

    // --- mouse ---

    pub(super) fn chat_mouse(&mut self, ev: MouseEvent) {
        let Some(chat) = self.open_chat_value() else { return };
        let zones = self.zones_at(ev.column, ev.row);
        let in_messages = zones.contains(&Zone::Messages);
        match ev.kind {
            MouseEventKind::ScrollUp if in_messages => {
                self.chat.as_mut().unwrap().scroll += WHEEL_LINES;
                self.clamp_scroll();
                let at_top = self.at_top();
                return self.maybe_load_older(at_top);
            }
            MouseEventKind::ScrollDown if in_messages => {
                let c = self.chat.as_mut().unwrap();
                c.scroll = c.scroll.saturating_sub(WHEEL_LINES);
                return;
            }
            MouseEventKind::Down(_) => {}
            _ => return,
        }
        let MouseEventKind::Down(button) = ev.kind else { return };
        let Some(zone) = zones.first().cloned() else { return };
        self.focus = Pane::Chat;
        match zone {
            Zone::ChatBack => self.close_chat(),
            Zone::ChatHeader if chat.kind == "group" => self.open_group_info(&chat),
            Zone::ChatHeader => self.open_chat_menu(&chat, true),
            Zone::ChatKeyWarning => self.open_safety(&chat),
            Zone::ChatError => self.chat.as_mut().unwrap().err.clear(),
            Zone::ChatCancel => {
                if self.chat.as_ref().unwrap().editing.is_some() {
                    self.cancel_edit();
                }
                self.chat.as_mut().unwrap().reply_to = None;
            }
            Zone::ChatPinned => {
                if let Some(p) = &chat.pinned_message {
                    let id = p.id.clone();
                    self.show_message(&id);
                }
            }
            Zone::Unpick(i) => self.unpick(Some(i)),
            Zone::ChatUnblock => {
                if chat.blocked_by_me {
                    self.set_blocked(&chat.user_id, &chat.username, false);
                }
            }
            Zone::ChatOlder => self.maybe_load_older(true),
            Zone::Composer => {
                let c = self.chat.as_mut().unwrap();
                c.selected = None;
                c.searching = false;
            }
            Zone::MessageLine(i) | Zone::QuoteLine(i) => {
                let Some(message) = self.shown_messages().get(i).cloned() else {
                    return;
                };
                if message.kind == "system" {
                    return;
                }
                if let (Zone::QuoteLine(_), MouseButton::Left, Some(reply)) = (&zone, button, &message.reply_to) {
                    let id = reply.id.clone();
                    return self.show_message(&id);
                }
                self.chat.as_mut().unwrap().selected = Some(message.id.clone());
                let menu = self.message_menu(&chat, &message);
                self.open_menu(menu);
            }
            _ => {}
        }
    }

    // --- scrolling ---

    /// The height of the messages' area.
    fn chat_area_height(&self) -> usize {
        (self.inner_height() as usize).saturating_sub(self.chat_chrome_height()).max(1)
    }

    /// Everything of the chat but the messages.
    fn chat_chrome_height(&self) -> usize {
        let Some(chat) = self.open_chat_value() else { return 0 };
        let c = self.chat.as_ref().unwrap();
        let w = self.pane_width() as usize;
        let mut h = 2;
        if chat.pinned_message.is_some() {
            h += 1;
        }
        if c.searching {
            h += 2;
        }
        h += self.banners(&chat, w).len();
        if chat.blocked {
            return h + 2;
        }
        if !c.picked.is_empty() {
            h += 1;
        }
        if c.seal.is_some() {
            h += 1;
        }
        if c.attaching {
            return h + 2;
        }
        h + 1 + c.composer.height(w.saturating_sub(4)).clamp(1, COMPOSER_LINES)
    }

    fn total_lines(&self) -> usize {
        self.chat_lines(self.pane_width() as usize).len()
    }

    fn clamp_scroll(&mut self) {
        let max = self.total_lines().saturating_sub(self.chat_area_height());
        if let Some(c) = &mut self.chat {
            c.scroll = c.scroll.min(max);
        }
    }

    fn at_top(&self) -> bool {
        let max = self.total_lines().saturating_sub(self.chat_area_height());
        self.chat.as_ref().is_some_and(|c| c.scroll >= max)
    }

    /// The range of lines on screen.
    fn chat_window(&self, total: usize) -> (usize, usize) {
        let area = self.chat_area_height();
        let scroll = self.chat.as_ref().map_or(0, |c| c.scroll).min(total.saturating_sub(area));
        let end = total - scroll;
        (end.saturating_sub(area), end)
    }

    /// Scrolls so the message is on screen.
    fn scroll_to_message(&mut self, id: &str) {
        let shown = self.shown_messages();
        let Some(index) = shown.iter().position(|m| m.id == id) else {
            return;
        };
        let lines = self.chat_lines(self.pane_width() as usize);
        let area = self.chat_area_height();
        let total = lines.len();
        let first = lines.iter().position(|l| l.message == Some(index));
        let last = lines.iter().rposition(|l| l.message == Some(index));
        let (Some(first), Some(last)) = (first, last) else { return };
        let (start, end) = self.chat_window(total);
        let c = self.chat.as_mut().unwrap();
        if last + 1 > end {
            c.scroll = total - (last + 1);
        } else if first < start {
            c.scroll = total - (first + area).min(total);
        }
        c.scroll = c.scroll.min(total.saturating_sub(area));
    }

    /// The message before which "New messages" goes.
    fn unread_line(&self, shown: &[Message], own: &str) -> Option<usize> {
        let after = self.chat.as_ref()?.unread_after.as_deref()?;
        shown
            .iter()
            .position(|m| m.sender_id != own && later(Some(&m.created_at), Some(after)))
    }

    // --- drawing ---

    /// All loaded messages, drawn for a pane `w` wide.
    fn chat_lines(&self, w: usize) -> Vec<ChatLine> {
        self.chat_lines_drawn(w).0
    }

    /// The lines, and each message's own lines by what changes them (to
    /// keep for the next time).
    fn chat_lines_drawn(&self, w: usize) -> (Vec<ChatLine>, HashMap<String, Vec<Line<'static>>>) {
        let mut out = Vec::new();
        let mut bodies = HashMap::new();
        let (Some(c), Some(chat), Some(me)) = (&self.chat, self.open_chat_value(), self.me()) else {
            return (out, bodies);
        };
        let p = &self.pal;
        let own = chat.own_id(self.own_id()).to_owned();
        let label = |text: &str, fg: Color| {
            let text = format!(" {text} ");
            let side = (w.saturating_sub(2 + width(&text)) / 2).max(1);
            let rest = w.saturating_sub(2 + side + width(&text)).max(1);
            Line::from(vec![
                Span::raw(" "),
                self.seg("─".repeat(side), p.line),
                self.seg(text, fg),
                self.seg("─".repeat(rest), p.line),
            ])
        };
        let sep = |line: Line<'static>| ChatLine {
            line,
            message: None,
            quote: false,
        };
        let shown = self.shown_messages();
        let unread = self.unread_line(&shown, &own);
        for (i, m) in shown.iter().enumerate() {
            let prev = i.checked_sub(1).map(|j| &shown[j]);
            let new_day = prev.is_none_or(|p| when::day_of(&p.created_at) != when::day_of(&m.created_at));
            if new_day {
                if i > 0 {
                    out.push(sep(Line::default()));
                }
                out.push(sep(label(&when::day_label(&m.created_at), p.muted)));
            }
            if unread == Some(i) {
                out.push(sep(label("New messages", p.accent)));
            }
            if m.kind == "system" {
                out.push(sep(Line::default()));
                let text = show::message(&me, &chat, m, None, None).text;
                out.push(ChatLine {
                    line: center(vec![self.italic(clip(&sanitize(&text), w.saturating_sub(4)), p.muted)], w),
                    message: Some(i),
                    quote: false,
                });
                continue;
            }
            let grouped = !new_day
                && unread != Some(i)
                && prev.is_some_and(|p| {
                    p.sender_id == m.sender_id
                        && p.kind != "system"
                        && when::minutes_between(&p.created_at, &m.created_at).is_some_and(|d| d < GROUP_GAP_MINUTES)
                });
            if !grouped {
                out.push(sep(Line::default()));
            }
            // Under one name, the time shows again only when it is another.
            let quiet = grouped && prev.is_some_and(|p| when::clock(&p.created_at) == when::clock(&m.created_at));
            let (key, body) = self.message_body(&chat, m, grouped, quiet, w.saturating_sub(3));
            bodies.insert(key, body.clone());
            let selected = c.selected.as_deref() == Some(m.id.as_str());
            let highlighted = c.highlight.as_ref().is_some_and(|(id, _)| id == &m.id);
            let bar = if selected {
                self.seg("▌", p.accent)
            } else if highlighted {
                self.seg("▌", p.muted)
            } else {
                Span::raw(" ")
            };
            let quote_line = m.reply_to.as_ref().map(|_| if grouped { 0 } else { 1 });
            for (j, line) in body.into_iter().enumerate() {
                let mut spans = vec![bar.clone(), Span::raw(" ")];
                spans.extend(line.spans);
                out.push(ChatLine {
                    line: Line::from(spans),
                    message: Some(i),
                    quote: quote_line == Some(j),
                });
            }
        }
        (out, bodies)
    }

    /// "name … 14:05 ✓✓", then the message, in `w` cells; drawn once until
    /// something about it changes.
    fn message_body(&self, chat: &Chat, m: &Message, grouped: bool, quiet: bool, w: usize) -> (String, Vec<Line<'static>>) {
        let c = self.chat.as_ref().unwrap();
        let sending = self.outgoing_state(&m.id).map(str::to_owned);
        let reactions: Vec<String> = m.reactions.iter().map(|r| format!("{}{}", r.emoji, r.user_id)).collect();
        let key = format!(
            "{}|{}|{:?}|{}|{}|{}|{}|{:?}|{:?}|{}|{}",
            m.id,
            m.content.len(),
            m.edited_at,
            reactions.join(","),
            w,
            grouped,
            quiet,
            sending,
            chat.peer_last_read_at,
            chat.public_key,
            self.opened.contains_key(&m.id),
        );
        let lines = match c.drawn.get(&key) {
            Some(lines) => lines.clone(),
            None => self.draw_message(chat, m, grouped, quiet, sending.as_deref(), w),
        };
        (key, lines)
    }

    fn draw_message(&self, chat: &Chat, m: &Message, grouped: bool, quiet: bool, sending: Option<&str>, w: usize) -> Vec<Line<'static>> {
        let p = &self.pal;
        let Some(me) = self.me() else { return Vec::new() };
        let shown = show::message(&me, chat, m, chat.peer_last_read_at.as_deref(), sending);
        let mut info = Vec::new();
        if shown.warning == "Not end-to-end encrypted" {
            info.push("not encrypted".to_owned());
        } else if shown.warning.starts_with("Older encryption") {
            info.push("old format, sender not verified".to_owned());
        }
        if m.edited_at.is_some() {
            info.push("edited".into());
        }
        info.push(when::clock(&m.created_at));
        let mut meta = vec![self.seg(info.join(" · "), p.muted)];
        match sending {
            Some("failed") => meta.push(self.bold(" ! not sent", p.danger)),
            Some(_) => meta.push(self.seg(" sending…", p.muted)),
            None if shown.own && chat.kind != "saved" => {
                let read = shown.status == "read";
                meta.push(if read {
                    self.seg(" ✓✓", p.accent)
                } else {
                    self.seg(" ✓", p.muted)
                });
            }
            None => {}
        }
        let meta_w: usize = meta.iter().map(|s| width(&s.content)).sum();
        let mut lines: Vec<Line<'static>> = Vec::new();
        if !grouped {
            let name = if shown.own {
                self.bold("you", p.accent)
            } else {
                let sender = sanitize(if shown.sender.is_empty() { &chat.username } else { &shown.sender });
                let sender = if chat.kind == "direct" {
                    sanitize(&self.chat_name(chat))
                } else {
                    sender
                };
                self.bold(clip(&sender, w.saturating_sub(meta_w + 2)), self.pal.person(&sender))
            };
            lines.push(row(vec![name], meta.clone(), w));
        }
        let dim = |s: String| Line::from(self.seg(clip(&s, w), p.muted));
        if m.reply_to.is_some() {
            lines.push(dim(format!(
                "↳ {}: {}",
                sanitize(&shown.quote_sender),
                one_line(&sanitize(&shown.quote_text))
            )));
        }
        if !shown.forwarded.is_empty() {
            lines.push(Line::from(self.italic(clip(&sanitize(&shown.forwarded), w), p.muted)));
        }
        for a in &shown.attachments {
            if show::is_voice(a) {
                let label = format!("voice message · {}", show::format_duration(a.duration.unwrap_or(0)));
                lines.push(Line::from(vec![
                    self.seg("▪ ", p.accent),
                    self.seg(clip(&label, w.saturating_sub(2)), p.text),
                ]));
            } else {
                lines.push(Line::from(vec![
                    self.seg("▪ ", p.accent),
                    self.seg(clip(&sanitize(&a.name), w.saturating_sub(14)), p.text),
                    self.seg(format!(" · {}", show::format_size(a.size)), p.muted),
                ]));
            }
        }
        if !shown.automatic.is_empty() {
            for part in wrap(&shown.automatic, w) {
                lines.push(Line::from(self.seg(part, p.accent)));
            }
        }
        if !shown.files_line.is_empty() {
            for part in wrap(&sanitize(&shown.files_line), w) {
                lines.push(Line::from(self.italic(part, p.muted)));
            }
        }
        let (over, under) = self.letter_lines(chat, m, shown.own, w);
        lines.extend(over);
        lines.extend(under);
        let unreadable = shown.text == crypto::UNREADABLE;
        let text = sanitize(&shown.text);
        if !text.trim().is_empty() {
            if unreadable || shown.system {
                for part in wrap(&text, w) {
                    lines.push(Line::from(if unreadable {
                        self.italic(part, p.muted)
                    } else {
                        self.seg(part, p.text)
                    }));
                }
            } else {
                lines.extend(self.markup_lines(&text, w));
            }
        }
        if !shown.heir_id.is_empty() {
            for part in wrap(&shown.heir_title, w) {
                lines.push(Line::from(self.bold(part, p.accent)));
            }
            lines.push(Line::from(self.bold(shown.heir_id.clone(), p.accent)));
        }
        if !shown.reactions.is_empty() {
            let mut spans = Vec::new();
            for (i, r) in shown.reactions.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw("  "));
                }
                let label = super::menu::reaction_label(&r.emoji, r.count);
                spans.push(if r.mine {
                    self.bold(label, p.accent)
                } else {
                    self.seg(label, p.text)
                });
            }
            lines.push(Line::from(spans));
        }
        // Under the previous one's name: the time where it fits on the first
        // line, else on a line of its own; not at all when it is the same and
        // there is nothing else to say.
        if grouped && quiet && sending.is_none() && info.len() == 1 {
            return lines;
        }
        if grouped {
            let first_w = lines.first().map_or(0, super::frame::line_width);
            if !lines.is_empty() && first_w + meta_w + 2 <= w {
                let first = lines.remove(0);
                lines.insert(0, row(first.spans, meta, w));
            } else {
                lines.push(row(Vec::new(), meta, w));
            }
        }
        lines
    }

    /// The lines between the messages and the composer: warnings, and what
    /// is going on (a reply, an edit).
    fn banners(&self, chat: &Chat, w: usize) -> Vec<(Line<'static>, Option<Zone>)> {
        let Some(c) = &self.chat else { return Vec::new() };
        let p = &self.pal;
        let mut out = Vec::new();
        let note = |prefix: &str, prefix_fg: Color, text: &str, fg: Color| {
            Line::from(vec![
                Span::raw(" "),
                self.bold(prefix.to_owned(), prefix_fg),
                self.seg(clip(text, w.saturating_sub(2 + width(prefix))), fg),
            ])
        };
        let has_key = self.group_keys.get(&chat.id).is_some_and(|k| k.contains_key(&chat.key_epoch));
        if chat.keyed() && !has_key {
            if self.distrusted.contains(&chat.id) {
                out.push((
                    note(
                        "! ",
                        p.danger,
                        "The group's key came from someone whose security key has changed: compare safety codes",
                        p.danger,
                    ),
                    None,
                ));
            } else {
                out.push((note("", p.muted, "Loading the group's key…", p.muted), None));
            }
        } else if chat.kind == "direct" && chat.public_key.is_empty() && !chat.blocked {
            let text = format!("@{} has not set up end-to-end encryption yet", sanitize(&chat.username));
            out.push((note("", p.muted, &text, p.muted), None));
        }
        if chat.kind == "group"
            && let Some(g) = self.signed.get(&chat.id)
        {
            let (trouble, danger) = g.trouble();
            if !trouble.is_empty() {
                let (prefix, fg) = if danger { ("! ", p.danger) } else { ("", p.muted) };
                out.push((note(prefix, fg, &trouble, fg), None));
            }
        }
        if chat.kind == "direct" && self.key_changed.contains(&chat.user_id) {
            let text = format!(
                "The security key of @{} has changed. Compare the safety code: Ctrl+K",
                sanitize(&chat.username)
            );
            out.push((note("! ", p.danger, &text, p.text), Some(Zone::ChatKeyWarning)));
        }
        let names = self.mention_suggestions(chat);
        if !names.is_empty() {
            let mut spans = vec![Span::raw(" "), self.seg("Tab ", p.accent)];
            for n in names {
                spans.push(self.seg(format!("@{}  ", sanitize(&n)), p.text));
            }
            out.push((Line::from(spans), None));
        }
        if !c.err.is_empty() {
            out.push((note("! ", p.danger, &sanitize(&c.err), p.danger), Some(Zone::ChatError)));
        }
        let cancel = || vec![self.seg("Esc cancel ", p.muted)];
        let me = self.me();
        if let (Some(m), Some(me)) = (&c.editing, &me) {
            let text = show::payload_of(me, chat, m).map(|p| p.text).unwrap_or_default();
            let line = row(
                vec![
                    Span::raw(" "),
                    self.bold("Editing  ", p.accent),
                    self.seg(clip(&one_line(&sanitize(&text)), w.saturating_sub(24)), p.muted),
                ],
                cancel(),
                w,
            );
            out.push((line, Some(Zone::ChatCancel)));
        }
        if let (Some(m), Some(me)) = (&c.reply_to, &me) {
            let name = if m.sender_id == chat.own_id(self.own_id()) {
                "yourself".to_owned()
            } else if chat.keyed() {
                sanitize(&m.sender_username)
            } else {
                sanitize(&chat.username)
            };
            let text = show::quote_text(me, chat, &m.id, &m.sender_id, &m.content);
            let line = row(
                vec![
                    Span::raw(" "),
                    self.bold(format!("Replying to {name}  "), p.accent),
                    self.seg(clip(&one_line(&sanitize(&text)), w.saturating_sub(30)), p.muted),
                ],
                cancel(),
                w,
            );
            out.push((line, Some(Zone::ChatCancel)));
        }
        out
    }

    pub(super) fn draw_chat(&mut self, buf: &mut Buffer, area: Rect) {
        let Some(chat) = self.open_chat_value() else {
            return self.close_chat();
        };
        let w = area.width as usize;
        let p = self.pal;
        let mut y = area.y;
        // Each part under the one before.
        macro_rules! put {
            ($para:expr, $h:expr) => {{
                let h = $h;
                self.place(buf, $para, area.x, y, area.width, h);
                y += h;
            }};
        }

        // The header: the name, and how they are; then the rule.
        let mut head = Para::default();
        let mut parts: Vec<(Span<'static>, Option<Zone>)> = Vec::new();
        if self.wide() {
            parts.push((Span::raw(" "), None));
        } else {
            parts.push((self.seg(" ‹ ", p.accent), Some(Zone::ChatBack)));
        }
        let title = sanitize(&self.list_title(&chat));
        let status = self.chat_status(&chat);
        let status_w = width(&status.iter().map(|s| s.content.to_string()).collect::<String>()) + 1;
        let room = w.saturating_sub(status_w + 4);
        parts.push((self.bold(clip(&title, room), p.text), Some(Zone::ChatHeader)));
        let used: usize = parts.iter().map(|(s, _)| width(&s.content)).sum();
        parts.push((Span::raw(" ".repeat(w.saturating_sub(used + status_w))), None));
        for s in status {
            parts.push((s, None));
        }
        head.push_parts(parts);
        head.push(self.seg("─".repeat(w), p.line));
        put!(&head, 2);

        if let Some(pinned) = &chat.pinned_message {
            let text = self.me().map(|me| show::summary(&me, &chat, pinned)).unwrap_or_default();
            let mut para = Para::default();
            para.push_zone(
                Line::from(vec![
                    Span::raw(" "),
                    self.bold("Pinned  ", p.accent),
                    self.seg(clip(&one_line(&sanitize(&text)), w.saturating_sub(10)), p.text),
                ]),
                Zone::ChatPinned,
            );
            put!(&para, 1);
        }
        let searching = self.chat.as_ref().is_some_and(|c| c.searching);
        if searching {
            let matches = self.matches();
            let c = self.chat.as_ref().unwrap();
            let count = if c.search.value().trim().is_empty() {
                String::new()
            } else if matches.is_empty() {
                "no matches".into()
            } else {
                format!("{} of {}", c.match_index + 1, matches.len())
            };
            let mut right = vec![self.seg(count, p.muted)];
            let mut older = None;
            if c.has_more {
                let label = if c.loading_older { "  loading…" } else { "  load older (Ctrl+L)" };
                older = Some(width(label));
                right.push(self.seg(label, p.accent));
            }
            right.push(Span::raw(" "));
            let mut para = Para::default();
            para.push(row(vec![self.bold(" Search  ", p.accent)], right, w));
            if let Some(ow) = older {
                para.zones.push((0, w.saturating_sub(ow + 1) as u16, ow as u16, Zone::ChatOlder));
            }
            para.push(self.seg("─".repeat(w), p.line));
            let field_y = y;
            put!(&para, 2);
            let field = Rect::new(area.x + 9, field_y, (w.saturating_sub(40)).max(10) as u16, 1);
            let c = self.chat.as_ref().unwrap();
            c.search.draw(
                buf,
                field,
                style(p.text, p.bg),
                style(p.muted, p.bg),
                style(p.accent, p.bg),
                self.focus == Pane::Chat,
            );
        }

        // The messages.
        let area_h = self.chat_area_height();
        let mut msgs = Para::default();
        let loaded = self.chat.as_ref().is_some_and(|c| c.loaded);
        let (lines, bodies) = self.chat_lines_drawn(w);
        if !loaded {
            for _ in 0..area_h / 2 {
                msgs.blank();
            }
            msgs.push(center(vec![self.seg("Loading…", p.muted)], w));
        } else if lines.is_empty() {
            for _ in 0..(area_h / 2).saturating_sub(1) {
                msgs.blank();
            }
            msgs.push(center(vec![self.bold("No messages yet", p.text)], w));
            let hi = if chat.kind == "saved" {
                "Notes, links and files for yourself".to_owned()
            } else {
                "Say hi 👋".to_owned()
            };
            msgs.push(center(vec![self.seg(hi, p.muted)], w));
        } else {
            let (start, end) = self.chat_window(lines.len());
            // Few messages sit at the bottom.
            for _ in 0..area_h.saturating_sub(end - start) {
                msgs.blank();
            }
            for l in &lines[start..end] {
                match l.message {
                    Some(i) if l.quote => msgs.push_zone(l.line.clone(), Zone::QuoteLine(i)),
                    Some(i) => msgs.push_zone(l.line.clone(), Zone::MessageLine(i)),
                    None => msgs.push(l.line.clone()),
                }
            }
            for z in &mut msgs.zones {
                z.2 = area.width;
            }
        }
        // Messages drawn this time are kept for the next.
        if let Some(c) = &mut self.chat {
            c.drawn = bodies;
        }
        let messages_y = y;
        put!(&msgs, area_h as u16);
        self.zones
            .push((Rect::new(area.x, messages_y, area.width, area_h as u16), Zone::Messages));

        // What is going on, then the composer.
        let mut below = Para::default();
        for (line, zone) in self.banners(&chat, w) {
            match zone {
                Some(z) => below.push_zone(line, z),
                None => below.push(line),
            }
        }
        below.push(self.seg("─".repeat(w), p.line));
        let n = below.lines.len() as u16;
        put!(&below, n);
        if chat.blocked {
            let text = if chat.blocked_by_me {
                format!("You blocked @{}. Unblock: Ctrl+O, or click here", sanitize(&chat.username))
            } else {
                format!("You can't message @{}", sanitize(&chat.username))
            };
            let mut para = Para::default();
            para.push_zone(
                self.seg(format!(" {}", clip(&text, w.saturating_sub(2))), p.muted),
                Zone::ChatUnblock,
            );
            self.place(buf, &para, area.x, y, area.width, 1);
            return;
        }
        if let Some(para) = self.picked_line(w) {
            put!(&para, 1);
        }
        if let Some(line) = self.seal_line(w) {
            let mut para = Para::default();
            para.push(line);
            put!(&para, 1);
        }
        let c = self.chat.as_ref().unwrap();
        if c.attaching {
            let line = self.attach_prompt_line();
            let mut para = Para::default();
            para.push(line);
            put!(&para, 1);
            let field = Rect::new(area.x + 4, y - 1, area.width.saturating_sub(5), 1);
            let c = self.chat.as_ref().unwrap();
            let focused = self.focus == Pane::Chat && self.menu.is_none();
            c.attach.draw(
                buf,
                field,
                style(p.text, p.bg),
                style(p.muted, p.bg),
                style(p.accent, p.bg),
                focused,
            );
            return;
        }
        let c = self.chat.as_ref().unwrap();
        let prompt = if c.editing.is_some() { "✎ " } else { "> " };
        let h = c.composer.height(w.saturating_sub(4)).clamp(1, COMPOSER_LINES) as u16;
        let mut para = Para::default();
        para.push(Line::from(vec![Span::raw(" "), self.bold(prompt, p.accent)]));
        put!(&para, 1);
        let field = Rect::new(area.x + 3, y - 1, area.width.saturating_sub(4), h);
        self.zones.push((Rect::new(area.x, y - 1, area.width, h), Zone::Composer));
        let c = self.chat.as_ref().unwrap();
        let focused = self.focus == Pane::Chat && c.selected.is_none() && !c.searching && self.menu.is_none();
        c.composer.draw(
            buf,
            field,
            style(p.text, p.bg),
            style(p.muted, p.bg),
            style(p.accent, p.bg),
            focused,
        );
    }

    /// Online, typing, members, "only you"; and the chat's marks.
    fn chat_status(&self, chat: &Chat) -> Vec<Span<'static>> {
        let p = &self.pal;
        let mut out = Vec::new();
        if self.conn == Conn::Online {
            let typing = self.typing_in(&chat.id);
            if !typing.is_empty() {
                let text = if chat.kind == "direct" {
                    "typing…".to_owned()
                } else {
                    let names: Vec<String> = typing
                        .iter()
                        .filter_map(|id| {
                            self.chat
                                .as_ref()?
                                .members
                                .iter()
                                .find(|m| &m.user.id == id)
                                .map(|m| format!("@{}", sanitize(&m.user.username)))
                        })
                        .collect();
                    match names.len() {
                        0 => "someone is typing…".into(),
                        1 => format!("{} is typing…", names[0]),
                        _ => format!("{} are typing…", names.join(", ")),
                    }
                };
                out.push(self.seg(text, p.accent));
            } else if chat.kind == "group" {
                let n = chat.member_count;
                out.push(self.seg(format!("{n} member{}", if n == 1 { "" } else { "s" }), p.muted));
            } else if chat.kind == "saved" {
                out.push(self.seg("only you", p.muted));
            } else if chat.kind == "direct" {
                let (online, seen) = self
                    .presence
                    .get(&chat.user_id)
                    .cloned()
                    .unwrap_or((chat.online, chat.last_seen_at.clone()));
                let fg = if online { p.online } else { p.muted };
                out.push(self.seg(when::presence(online, seen.as_deref()), fg));
            }
        }
        if chat.kind == "direct" && self.key_changed.contains(&chat.user_id) {
            out.push(self.seg("  key changed", p.danger));
        }
        let marks: Vec<&str> = [(chat.pinned, "pinned"), (chat.muted, "muted")]
            .into_iter()
            .filter_map(|(on, m)| on.then_some(m))
            .collect();
        if !marks.is_empty() {
            out.push(self.seg(format!("  {}", marks.join(" · ")), p.muted));
        }
        out.push(Span::raw(" "));
        out
    }
}
