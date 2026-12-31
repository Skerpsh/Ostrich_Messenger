//! Menus over the screen: a message's, a chat's and the commands (Ctrl+P).
//! Typing filters them, ↑↓ choose, Enter does it; what cannot be undone
//! takes a second Enter. Also the safety code, and copying.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{Chat, Message, REACTIONS};
use ostrich_core::crypto;
use ratatui::buffer::Buffer;
use ratatui::text::Span;

use super::frame::{Para, center, row};
use super::{App, Pane, Zone};
use crate::input::Input;
use crate::text::{clip, one_line, sanitize, width};

pub type Action = Box<dyn FnOnce(&mut App) + Send>;

pub struct Item {
    pub label: String,
    /// The key that does it without the menu, shown on the right.
    pub key: String,
    /// A heading over it, where a part starts (the commands').
    pub section: String,
    pub danger: bool,
    /// Asked before it is done (a second Enter): the question.
    pub confirm: String,
    pub action: Option<Action>,
}

impl Item {
    pub fn new(label: impl Into<String>, action: impl FnOnce(&mut App) + Send + 'static) -> Item {
        Item {
            label: label.into(),
            key: String::new(),
            section: String::new(),
            danger: false,
            confirm: String::new(),
            action: Some(Box::new(action)),
        }
    }

    pub fn key(mut self, key: &str) -> Item {
        self.key = key.to_owned();
        self
    }

    /// Destructive: shown in red, asked first.
    pub fn danger(mut self, confirm: &str) -> Item {
        self.danger = true;
        self.confirm = confirm.to_owned();
        self
    }
}

pub struct Menu {
    pub title: String,
    /// A message's menu starts with its reactions.
    pub reactions_for: Option<Message>,
    pub items: Vec<Item>,
    /// Index into shown(); -1: the reactions' row.
    pub cursor: isize,
    pub reaction: usize,
    /// The item (index into items) waiting for its second Enter.
    pub confirming: Option<usize>,
    pub filter: Input,
}

impl Menu {
    pub fn new(title: impl Into<String>, items: Vec<Item>) -> Menu {
        Menu {
            title: title.into(),
            reactions_for: None,
            items,
            cursor: 0,
            reaction: 0,
            confirming: None,
            filter: Input::new("Type to filter", 40),
        }
    }

    /// The items with all the filter's words, as indexes.
    pub fn shown(&self) -> Vec<usize> {
        let filter = self.filter.value().to_lowercase();
        let words: Vec<&str> = filter.split_whitespace().collect();
        (0..self.items.len())
            .filter(|&i| {
                let label = format!("{} {}", self.items[i].label, self.items[i].key).to_lowercase();
                words.iter().all(|w| label.contains(w))
            })
            .collect()
    }

    /// The cursor on an item, asking for its confirmation.
    pub fn focus_label(&mut self, label: &str) {
        let shown = self.shown();
        for (pos, &i) in shown.iter().enumerate() {
            if self.items[i].label == label {
                self.cursor = pos as isize;
                if !self.items[i].confirm.is_empty() {
                    self.confirming = Some(i);
                }
            }
        }
    }
}

/// The safety code with the other member of a chat.
pub struct Safety {
    pub user_id: String,
    pub username: String,
    pub public_key: String,
    pub signing_key: String,
}

impl App {
    pub(super) fn open_menu(&mut self, menu: Menu) {
        self.menu = Some(menu);
    }

    // --- a message's menu ---

