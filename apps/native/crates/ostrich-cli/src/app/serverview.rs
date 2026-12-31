//! "What the server sees" of a chat or a message, over the screen: the rows
//! the server keeps (fetched when opened), next to what stays inside the
//! encryption. The rows are the core's, as the desktop app shows them.

use crossterm::event::{KeyCode, KeyEvent, MouseEvent, MouseEventKind};
use ostrich_core::api::{Chat, Message};
use ostrich_core::payload::Payload;
use ostrich_core::server_view::{self, IP_NOTE, REACTIONS_NOTE, Row};
use ratatui::buffer::Buffer;
use ratatui::text::Line;

use super::frame::Para;
use super::{App, Zone};
use crate::text::{clip, sanitize, wrap};

pub struct ServerView {
    chat: bool,
    room: bool,
    loading: bool,
    err: String,
    rows: Vec<Row>,
    hidden: Vec<String>,
    scroll: usize,
}

impl App {
    /// Of the chat, or of one of its messages.
    pub(super) fn open_server_view(&mut self, chat: &Chat, message: Option<&Message>) {
        let payload: Option<Payload> = message.and_then(|m| self.me().and_then(|me| ostrich_core::show::payload_of(&me, chat, m)));
        self.server_view = Some(ServerView {
            chat: message.is_none(),
            room: chat.kind == "room",
            loading: true,
            err: String::new(),
            rows: Vec::new(),
            hidden: Vec::new(),
            scroll: 0,
        });
        let (chat_id, message_id) = (chat.id.clone(), message.map(|m| m.id.clone()));
        self.with_client(
            move |client| async move {
                match &message_id {
                    Some(id) => client.message_server_view(&chat_id, id).await,
                    None => client.chat_server_view(&chat_id).await,
                }
            },
            move |app, result| {
                let Some(v) = &mut app.server_view else { return };
                v.loading = false;
                match result {
                    Err(e) => v.err = super::error_text(&e),
                    Ok(view) if v.chat => {
                        v.rows = server_view::chat_rows(&view);
                        v.hidden = server_view::hidden_of_chat(&view);
                    }
                    Ok(view) => {
                        v.rows = server_view::message_rows(&view, false);
                        v.hidden = server_view::hidden_of_message(&view, payload.as_ref());
                    }
                }
                if v.room {
                    v.hidden.clear();
                }
            },
        );
    }

    pub(super) fn server_view_key(&mut self, key: KeyEvent) {
        let page = (self.height as usize / 2).max(1) as isize;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_server_view(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_server_view(1),
            KeyCode::PageUp => self.scroll_server_view(-page),
            KeyCode::PageDown => self.scroll_server_view(page),
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('s') => self.server_view = None,
            _ => {}
        }
    }

    pub(super) fn server_view_mouse(&mut self, ev: MouseEvent) {
        match ev.kind {
            MouseEventKind::ScrollUp => self.scroll_server_view(-1),
            MouseEventKind::ScrollDown => self.scroll_server_view(1),
            MouseEventKind::Down(_) => {
                let zones = self.zones_at(ev.column, ev.row);
                if zones.contains(&Zone::ServerViewClose) || !zones.contains(&Zone::ServerView) {
                    self.server_view = None;
                }
            }
            _ => {}
        }
    }

    fn server_view_width(&self) -> (usize, usize) {
        let w = (self.width as usize).saturating_sub(4).min(72);
        (w, w.saturating_sub(4))
    }

    /// The card's lines that fit above its close button.
    fn server_view_room(&self) -> usize {
        (self.height as usize).saturating_sub(6).max(3)
    }

    fn scroll_server_view(&mut self, delta: isize) {
        let (_, inner) = self.server_view_width();
        let lines = self.server_view_lines(inner).len();
        let room = self.server_view_room();
        if let Some(v) = &mut self.server_view {
            let max = lines.saturating_sub(room);
            v.scroll = (v.scroll as isize + delta).clamp(0, max as isize) as usize;
        }
    }

    fn server_view_lines(&self, inner: usize) -> Vec<Line<'static>> {
        let Some(v) = &self.server_view else { return Vec::new() };
        let p = &self.pal;
        let about = if v.chat {
            "This chat exactly as the server stores it, fetched from it just now."
        } else {
            "This message exactly as the server stores it, fetched from it just now."
        };
        let mut lines = vec![Line::default()];
        let said = |lines: &mut Vec<Line<'static>>, text: &str, fg| {
            for l in wrap(text, inner) {
                lines.push(Line::from(self.seg(l, fg)));
            }
        };
        said(&mut lines, about, p.muted);
        lines.push(Line::default());
        if v.loading {
            lines.push(Line::from(self.seg("Loading…", p.muted)));
            return lines;
        }
        if !v.err.is_empty() {
            said(&mut lines, &v.err, p.danger);
            return lines;
        }
        lines.push(Line::from(self.bold("The server knows", p.accent)));
        for row in &v.rows {
            let (label, fg) = if row.readable {
                (format!("{} · readable", row.label), p.danger)
            } else {
                (row.label.clone(), p.muted)
            };
            lines.push(Line::from(self.seg(clip(&label, inner), fg)));
            for l in wrap(&sanitize(&row.value), inner.saturating_sub(2)) {
                lines.push(Line::from(self.seg(format!("  {l}"), p.text)));
            }
        }
        if !v.hidden.is_empty() {
            lines.push(Line::default());
            lines.push(Line::from(self.bold("Only the chat can read", p.accent)));
            for item in &v.hidden {
                for (i, l) in wrap(item, inner.saturating_sub(3)).into_iter().enumerate() {
                    let lead = if i == 0 {
                        self.seg(" · ", p.online)
                    } else {
                        self.seg("   ", p.text)
                    };
                    lines.push(Line::from(vec![lead, self.seg(l, p.text)]));
                }
            }
        }
        lines.push(Line::default());
        if v.rows.iter().any(|r| r.readable) {
            said(&mut lines, REACTIONS_NOTE, p.muted);
        }
        said(&mut lines, IP_NOTE, p.muted);
        lines
    }

    pub(super) fn draw_server_view(&mut self, buf: &mut Buffer) {
        let Some(scroll) = self.server_view.as_ref().map(|v| v.scroll) else {
            return;
        };
        let (w, inner) = self.server_view_width();
        let mut lines = self.server_view_lines(inner);
        let room = self.server_view_room();
        if lines.len() > room {
            let top = scroll.min(lines.len() - room);
            lines = lines[top..top + room - 1].to_vec();
            lines.push(Line::from(self.seg(clip("↑↓ scroll", inner), self.pal.muted)));
        }
        let mut body = Para { lines, zones: Vec::new() };
        body.blank();
        body.push_zone(self.seg("Esc close", self.pal.muted), Zone::ServerViewClose);
        let para = self.boxed("What the server sees", body, w);
        self.overlay(buf, &para, Some(Zone::ServerView));
    }
}
