//! The chats list: search over chats and saved messages, starting a chat by
//! @username, opening a pasted link, unread counts, "typing…", the chat's
//! menu.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{Chat, Message};
use ostrich_core::crypto::Decrypted;
use ostrich_core::links::{Link, parse_link};
use ostrich_core::payload;
use ostrich_core::show;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::auth::{clean_username, valid_username};
use super::frame::{Para, row};
use super::realtime::later;
use super::{App, Pane, Zone};
use crate::input::Input;
use crate::text::{clip, one_line, sanitize};
use crate::when;

/// Lines of a chat in the list: name, preview, space.
const ROW_HEIGHT: u16 = 3;
/// Above the rows: the title (or the search) and the rule.
const HEADER_HEIGHT: u16 = 2;
const MAX_MATCHES: usize = 30;

/// A message found by the search.
#[derive(Clone)]
pub struct Match {
    pub chat: Chat,
    pub message: Message,
    pub text: String,
}

pub struct ListState {
    /// The highlighted row and the first row shown.
    pub cursor: usize,
    pub top: usize,
    pub searching: bool,
    pub search: Input,
    /// Starting a chat with the searched @username.
    pub starting: bool,
    pub matches: Vec<Match>,
}

impl ListState {
    pub fn new() -> ListState {
        ListState {
            cursor: 0,
            top: 0,
            searching: false,
            // Long enough for a pasted link.
            search: Input::new("Search, @username or a link", 200),
            starting: false,
            matches: Vec::new(),
        }
    }

    /// The search text, without "@", in lower case.
    fn query(&self) -> String {
        clean_username(&self.search.value()).to_lowercase()
    }
}

/// A row: a chat, the offer to start one with the searched name, a pasted
/// link to open, or a message found by the search.
#[derive(Clone)]
pub enum ListRow {
    Chat(usize),
    Start(String),
    Link(Link),
    Found(usize),
}

impl App {
    pub(super) fn list_rows(&self) -> Vec<ListRow> {
        let value = self.list.search.value();
        if let Some(link) = parse_link(&value) {
            return vec![ListRow::Link(link)];
        }
        let query = self.list.query();
        let mut rows = Vec::new();
        if self.can_start_chat(&query) {
            rows.push(ListRow::Start(query.clone()));
        }
        for (i, chat) in self.chats.iter().enumerate() {
            if query.is_empty() || self.list_title(chat).to_lowercase().contains(&query) {
                rows.push(ListRow::Chat(i));
            }
        }
        rows.extend((0..self.list.matches.len()).map(ListRow::Found));
        rows
    }

    /// The search is a username that is not in the list yet.
    fn can_start_chat(&self, query: &str) -> bool {
        let Some(u) = &self.user else { return false };
        valid_username(query)
            && !query.eq_ignore_ascii_case(&u.account.username)
            && !self
                .chats
                .iter()
                .any(|c| c.kind == "direct" && c.username.eq_ignore_ascii_case(query))
    }

    pub(super) fn selected_chat_id(&self) -> Option<String> {
        match self.list_rows().get(self.list.cursor) {
            Some(ListRow::Chat(i)) => Some(self.chats[*i].id.clone()),
            _ => None,
        }
    }

    /// The cursor on the chat (if it is listed).
    pub(super) fn select_chat(&mut self, chat_id: Option<&str>) {
        let rows = self.list_rows();
        if let Some(id) = chat_id
            && let Some(at) = rows.iter().position(|r| matches!(r, ListRow::Chat(i) if self.chats[*i].id == id))
        {
            self.list.cursor = at;
            return;
        }
        self.list.cursor = self.list.cursor.min(rows.len().saturating_sub(1));
    }

    fn move_list_cursor(&mut self, delta: isize) {
        let n = self.list_rows().len();
        if n == 0 {
            return;
        }
        self.list.cursor = (self.list.cursor as isize + delta).clamp(0, n as isize - 1) as usize;
    }

    /// How many rows fit.
    fn visible_rows(&self) -> usize {
        (self.inner_height().saturating_sub(HEADER_HEIGHT) / ROW_HEIGHT).max(1) as usize
    }

    /// Keeps the cursor on screen.
    fn scroll_list(&mut self) {
        let n = self.visible_rows();
        let l = &mut self.list;
        if l.cursor < l.top {
            l.top = l.cursor;
        }
        if l.cursor >= l.top + n {
            l.top = l.cursor + 1 - n;
        }
        let rows = self.list_rows().len();
        self.list.top = self.list.top.min(rows.saturating_sub(n));
    }