    pub(super) fn message_menu(&self, chat: &Chat, message: &Message) -> Menu {
        let me = self.me();
        let shown = me.as_ref().map(|me| ostrich_core::show::message(me, chat, message, None, None));
        let shown = shown.unwrap_or_default();
        let title = one_line(&sanitize(&shown.text));
        let own = message.sender_id == chat.own_id(self.own_id());
        let (chat_id, msg) = (chat.id.clone(), message.clone());
        let copy = {
            let msg = msg.clone();
            let chat = chat.clone();
            Item::new("Copy text", move |app| app.copy_message(&chat, &msg)).key("c")
        };
        // Still on its way: sent again, copied or dropped.
        if let Some(state) = self.outgoing_state(&message.id) {
            let mut items = Vec::new();
            if state == "failed" {
                let err = self.outgoing_error(&message.id);
                let label = if err.is_empty() {
                    "Send again".to_owned()
                } else {
                    format!("Send again ({err})")
                };
                let id = message.id.clone();
                items.push(Item::new(label, move |app| {
                    app.reset_selection();
                    app.attempt_send(&id);
                }));
            }
            items.push(copy);
            let id = message.id.clone();
            items.push(
                Item::new("Delete", move |app| {
                    app.reset_selection();
                    app.drop_outgoing(&id);
                })
                .danger(""),
            );
            let mut menu = Menu::new(title, items);
            menu.items.last_mut().unwrap().confirm.clear();
            return menu;
        }
        let mut items = Vec::new();
        {
            let msg = msg.clone();
            items.push(Item::new("Reply", move |app| app.start_reply(&msg)).key("r"));
        }
        {
            let msg = msg.clone();
            items.push(Item::new("React with another emoji…", move |app| {
                app.open_prompt("React with", "an emoji", "Type or paste one emoji.", 32, move |app, value| {
                    app.reset_selection();
                    app.react(&msg, &value);
                });
            }));
        }
        if !shown.attachments.is_empty() {
            let (chat, msg) = (chat.clone(), msg.clone());
            items.push(Item::new(Self::save_files_label(shown.attachments.len()), move |app| {
                app.reset_selection();
                app.save_files(&chat, &msg);
            }));
        }
        items.push(copy);
        if !shown.system && shown.warning != "Not end-to-end encrypted" && shown.text != crypto::UNREADABLE {
            let (chat, msg) = (chat.clone(), msg.clone());
            items.push(Item::new("Forward", move |app| {
                let menu = app.forward_menu(&chat, &msg);
                app.open_menu(menu);
            }));
        }
        // In a group, admins pin.
        if chat.kind != "group" || chat.role == "admin" {
            let pinned = chat.pinned_message.as_ref().is_some_and(|p| p.id == message.id);
            let target = if pinned { None } else { Some(message.id.clone()) };
            let chat_id = chat_id.clone();
            items.push(Item::new(if pinned { "Unpin" } else { "Pin" }, move |app| {
                app.reset_selection();
                app.pin_message(&chat_id, target);
            }));
        }
        if let Some(reply) = &message.reply_to {
            let id = reply.id.clone();
            items.push(Item::new("Show quoted message", move |app| app.show_message(&id)));
        }
        {
            let (chat, msg) = (chat.clone(), msg.clone());
            items.push(Item::new("What the server sees", move |app| {
                app.open_server_view(&chat, Some(&msg))
            }));
        }
        if shown.editable && shown.forwarded.is_empty() && shown.files_line.is_empty() {
            let (chat, msg) = (chat.clone(), msg.clone());
            items.push(Item::new("Edit", move |app| app.start_edit(&chat, &msg)).key("e"));
        }
        // In a group, admins delete any message.
        if own || chat.role == "admin" {
            let msg = msg.clone();
            items.push(
                Item::new("Delete", move |app| {
                    app.reset_selection();
                    app.delete_message(&msg);
                })
                .key("d")
                .danger("Delete for everyone?"),
            );
        }
        let mut menu = Menu::new(title, items);
        if !shown.system {
            menu.reactions_for = Some(msg);
        }
        menu
    }

    /// The chats a message can be forwarded to.
    fn forward_menu(&self, from: &Chat, message: &Message) -> Menu {
        let mut items = Vec::new();
        for target in &self.chats {
            let writable = if target.keyed() {
                self.group_keys.get(&target.id).is_some_and(|k| k.contains_key(&target.key_epoch))
            } else {
                !target.public_key.is_empty() || target.kind == "saved"
            };
            if target.blocked || !writable || target.kind == "room" {
                continue;
            }
            let (from, message, to) = (from.clone(), message.clone(), target.clone());
            items.push(Item::new(self.list_title(target), move |app| app.forward(&from, &message, &to)));
        }
        if items.is_empty() {
            items.push(Item::new("No chats to forward to", |_| {}));
        }
        Menu::new("Forward to…", items)
    }

    // --- a chat's menu ---

    /// The chat's actions; from the open chat also search and the safety
    /// code.
    pub(super) fn open_chat_menu(&mut self, chat: &Chat, in_chat: bool) {
        let menu = Menu::new(self.list_title(chat), self.chat_items(chat, in_chat));
        self.open_menu(menu);
    }

    pub(super) fn chat_items(&self, chat: &Chat, in_chat: bool) -> Vec<Item> {
        let mut items = Vec::new();
        let id = chat.id.clone();
        if chat.kind == "group" {
            items.extend(self.group_items(chat));
        }
        if in_chat {
            items.push(Item::new("Search in chat", |app| app.open_chat_search()).key("Ctrl+F"));
            if chat.pinned_message.is_some() && (chat.kind != "group" || chat.role == "owner" || chat.role == "admin") {
                let id = id.clone();
                items.push(Item::new("Unpin message", move |app| app.pin_message(&id, None)));
            }
            if chat.kind == "direct" && !chat.public_key.is_empty() {
                let chat = chat.clone();
                items.push(Item::new("Safety code", move |app| app.open_safety(&chat)).key("Ctrl+K"));
            }
            let c = chat.clone();
            items.push(Item::new("What the server sees", move |app| app.open_server_view(&c, None)));
        }
        if chat.kind == "room" {
            return items;
        }
        {
            let (id, pinned) = (id.clone(), chat.pinned);
            items.push(Item::new(if pinned { "Unpin" } else { "Pin to top" }, move |app| {
                app.chat_settings(&id, Some(!pinned), None)
            }));
        }
        {
            let (id, muted) = (id.clone(), chat.muted);
            items.push(Item::new(if muted { "Unmute" } else { "Mute" }, move |app| {
                app.chat_settings(&id, None, Some(!muted))
            }));
        }
        if chat.kind == "direct" && !chat.user_id.is_empty() {
            let name = sanitize(&chat.username);
            let (user_id, blocked) = (chat.user_id.clone(), chat.blocked_by_me);
            let item = Item::new(format!("{} @{name}", if blocked { "Unblock" } else { "Block" }), move |app| {
                app.set_blocked(&user_id, &name, !blocked)
            });
            items.push(if blocked {
                item
            } else {
                item.danger("Block? They won't be able to message you")
            });
        }
        if chat.kind == "group" {
            let id = id.clone();
            items.push(
                Item::new("Clear history for me", move |app| app.remove_chat(&id, false)).danger("Clear? The others keep the messages"),
            );
            items.extend(self.group_leave_items(chat));
        } else {
            let question = if chat.kind == "saved" {
                "Clear Saved messages?".to_owned()
            } else {
                format!("Clear? @{} keeps the messages", sanitize(&chat.username))
            };
            let id = id.clone();
            items.push(Item::new("Clear history for me", move |app| app.remove_chat(&id, false)).danger(&question));
        }
        if chat.kind == "direct" {
            let id = id.clone();
            items.push(Item::new("Delete for both", move |app| app.remove_chat(&id, true)).danger("Delete the chat for both of you?"));
        }
        items
    }

    // --- the commands ---