    pub(super) fn start_search(&mut self, prefix: &str) {
        self.focus_list();
        self.list.searching = true;
        self.list.search.set(prefix);
        self.list.cursor = 0;
        self.list_search_changed();
    }

    pub(super) fn stop_search(&mut self) {
        self.list.matches.clear();
        self.list.searching = false;
        self.list.search.clear();
        self.list.cursor = 0;
        let open = self.chat.as_ref().map(|c| c.id.clone());
        self.select_chat(open.as_deref());
    }

    /// The focus on the list (for its search).
    pub(super) fn focus_list(&mut self) {
        self.focus = Pane::List;
    }

    pub(super) fn list_search_changed(&mut self) {
        self.list.cursor = 0;
        self.list.top = 0;
        self.list.matches = self.search_messages(&self.list.search.value());
    }

    /// Messages with the text, newest first: what this computer has (the
    /// server cannot search, the messages are encrypted): the open chat and,
    /// in a remembered session, each chat's saved history.
    fn search_messages(&self, query: &str) -> Vec<Match> {
        let needle = query.trim().to_lowercase();
        let Some(me) = self.me() else { return Vec::new() };
        if needle.chars().count() < 2 {
            return Vec::new();
        }
        let mut found = Vec::new();
        for chat in &self.chats {
            let messages = match &self.chat {
                Some(c) if c.id == chat.id => c.messages.clone(),
                _ => self.cached_messages(&chat.id).unwrap_or_default(),
            };
            for m in messages {
                if m.kind == "system" {
                    continue;
                }
                let Decrypted::Ok(plain) = show::decrypt(&me.in_chat(chat), chat, &m.id, &m.sender_id, &m.content) else {
                    continue;
                };
                let p = me.letter(&m.id, payload::decode_payload(&plain));
                let mut text = ostrich_core::markup::plain(&p.text).trim().to_owned();
                if text.is_empty() {
                    text = show::attachments_label(&p.attachments);
                }
                if text.to_lowercase().contains(&needle) {
                    found.push(Match {
                        chat: chat.clone(),
                        message: m,
                        text,
                    });
                }
            }
        }
        found.sort_by(|a, b| b.message.created_at.cmp(&a.message.created_at));
        found.truncate(MAX_MATCHES);
        found
    }

    pub(super) fn list_key(&mut self, key: KeyEvent) {
        self.list_key_inner(key);
        self.scroll_list();
    }

    fn list_key_inner(&mut self, key: KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if self.list.searching {
            match key.code {
                KeyCode::Esc => self.stop_search(),
                KeyCode::Up => self.move_list_cursor(-1),
                KeyCode::Down => self.move_list_cursor(1),
                KeyCode::Enter => self.activate_row(),
                _ => {
                    let before = self.list.search.value();
                    self.list.search.key(&key);
                    if self.list.search.value() != before {
                        self.list_search_changed();
                    }
                }
            }
            return;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_list_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_list_cursor(1),
            KeyCode::Home | KeyCode::Char('g') => self.list.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.move_list_cursor(self.chats.len() as isize),
            KeyCode::PageUp => self.move_list_cursor(-(self.visible_rows() as isize)),
            KeyCode::PageDown => self.move_list_cursor(self.visible_rows() as isize),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.activate_row(),
            KeyCode::Char('/') => self.start_search(""),
            KeyCode::Char('n') if !shift => self.start_search("@"),
            KeyCode::Char('N') => self.new_group(),
            KeyCode::Char('v') => self.open_saved(),
            KeyCode::Char('m' | '.') => {
                if let Some(ListRow::Chat(i)) = self.list_rows().get(self.list.cursor) {
                    let chat = self.chats[*i].clone();
                    self.open_chat_menu(&chat, false);
                }
            }
            KeyCode::Char('t') => self.toggle_theme(),
            KeyCode::Char('s') => self.open_settings(),
            KeyCode::Tab => {
                if self.settings.is_some() {
                    self.focus = Pane::Settings;
                } else if self.chat.is_some() {
                    self.focus = Pane::Chat;
                }
            }
            KeyCode::Char('q') => self.quit = true,
            _ => {}
        }
    }

    /// Opens the chosen chat, or starts the one offered.
    fn activate_row(&mut self) {
        let Some(row) = self.list_rows().get(self.list.cursor).cloned() else {
            return;
        };
        match row {
            ListRow::Link(link) => {
                self.stop_search();
                self.open_link(link);
            }
            ListRow::Found(i) => {
                let found = self.list.matches[i].clone();
                self.stop_search();
                self.open_chat(&found.chat);
                self.show_message(&found.message.id);
            }
            ListRow::Start(name) => self.start_chat(name),
            ListRow::Chat(i) => {
                let chat = self.chats[i].clone();
                if self.list.searching {
                    self.stop_search();
                }
                self.open_chat(&chat);
            }
        }
    }