    /// Everything that can be done here, in one list: the chosen message's
    /// actions first, then the chat's, then the rest.
    pub(super) fn open_palette(&mut self) {
        let mut items = Vec::new();
        let mut add = |section: &str, more: Vec<Item>| {
            for mut item in more {
                item.section = section.to_owned();
                items.push(item);
            }
        };
        if self.focus == Pane::Chat
            && let Some(c) = &self.chat
            && let Some(chat) = self.chat_by_id(&c.id).cloned()
        {
            if let Some(m) = c
                .selected
                .as_ref()
                .and_then(|id| self.shown_messages().into_iter().find(|m| &m.id == id))
            {
                add("This message", self.message_menu(&chat, &m).items);
            }
            add("This chat", self.chat_items(&chat, true));
            if !chat.blocked {
                let sealing = if c.seal.is_some() {
                    Item::new("Don't seal the next message", |app| {
                        if let Some(c) = &mut app.chat {
                            c.seal = None;
                        }
                    })
                } else {
                    Item::new("Seal the next message…", |app| app.ask_sealing())
                };
                add(
                    "This chat",
                    vec![Item::new("Attach a file", |app| app.start_attaching()).key("Ctrl+A"), sealing],
                );
            }
        } else if let Some(super::list::ListRow::Chat(i)) = self.list_rows().get(self.list.cursor) {
            let chat = self.chats[*i].clone();
            add("This chat", self.chat_items(&chat, false));
        }
        let colors = if self.cfg.terminal_colors() {
            "Use Ostrich's colors"
        } else {
            "Use the terminal's colors"
        };
        add(
            "Ostrich",
            vec![
                Item::new("New chat", |app| app.start_search("@")).key("n"),
                Item::new("New group", |app| app.new_group()).key("N"),
                Item::new("Saved messages", |app| app.open_saved()).key("v"),
                Item::new("Search chats and messages", |app| app.start_search("")).key("/"),
                Item::new("Settings", |app| app.open_settings()).key("s"),
                Item::new("Change username", |app| app.open_settings_form(super::settings::FormKind::Username)),
                Item::new("Change password", |app| app.open_settings_form(super::settings::FormKind::Password)),
                Item::new("Devices", |app| app.open_settings_at("Devices")),
                Item::new(colors, |app| {
                    app.cfg.colors = if app.cfg.terminal_colors() { "ostrich" } else { "terminal" }.into();
                    app.cfg.save();
                    app.apply_theme();
                }),
                Item::new("Light or dark theme", |app| app.toggle_theme()).key("t"),
                Item::new(format!("Accent color: {}", crate::theme::accent_name(&self.cfg.accent)), |app| {
                    app.open_accents()
                }),
                Item::new("Copy my profile link", |app| app.copy_profile_link()),
                Item::new("Keys", |app| app.help = Some(0)).key("F1"),
                Item::new("Log out", |app| app.log_out()).danger("Log out of this computer?"),
                Item::new("Quit", |app| app.quit = true).key("Ctrl+C"),
            ],
        );
        self.open_menu(Menu::new("Commands", items));
    }

    /// The apps' accents; the theme changes at once.
    fn open_accents(&mut self) {
        let items = ostrich_core::look::ACCENTS
            .iter()
            .map(|a| {
                let id = a.id.to_owned();
                let mark = if id == self.cfg.accent { "  ✓" } else { "" };
                Item::new(format!("{}{mark}", a.name), move |app| {
                    app.cfg.accent = id;
                    app.look_changed();
                })
            })
            .collect();
        self.open_menu(Menu::new("Accent color", items));
    }

    /// Opened or scanned, it starts a chat with this account.
    pub(super) fn copy_profile_link(&mut self) {
        let Some(u) = &self.user else { return };
        let name: String = u
            .account
            .username
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect();
        let link = format!("{}/chats/u/{name}", crate::server::web_url());
        if self.copy_text(&link) {
            self.show_toast(format!("Copied {link}"), false);
        } else {
            self.show_toast("Couldn't copy", true);
        }
    }

    // --- keys and mouse ---

    /// Runs the item shown at `pos`, or asks first.
    fn choose_item(&mut self, pos: usize) {
        let Some(menu) = &mut self.menu else { return };
        let shown = menu.shown();
        let Some(&i) = shown.get(pos) else { return };
        if !menu.items[i].confirm.is_empty() && menu.confirming != Some(i) {
            menu.confirming = Some(i);
            menu.cursor = pos as isize;
            return;
        }
        let mut menu = self.menu.take().unwrap();
        if let Some(action) = menu.items[i].action.take() {
            action(self);
        }
    }

    fn choose_reaction(&mut self, i: usize) {
        let Some(menu) = self.menu.take() else { return };
        let Some(message) = menu.reactions_for else { return };
        if self.outgoing_state(&message.id).is_some() {
            return;
        }
        self.reset_selection();
        self.react(&message, REACTIONS[i]);
    }

    pub(super) fn menu_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(menu) = &mut self.menu else { return };
        let n = menu.shown().len() as isize;
        let first = if menu.reactions_for.is_some() && menu.filter.is_empty() {
            -1
        } else {
            0
        };
        match key.code {
            KeyCode::Esc => {
                // The filter first, then the menu.
                if menu.filter.is_empty() {
                    self.menu = None;
                } else {
                    menu.filter.clear();
                    menu.cursor = 0;
                    menu.confirming = None;
                }
            }
            KeyCode::Up | KeyCode::BackTab => {
                menu.cursor = (menu.cursor - 1).max(first);
                menu.confirming = None;
            }
            KeyCode::Char('p') if ctrl => {
                menu.cursor = (menu.cursor - 1).max(first);
                menu.confirming = None;
            }
            KeyCode::Down | KeyCode::Tab => {
                menu.cursor = (menu.cursor + 1).min(n - 1).max(first);
                menu.confirming = None;
            }
            KeyCode::Char('n') if ctrl => {
                menu.cursor = (menu.cursor + 1).min(n - 1).max(first);
                menu.confirming = None;
            }
            KeyCode::Left | KeyCode::Right if menu.cursor == -1 => {
                let step: isize = if key.code == KeyCode::Left { -1 } else { 1 };
                menu.reaction = (menu.reaction as isize + step).clamp(0, REACTIONS.len() as isize - 1) as usize;
            }
            KeyCode::Enter => {
                if menu.cursor == -1 {
                    let r = menu.reaction;
                    self.choose_reaction(r);
                } else {
                    let pos = menu.cursor.max(0) as usize;
                    self.choose_item(pos);
                }
            }
            // 1–8 react while nothing is typed.
            KeyCode::Char(c @ '1'..='8') if menu.reactions_for.is_some() && menu.filter.is_empty() => {
                self.choose_reaction(c as usize - '1' as usize);
            }
            _ => {
                if menu.filter.key(&key) {
                    menu.confirming = None;
                    menu.cursor = 0;
                }
            }
        }
    }

    pub(super) fn menu_mouse(&mut self, ev: MouseEvent) {
        if ev.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::MenuReaction(i)) => self.choose_reaction(i),
            Some(Zone::MenuItem(pos)) => self.choose_item(pos),
            Some(Zone::Menu) => {}
            // A click outside closes it.
            _ => self.menu = None,
        }
    }

    pub(super) fn draw_menu(&mut self, buf: &mut Buffer) {
        let Some(menu) = &self.menu else { return };
        let p = &self.pal;
        let w = (self.width as usize).saturating_sub(4).min(56);
        let inner = w.saturating_sub(4);
        let mut body = Para::default();
        // A title too long for the frame (a link, a question) is written
        // out above the items.
        let title = sanitize(&menu.title);
        let long = width(&title) > w.saturating_sub(6);
        if long {
            body.wrapped(&title, inner, |s| self.bold(s, p.text));
            body.blank();
        }
        // The filter is drawn over this line afterwards.
        let filter_line = body.lines.len();
        body.push(self.bold("> ", p.accent));
        body.blank();
        let filtering = !menu.filter.is_empty();
        if let (Some(message), false) = (&menu.reactions_for, filtering) {
            let own = self.chat_by_id(&message.chat_id).map_or(self.own_id(), |c| c.own_id(self.own_id()));
            let mut parts = Vec::new();
            for (i, emoji) in REACTIONS.iter().enumerate() {
                let mine = message.reactions.iter().any(|r| r.user_id == own && r.emoji == *emoji);
                let chip = if menu.cursor == -1 && menu.reaction == i {
                    self.bold(format!("[{emoji}]"), p.accent)
                } else if mine {
                    self.seg(format!("({emoji})"), p.text)
                } else {
                    self.seg(format!(" {emoji} "), p.text)
                };
                parts.push((chip, Some(Zone::MenuReaction(i))));
                parts.push((Span::raw(" "), None));
            }
            body.push_parts(parts);
            body.blank();
        }
        let shown = menu.shown();
        let sections = if filtering {
            0
        } else {
            let mut seen: Vec<&str> = shown
                .iter()
                .map(|&i| menu.items[i].section.as_str())
                .filter(|s| !s.is_empty())
                .collect();
            seen.dedup();
            seen.len()
        };
        let room = (self.height as usize)
            .saturating_sub(2 + 2 + body.lines.len() + (2 * sections).saturating_sub(1) + 1)
            .max(3);
        let cursor = menu.cursor.max(0) as usize;
        let top = if cursor >= room { cursor + 1 - room } else { 0 };
        if shown.is_empty() {
            body.push(self.seg("Nothing matches", p.muted));
        }
        let mut section = "";
        for (pos, &i) in shown.iter().enumerate().skip(top).take(room) {
            let item = &menu.items[i];
            if !filtering && !item.section.is_empty() && item.section != section {
                if !section.is_empty() {
                    body.blank();
                }
                body.push(self.seg(clip(&item.section, inner), p.muted));
                section = &item.section;
            }
            let fg = if item.danger { p.danger } else { p.text };
            let label = if menu.confirming == Some(i) {
                format!("{} (Enter)", item.confirm)
            } else {
                item.label.clone()
            };
            let right = if filtering && !item.section.is_empty() {
                let s = item.section.to_lowercase();
                if item.key.is_empty() { s } else { format!("{s} · {}", item.key) }
            } else {
                item.key.clone()
            };
            let room = inner.saturating_sub(2 + width(&right) + 2);
            let chosen = menu.cursor == pos as isize;
            let bar = if chosen { self.seg("▌", p.accent) } else { self.seg(" ", p.bg) };
            let text = if chosen {
                self.bold(clip(&sanitize(&label), room), fg)
            } else {
                self.seg(clip(&sanitize(&label), room), fg)
            };
            let line = row(vec![bar, Span::raw(" "), text], vec![self.seg(right, p.muted)], inner);
            body.push_zone(line, Zone::MenuItem(pos));
        }
        let more = shown.len().saturating_sub(top + room);
        if more > 0 {
            body.push(self.seg(format!("  {more} more…"), p.muted));
        }
        for z in &mut body.zones {
            if matches!(z.3, Zone::MenuItem(_)) {
                z.2 = inner as u16;
            }
        }
        let para = self.boxed(if long { "" } else { &title }, body, w);
        let x = self.width.saturating_sub(w as u16) / 2;
        let y = self.height.saturating_sub(para.lines.len() as u16) / 2;
        self.overlay(buf, &para, Some(Zone::Menu));
        let field = ratatui::layout::Rect::new(x + 4, y + 1 + filter_line as u16, inner.saturating_sub(2) as u16, 1);
        let st = super::frame::style(self.pal.text, self.pal.bg);
        let muted = super::frame::style(self.pal.muted, self.pal.bg);
        let cur = super::frame::style(self.pal.accent, self.pal.bg);
        if let Some(menu) = &self.menu {
            menu.filter.draw(buf, field, st, muted, cur, true);
        }
    }

    // --- the safety code ---

    pub(super) fn open_safety(&mut self, chat: &Chat) {
        if chat.kind != "direct" || chat.public_key.is_empty() {
            return;
        }
        self.safety = Some(Safety {
            user_id: chat.user_id.clone(),
            username: chat.username.clone(),
            public_key: chat.public_key.clone(),
            signing_key: chat.signing_key.clone(),
        });
    }

    fn safety_changed(&self, s: &Safety) -> bool {
        self.known.changed(&s.user_id, &s.public_key, &s.signing_key)
    }

    /// The codes are the same: this computer trusts the user's new key.
    fn confirm_safety(&mut self) {
        let Some(s) = self.safety.take() else { return };
        if self.safety_changed(&s) {
            self.known.accept(&s.user_id, &s.public_key, &s.signing_key);
            self.key_changed.remove(&s.user_id);
            crate::known::save(self.own_id(), &self.known);
        }
    }

    pub(super) fn safety_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y' | 'Y') => self.confirm_safety(),
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.safety = None,
            KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => self.safety = None,
            _ => {}
        }
    }

    pub(super) fn safety_mouse(&mut self, ev: MouseEvent) {
        if !matches!(ev.kind, MouseEventKind::Down(_)) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::SafetyConfirm) => self.confirm_safety(),
            Some(Zone::Safety) => {}
            _ => self.safety = None,
        }
    }

    pub(super) fn draw_safety(&mut self, buf: &mut Buffer) {
        let Some(s) = &self.safety else { return };
        let Some(u) = &self.user else { return };
        let p = &self.pal;
        let w = (self.width as usize).saturating_sub(4).min(60);
        let inner = w.saturating_sub(4);
        let name = sanitize(&s.username);
        let changed = self.safety_changed(s);
        let own = crypto::public_key_of(&u.private_key);
        // Over both keys of each, once both have a signing key.
        let code = if s.signing_key.is_empty() {
            crypto::safety_code(&own, &s.public_key)
        } else {
            crypto::safety_code_v2(&own, &crypto::signing_key_of(&u.private_key), &s.public_key, &s.signing_key)
        };
        let mut body = Para::default();
        match code {
            Err(e) => body.push(self.seg(clip(&e.to_string(), inner), p.danger)),
            Ok(code) => {
                body.blank();
                body.push(center(vec![self.bold(code[..4].join("  "), p.accent)], inner));
                body.push(center(vec![self.bold(code[4..].join("  "), p.accent)], inner));
                body.blank();
            }
        }
        body.blank();
        body.wrapped(
            &format!(
                "Compare it with the code @{name} sees for this chat, in person or over another app. If both are the same, your messages are readable only by the two of you."
            ),
            inner,
            |l| self.seg(l, p.text),
        );
        if changed {
            body.blank();
            body.wrapped(
                &format!(
                    "The security key of @{name} has changed. That happens when they set up encryption again, but it can also mean someone is trying to read the chat. Write only after you have compared the codes."
                ),
                inner,
                |l| self.seg(l, p.danger),
            );
            body.blank();
            body.push_zone(self.button("The codes are the same (y)", inner, true), Zone::SafetyConfirm);
        }
        body.blank();
        body.push(self.button("Close (Esc)", inner, false));
        let title = format!("{}Safety code with @{name}", if changed { "! " } else { "" });
        let para = self.boxed(&clip(&title, w.saturating_sub(6)), body, w);
        self.overlay(buf, &para, Some(Zone::Safety));
    }

    // --- copying ---

    /// Into the system clipboard, or through the terminal (OSC 52) where
    /// there is none, e.g. over SSH.
    pub(super) fn copy_text(&mut self, text: &str) -> bool {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        if let Some(c) = &mut self.clipboard
            && c.set_text(text.to_owned()).is_ok()
        {
            return true;
        }
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(text);
        let mut out = std::io::stdout();
        std::io::Write::write_all(&mut out, format!("\x1b]52;c;{encoded}\x07").as_bytes()).is_ok()
            && std::io::Write::flush(&mut out).is_ok()
    }

    /// A secret (the OstrichID): copied, and taken out of the clipboard a
    /// minute later if it is still there.
    pub(super) fn copy_secret(&mut self, text: String, toast: &str) {
        if !self.copy_text(&text) {
            return self.show_toast("Couldn't copy", true);
        }
        self.show_toast(toast, false);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let _ = tx.send(super::Msg::Apply(Box::new(move |app: &mut App| {
                if let Some(c) = &mut app.clipboard
                    && c.get_text().is_ok_and(|now| now == text)
                {
                    let _ = c.set_text(String::new());
                }
            })));
        });
    }
}

/// A line for one emoji's reactions: "👍 2".
pub fn reaction_label(emoji: &str, count: usize) -> String {
    if count > 1 { format!("{emoji} {count}") } else { emoji.to_owned() }
}