    /// A pasted link: a profile starts a chat; joining groups by invite
    /// comes with the groups' screens.
    pub(super) fn open_link(&mut self, link: Link) {
        match link {
            Link::User(name) => {
                if let Some(chat) = self
                    .chats
                    .iter()
                    .find(|c| c.kind == "direct" && c.username.eq_ignore_ascii_case(&name))
                    .cloned()
                {
                    return self.open_chat(&chat);
                }
                self.start_chat(name.to_lowercase());
            }
            Link::Join(token) => self.open_invite(token),
        }
    }

    pub(super) fn start_chat(&mut self, username: String) {
        if self.list.starting {
            return;
        }
        self.list.starting = true;
        self.with_client(
            move |c| async move {
                let made = c.create_chat(&username).await?;
                let id = made.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                Ok::<_, ostrich_core::api::ApiError>((id, c.chats().await?))
            },
            |app, result| {
                app.list.starting = false;
                match result {
                    Err(e) => app.fail(&e),
                    Ok((id, chats)) => {
                        app.set_chats(chats);
                        app.stop_search();
                        if let Some(chat) = app.chat_by_id(&id).cloned() {
                            app.open_chat(&chat);
                        }
                    }
                }
            },
        );
    }

    /// Saved messages: made on first use.
    pub(super) fn open_saved(&mut self) {
        self.with_client(
            |c| async move {
                let id = c.open_saved_chat().await?;
                Ok::<_, ostrich_core::api::ApiError>((id, c.chats().await?))
            },
            |app, result| match result {
                Err(e) => app.fail(&e),
                Ok((id, chats)) => {
                    app.set_chats(chats);
                    if let Some(chat) = app.chat_by_id(&id).cloned() {
                        app.open_chat(&chat);
                    }
                }
            },
        );
    }

    /// True if the list took the event.
    pub(super) fn list_mouse(&mut self, ev: MouseEvent) -> bool {
        if !self.showing_list() {
            return false;
        }
        let zones = self.zones_at(ev.column, ev.row);
        let wheel = match ev.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => 0,
        };
        if wheel != 0 {
            if zones.contains(&Zone::ListRows) {
                self.move_list_cursor(wheel);
                self.scroll_list();
                return true;
            }
            return false;
        }
        let MouseEventKind::Down(button) = ev.kind else { return false };
        for zone in zones {
            match zone {
                Zone::ListNew if button == MouseButton::Left => self.start_search("@"),
                Zone::ListSearch if button == MouseButton::Left => {
                    if !self.list.searching {
                        self.start_search("");
                    }
                    self.focus = Pane::List;
                }
                Zone::ListRow(i) => {
                    self.list.cursor = i;
                    if button == MouseButton::Right {
                        if let Some(ListRow::Chat(c)) = self.list_rows().get(i) {
                            let chat = self.chats[*c].clone();
                            self.open_chat_menu(&chat, false);
                        }
                    } else {
                        self.activate_row();
                    }
                }
                _ => continue,
            }
            return true;
        }
        false
    }

    // --- view ---

    /// The name in the list and the chat's header: "# group" for groups.
    pub(super) fn list_title(&self, chat: &Chat) -> String {
        match chat.kind.as_str() {
            "group" => format!("# {}", self.chat_name(chat)),
            _ => self.chat_name(chat),
        }
    }

    pub(super) fn draw_list(&mut self, buf: &mut Buffer, area: Rect) {
        let w = area.width as usize;
        let mut para = Para::default();
        if self.list.searching {
            para.push_zone(self.seg(" / ", self.pal.accent), Zone::ListSearch);
        } else {
            let mut title = vec![self.bold(" Chats", self.pal.text)];
            let unread = self.total_unread();
            if unread > 0 {
                title.push(self.seg(format!("  {unread} unread"), self.pal.muted));
            }
            let line = row(title, vec![self.seg(" + ", self.pal.accent)], w);
            para.push_zone(line, Zone::ListSearch);
            para.zones.push((0, w.saturating_sub(3) as u16, 3, Zone::ListNew));
        }
        para.push(self.seg("─".repeat(w), self.pal.line));
        self.place(buf, &para, area.x, area.y, area.width, 2);
        if self.list.searching {
            let field = Rect::new(area.x + 3, area.y, area.width.saturating_sub(4), 1);
            let st = super::frame::style(self.pal.text, self.pal.bg);
            let muted = super::frame::style(self.pal.muted, self.pal.bg);
            let cursor = super::frame::style(self.pal.accent, self.pal.bg);
            self.list.search.draw(buf, field, st, muted, cursor, self.focus == Pane::List);
        }

        let rows_area = Rect::new(
            area.x,
            area.y + HEADER_HEIGHT,
            area.width,
            area.height.saturating_sub(HEADER_HEIGHT),
        );
        self.zones.push((rows_area, Zone::ListRows));
        let rows = self.list_rows();
        let mut body = Para::default();
        let muted = |app: &App, s: String| app.seg(clip(&s, w), app.pal.muted);
        if !self.chats_loaded {
            body.blank();
            body.push(muted(self, " Loading chats…".into()));
        } else if rows.is_empty() && !self.list.query().is_empty() {
            body.blank();
            body.push(muted(self, format!(" Nothing matches “{}”", sanitize(&self.list.search.value()))));
        } else if rows.is_empty() {
            let name = self.user.as_ref().map(|u| sanitize(&u.account.username)).unwrap_or_default();
            body.blank();
            body.push(self.bold(" No chats yet", self.pal.text));
            body.blank();
            body.push(muted(self, " Press n and type a @username,".into()));
            body.push(muted(self, format!(" or share yours: @{name}")));
        } else {
            let end = (self.list.top + self.visible_rows()).min(rows.len());
            for (i, r) in rows.iter().enumerate().take(end).skip(self.list.top) {
                let lines = self.list_row(r, i == self.list.cursor, w);
                for line in lines {
                    body.push_zone(line, Zone::ListRow(i));
                }
            }
        }
        // Rows are clickable across the whole width.
        for z in &mut body.zones {
            z.2 = area.width;
        }
        self.place(buf, &body, rows_area.x, rows_area.y, rows_area.width, rows_area.height);
    }

    /// One row: two lines and a space. The bar on the left marks what the
    /// keys act on (the row while the list has the focus) or the open chat.
    fn list_row(&self, r: &ListRow, cursor: bool, w: usize) -> Vec<Line<'static>> {
        let p = &self.pal;
        let open_id = self.chat.as_ref().map(|c| c.id.as_str());
        let is_open = matches!(r, ListRow::Chat(i) if Some(self.chats[*i].id.as_str()) == open_id);
        let list_focused = self.focus == Pane::List || !self.wide();
        let marked = cursor && list_focused || is_open && !list_focused;
        let (bar, name_fg) = if marked {
            (self.seg("▌", p.accent), p.accent)
        } else if is_open {
            (self.seg("▏", p.muted), p.text)
        } else {
            (self.seg(" ", p.bg), p.text)
        };
        let inner = w.saturating_sub(3);
        let two = |l1: Vec<Span<'static>>, r1: Vec<Span<'static>>, l2: Vec<Span<'static>>, r2: Vec<Span<'static>>| {
            let line = |l, r| {
                let mut spans = vec![bar.clone(), Span::raw(" ")];
                spans.extend(row(l, r, inner).spans);
                Line::from(spans)
            };
            vec![line(l1, r1), line(l2, r2), Line::default()]
        };
        match r {
            ListRow::Link(link) => {
                let (label, sub) = match link {
                    Link::User(name) => (format!("Open @{name}'s profile"), "Start a chat with them"),
                    Link::Join(_) => ("Open the group invite".to_owned(), "Ask to join; an admin lets you in"),
                };
                two(
                    vec![self.bold(clip(&label, inner), name_fg)],
                    vec![],
                    vec![self.seg(clip(sub, inner), p.muted)],
                    vec![],
                )
            }
            ListRow::Start(name) => {
                let sub = if self.list.starting {
                    "Starting…"
                } else {
                    "Find this user by their exact username"
                };
                two(
                    vec![self.bold(clip(&format!("Start a chat with @{name}"), inner), name_fg)],
                    vec![],
                    vec![self.seg(clip(sub, inner), p.muted)],
                    vec![],
                )
            }
            ListRow::Found(i) => {
                let found = &self.list.matches[*i];
                let who = if found.message.sender_id == found.chat.own_id(self.own_id()) {
                    "you: ".to_owned()
                } else if found.chat.keyed() {
                    format!("{}: ", sanitize(&found.message.sender_username))
                } else {
                    String::new()
                };
                two(
                    vec![self.bold(clip(&sanitize(&self.list_title(&found.chat)), inner.saturating_sub(8)), name_fg)],
                    vec![self.seg(when::chat_date(&found.message.created_at), p.muted)],
                    vec![self.seg(clip(&one_line(&sanitize(&format!("{who}{}", found.text))), inner), p.muted)],
                    vec![],
                )
            }
            ListRow::Chat(i) => self.chat_row(&self.chats[*i], marked, name_fg, two),
        }
    }

    fn chat_row(
        &self,
        chat: &Chat,
        marked: bool,
        name_fg: ratatui::style::Color,
        two: impl Fn(Vec<Span<'static>>, Vec<Span<'static>>, Vec<Span<'static>>, Vec<Span<'static>>) -> Vec<Line<'static>>,
    ) -> Vec<Line<'static>> {
        let p = &self.pal;
        let unread = chat.unread_count > 0;
        let name = sanitize(&self.list_title(chat));
        let mut left1 = Vec::new();
        let distrusted = if chat.kind == "group" {
            self.distrusted.contains(&chat.id)
        } else {
            self.key_changed.contains(&chat.user_id)
        };
        if distrusted {
            left1.push(self.bold("! ", p.danger));
        }
        left1.push(if unread || marked {
            self.bold(name, name_fg)
        } else {
            self.seg(name, name_fg)
        });

        // The time of the last message, ticks for one's own.
        let last = chat.last_message.as_ref();
        let stamp = last.map_or(chat.created_at.as_str(), |l| l.created_at.as_str());
        let time_fg = if unread && !chat.muted { p.accent } else { p.muted };
        let own_id = chat.own_id(self.own_id()).to_owned();
        let own = last.is_some_and(|l| l.sender_id == own_id);
        let mut right1 = Vec::new();
        if own && chat.kind != "saved" {
            right1.push(self.ticks(chat, &last.unwrap().created_at));
            right1.push(Span::raw(" "));
        }
        right1.push(self.seg(when::chat_date(stamp), time_fg));

        let draft = self.drafts.get(&chat.id).filter(|d| !d.trim().is_empty());
        let open = self.chat.as_ref().is_some_and(|c| c.id == chat.id);
        let preview: Vec<Span<'static>> = if !self.typing_in(&chat.id).is_empty() {
            vec![self.seg("typing…", p.accent)]
        } else if let (Some(d), false) = (draft, open) {
            vec![self.seg("Draft: ", p.danger), self.seg(one_line(&sanitize(d)), p.muted)]
        } else if let Some(l) = last {
            if l.kind == "system" {
                let text = self.me().map(|me| show::preview(&me, chat)).unwrap_or_default();
                return two(
                    left1,
                    right1,
                    vec![self.italic(one_line(&sanitize(&text)), p.muted)],
                    self.badges(chat),
                );
            }
            let text = self.me().map(|me| show::summary(&me, chat, l)).unwrap_or_default();
            let who = if chat.kind == "saved" {
                String::new()
            } else if own {
                "you: ".into()
            } else if chat.keyed() {
                format!("{}: ", sanitize(&l.sender_username))
            } else {
                String::new()
            };
            vec![self.seg(format!("{who}{}", one_line(&sanitize(&text))), p.muted)]
        } else {
            vec![self.italic("No messages yet", p.muted)]
        };
        two(left1, right1, preview, self.badges(chat))
    }

    /// Mentions, people asking to join, the unread count (muted ones dim),
    /// and the chat's marks.
    fn badges(&self, chat: &Chat) -> Vec<Span<'static>> {
        let p = &self.pal;
        let unread = chat.unread_count > 0;
        let mut badges: Vec<Span<'static>> = Vec::new();
        let mut badge = |s: Span<'static>| {
            if !badges.is_empty() {
                badges.push(Span::raw(" "));
            }
            badges.push(s);
        };
        if chat.unread_mentions > 0 {
            badge(self.bold("@", p.accent));
        }
        if chat.join_requests > 0 {
            badge(self.bold(format!("+{}", chat.join_requests), p.accent));
        }
        if unread {
            let count = if chat.unread_count > 99 {
                "99+".to_owned()
            } else {
                chat.unread_count.to_string()
            };
            badge(if chat.muted {
                self.seg(count, p.muted)
            } else {
                self.bold(count, p.accent)
            });
        }
        if chat.pinned {
            badge(self.seg("pinned", p.muted));
        }
        if chat.muted {
            badge(self.seg("muted", p.muted));
        }
        if chat.blocked_by_me {
            badge(self.seg("blocked", p.danger));
        }
        badges
    }

    /// ✓ sent, ✓✓ read by the other member (if they share read receipts).
    pub(super) fn ticks(&self, chat: &Chat, created_at: &str) -> Span<'static> {
        let read = chat.peer_last_read_at.is_some() && !later(Some(created_at), chat.peer_last_read_at.as_deref());
        if read {
            self.seg("✓✓", self.pal.accent)
        } else {
            self.seg("✓", self.pal.muted)
        }
    }
}
