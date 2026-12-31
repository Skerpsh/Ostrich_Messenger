//! The main screen's frame: a box around everything with "Ostrich" and the
//! user in its top line, the chats list and the open chat side by side
//! split by a line (one at a time in a narrow terminal), and under the box
//! one line of key hints (or a message). Also the pieces every screen is
//! drawn with: lines of styled text, framed boxes, windows over the screen.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::{App, Conn, Stage, Zone};
use crate::text::{clip, sanitize, width, wrap};

pub fn style(fg: Color, bg: Color) -> Style {
    Style::default().fg(fg).bg(bg)
}

impl App {
    pub fn seg(&self, text: impl Into<String>, fg: Color) -> Span<'static> {
        Span::styled(text.into(), style(fg, self.pal.bg))
    }

    pub fn bold(&self, text: impl Into<String>, fg: Color) -> Span<'static> {
        Span::styled(text.into(), style(fg, self.pal.bg).add_modifier(Modifier::BOLD))
    }

    pub fn italic(&self, text: impl Into<String>, fg: Color) -> Span<'static> {
        Span::styled(text.into(), style(fg, self.pal.bg).add_modifier(Modifier::ITALIC))
    }
}

pub fn line_width(line: &Line) -> usize {
    line.spans.iter().map(|s| width(&s.content)).sum()
}

/// `left` and `right` on one line of `w` cells; the left one is cut when
/// both do not fit.
pub fn row(left: Vec<Span<'static>>, right: Vec<Span<'static>>, w: usize) -> Line<'static> {
    let rw: usize = right.iter().map(|s| width(&s.content)).sum();
    let mut spans = Vec::new();
    let mut used = 0;
    let room = w.saturating_sub(if rw > 0 { rw + 1 } else { 0 });
    for s in left {
        let sw = width(&s.content);
        if used + sw > room {
            let cut = clip(&s.content, room - used);
            used += width(&cut);
            spans.push(Span::styled(cut, s.style));
            break;
        }
        used += sw;
        spans.push(s);
    }
    if rw > 0 {
        spans.push(Span::raw(" ".repeat(w.saturating_sub(used + rw))));
        spans.extend(right);
    }
    Line::from(spans)
}

/// Lines of text with the places a click hits.
#[derive(Default)]
pub struct Para {
    pub lines: Vec<Line<'static>>,
    /// Line, from where, how wide, what.
    pub zones: Vec<(usize, u16, u16, Zone)>,
}

impl Para {
    pub fn push(&mut self, line: impl Into<Line<'static>>) {
        self.lines.push(line.into());
    }

    pub fn blank(&mut self) {
        self.lines.push(Line::default());
    }

    /// A line that is clickable as a whole.
    pub fn push_zone(&mut self, line: impl Into<Line<'static>>, zone: Zone) {
        let line = line.into();
        let w = line_width(&line) as u16;
        self.zones.push((self.lines.len(), 0, w.max(1), zone));
        self.lines.push(line);
    }

    /// A line of parts, some clickable.
    pub fn push_parts(&mut self, parts: Vec<(Span<'static>, Option<Zone>)>) {
        let mut x = 0u16;
        let mut spans = Vec::new();
        for (span, zone) in parts {
            let w = width(&span.content) as u16;
            if let Some(z) = zone {
                self.zones.push((self.lines.len(), x, w, z));
            }
            x += w;
            spans.push(span);
        }
        self.lines.push(Line::from(spans));
    }

    pub fn wrapped(&mut self, text: &str, w: usize, span: impl Fn(String) -> Span<'static>) {
        for part in wrap(text, w) {
            self.push(span(part));
        }
    }

    pub fn width(&self) -> usize {
        self.lines.iter().map(line_width).max().unwrap_or(0)
    }

    /// Takes empty lines out (from the bottom up) until it is at most `h`
    /// lines tall, for short terminals.
    pub fn squeeze(&mut self, h: usize) {
        let mut i = self.lines.len().saturating_sub(2);
        while self.lines.len() > h && i > 0 {
            let empty = self.lines[i].spans.iter().all(|s| s.content.trim_matches([' ', '│']).is_empty());
            if empty && !self.zones.iter().any(|z| z.0 == i) {
                self.lines.remove(i);
                for z in &mut self.zones {
                    if z.0 > i {
                        z.0 -= 1;
                    }
                }
            }
            i -= 1;
        }
    }
}

impl App {
    /// The lines in a frame titled `title`, `w` cells wide.
    pub fn boxed(&self, title: &str, body: Para, w: usize) -> Para {
        let line = |s: String| self.seg(s, self.pal.line);
        let inner = w.saturating_sub(4);
        let mut out = Para::default();
        if title.is_empty() {
            out.push(line(format!("┌{}┐", "─".repeat(w.saturating_sub(2)))));
        } else {
            let title = clip(title, w.saturating_sub(6));
            out.push(Line::from(vec![
                line("┌ ".into()),
                self.bold(title.clone(), self.pal.text),
                line(format!(" {}┐", "─".repeat(w.saturating_sub(4 + width(&title))))),
            ]));
        }
        for (i, l) in body.lines.into_iter().enumerate() {
            let used = line_width(&l);
            let mut spans = vec![line("│ ".into())];
            spans.extend(l.spans);
            spans.push(Span::styled(
                " ".repeat(inner.saturating_sub(used)),
                style(self.pal.text, self.pal.bg),
            ));
            spans.push(line(" │".into()));
            out.lines.push(Line::from(spans));
            let _ = i;
        }
        out.zones = body.zones.into_iter().map(|(l, x, zw, z)| (l + 1, x + 2, zw, z)).collect();
        out.push(line(format!("└{}┘", "─".repeat(w.saturating_sub(2)))));
        out
    }

    /// Draws `para` at (x, y), its lines cut at `w`, and keeps its zones.
    pub fn place(&mut self, buf: &mut Buffer, para: &Para, x: u16, y: u16, w: u16, h: u16) {
        for (i, line) in para.lines.iter().enumerate().take(h as usize) {
            buf.set_line(x, y + i as u16, line, w);
        }
        for (l, zx, zw, z) in &para.zones {
            if (*l as u16) < h {
                self.zones
                    .push((Rect::new(x + zx, y + *l as u16, (*zw).min(w.saturating_sub(*zx)), 1), z.clone()));
            }
        }
    }

    /// A window over the middle of the screen, the screen under it cleared.
    pub fn overlay(&mut self, buf: &mut Buffer, para: &Para, zone: Option<Zone>) {
        let w = para.width().min(self.width as usize) as u16;
        let h = (para.lines.len() as u16).min(self.height);
        let x = self.width.saturating_sub(w) / 2;
        let y = self.height.saturating_sub(h) / 2;
        let area = Rect::new(x, y, w, h);
        clear(buf, area, style(self.pal.text, self.pal.bg));
        if let Some(z) = zone {
            self.zones.push((area, z));
        }
        self.place(buf, para, x, y, w, h);
    }

    /// A block in the middle of the page, with the hints on the last line.
    pub fn screen(&mut self, buf: &mut Buffer, mut para: Para, hints: &str, danger_hints: bool) {
        let area = self.height.saturating_sub(1);
        para.squeeze(area as usize);
        let w = para.width().min(self.width as usize) as u16;
        let h = (para.lines.len() as u16).min(area);
        let x = self.width.saturating_sub(w) / 2;
        let y = area.saturating_sub(h) / 2;
        self.place(buf, &para, x, y, w, h);
        let hint = self.hint_line(hints, self.width as usize, danger_hints);
        buf.set_line(0, area, &hint, self.width);
    }

    /// The bottom line: key hints, or the toast.
    pub fn hint_line(&self, hints: &str, w: usize, danger: bool) -> Line<'static> {
        if let Some((text, error, _)) = &self.toast {
            let fg = if *error { self.pal.danger } else { self.pal.online };
            return Line::from(self.seg(format!(" {}", clip(&sanitize(text), w.saturating_sub(2))), fg));
        }
        let fg = if danger { self.pal.danger } else { self.pal.muted };
        Line::from(self.seg(format!(" {}", fit_hints(hints, w.saturating_sub(2))), fg))
    }

    pub fn button(&self, label: &str, w: usize, enabled: bool) -> Line<'static> {
        let fg = if enabled { self.pal.accent } else { self.pal.muted };
        let label = if enabled { format!("[ {label} ]") } else { label.to_owned() };
        center(vec![self.bold(label, fg)], w)
    }

    /// "Ctrl+L  Log in with a QR code".
    pub fn link(&self, key: &str, label: &str, w: usize, enabled: bool) -> Line<'static> {
        let fg = if enabled { self.pal.text } else { self.pal.muted };
        Line::from(vec![
            self.seg(key.to_owned(), self.pal.accent),
            self.seg(" ".repeat(8usize.saturating_sub(width(key)).max(1)), fg),
            self.seg(clip(label, w.saturating_sub(8)), fg),
        ])
    }

    /// "[x] label".
    pub fn checkbox(&self, on: bool, label: &str) -> Line<'static> {
        Line::from(vec![
            self.seg(if on { "[x] " } else { "[ ] " }, self.pal.accent),
            self.seg(label.to_owned(), self.pal.text),
        ])
    }
}

pub fn center(spans: Vec<Span<'static>>, w: usize) -> Line<'static> {
    let used: usize = spans.iter().map(|s| width(&s.content)).sum();
    let mut out = vec![Span::raw(" ".repeat(w.saturating_sub(used) / 2))];
    out.extend(spans);
    Line::from(out)
}

pub fn clear(buf: &mut Buffer, area: Rect, style: Style) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
            buf[(x, y)].set_style(style);
        }
    }
}

/// As many of the hints (split by two spaces or more) as fit in `w`,
/// whole, the first ones first.
pub fn fit_hints(hints: &str, w: usize) -> String {
    let mut out = String::new();
    for hint in hints.split("  ").map(str::trim).filter(|h| !h.is_empty()) {
        let next = if out.is_empty() {
            hint.to_owned()
        } else {
            format!("{out}  {hint}")
        };
        if width(&next) > w {
            if out.is_empty() {
                return clip(hint, w);
            }
            break;
        }
        out = next;
    }
    out
}

/// Draws everything.
pub fn draw(app: &mut App, frame: &mut Frame) {
    let area = frame.area();
    app.width = area.width;
    app.height = area.height;
    app.zones.clear();
    let buf = frame.buffer_mut();
    clear(buf, area, style(app.pal.text, app.pal.bg));
    if area.width < 20 || area.height < 6 {
        buf.set_string(0, 0, "The terminal is too small", style(app.pal.muted, app.pal.bg));
        return;
    }
    match app.stage {
        Stage::Auth => app.draw_auth(buf),
        Stage::OstrichId => app.draw_ostrich_id(buf),
        Stage::Main => app.draw_main(buf),
    }
}

const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Anywhere",
        &[
            ("Ctrl+P", "everything that can be done here"),
            ("F1, ?", "this help"),
            ("Tab", "between the chats and the open chat"),
            ("Esc", "back, close, cancel"),
            ("Ctrl+C", "quit"),
        ],
    ),
    (
        "Chats",
        &[
            ("↑ ↓  Enter", "choose, open"),
            ("/", "search chats and messages, or paste a link"),
            ("n", "new chat by @username"),
            ("N", "new group"),
            ("v", "Saved messages"),
            ("s", "Settings"),
            ("m", "the chosen chat's menu"),
            ("t", "theme"),
        ],
    ),
    (
        "Writing",
        &[
            ("Enter", "send"),
            ("Alt+Enter", "new line"),
            ("Ctrl+F", "search in the chat"),
            ("Ctrl+K", "safety code, or the group's info"),
            ("Ctrl+A", "add a file (Ctrl+X takes the last one off)"),
            ("Ctrl+O", "the chat's menu"),
            ("↑", "in an empty field: choose a message"),
        ],
    ),
    (
        "A chosen message",
        &[
            ("r  e  d", "reply, edit, delete"),
            ("c", "copy"),
            ("1 – 8", "react"),
            ("Enter", "everything else"),
        ],
    ),
];

impl App {
    fn help_width(&self) -> usize {
        (self.width as usize).saturating_sub(4).min(64)
    }

    /// How many of the help's lines fit on the screen.
    pub fn help_room(&self) -> usize {
        (self.height as usize).saturating_sub(6).max(3)
    }

    fn help_lines(&self) -> Vec<Line<'static>> {
        let key_w = 13;
        let text_w = self.help_width().saturating_sub(4 + key_w);
        let mut lines = Vec::new();
        for (i, (title, keys)) in HELP.iter().enumerate() {
            if i > 0 {
                lines.push(Line::default());
            }
            lines.push(Line::from(self.bold(*title, self.pal.accent)));
            for (key, text) in *keys {
                for (j, part) in wrap(text, text_w).into_iter().enumerate() {
                    let key = if j == 0 { *key } else { "" };
                    lines.push(Line::from(vec![
                        self.seg(format!("{key:<key_w$}"), self.pal.text),
                        self.seg(part, self.pal.muted),
                    ]));
                }
            }
        }
        lines
    }

    /// The first line shown when scrolled to the end.
    pub fn help_max_scroll(&self) -> usize {
        let n = self.help_lines().len();
        if n > self.help_room() { n - self.help_room() + 1 } else { 0 }
    }

    fn draw_help(&mut self, buf: &mut Buffer, scroll: usize) {
        let mut lines = self.help_lines();
        let room = self.help_room();
        if lines.len() > room {
            let from = scroll.min(self.help_max_scroll());
            let more = if from + room > lines.len() { "↑ back up" } else { "↓ more" };
            lines = lines[from..from + room - 1].to_vec();
            lines.push(Line::from(self.seg(more, self.pal.muted)));
        }
        let para = self.boxed("Keys", Para { lines, zones: Vec::new() }, self.help_width());
        self.overlay(buf, &para, None);
    }

    fn hints(&self) -> String {
        if self.help.is_some() {
            return if self.help_lines().len() > self.help_room() {
                "↑↓ scroll  Esc close"
            } else {
                "Esc close"
            }
            .into();
        }
        if self.server_view.is_some() {
            return "↑↓ scroll  Esc close".into();
        }
        if self.menu.is_some() {
            return "Type to filter  ↑↓ choose  Enter do it  Esc close".into();
        }
        if self.prompt.is_some() {
            return "Enter done  Esc cancel".into();
        }
        if self.focus == super::Pane::Settings && self.settings.is_some() {
            return self.settings_hints();
        }
        if self.focus == super::Pane::Chat
            && let Some(c) = &self.chat
        {
            if c.selected.is_some() {
                return "↑↓ choose  r reply  e edit  d delete  c copy  1–8 react  Enter more  Ctrl+P commands  Esc back".into();
            }
            if c.searching {
                return "Enter older match  ↓ newer  Esc close".into();
            }
            if c.attaching {
                return "Enter add the file  Esc cancel".into();
            }
            if c.editing.is_some() {
                return "Enter save  Esc cancel".into();
            }
            if c.reply_to.is_some() {
                return "Enter send the reply  Esc cancel".into();
            }
            let back = if self.wide() { "Tab chats" } else { "Esc chats" };
            return format!("Enter send  Alt+Enter new line  ↑ choose a message  Ctrl+P commands  {back}  F1 help");
        }
        if self.list.searching {
            return "Type a name, @username or a link  Enter open  Esc cancel".into();
        }
        "↑↓ move  Enter open  / search  n new chat  s settings  Ctrl+P commands  ? help  q quit".into()
    }

    fn draw_main(&mut self, buf: &mut Buffer) {
        let (w, inner) = (self.width, self.inner_height());
        let line_style = style(self.pal.line, self.pal.bg);
        let (left_w, right_w) = if self.wide() {
            (self.sidebar_width(), self.pane_width())
        } else {
            (0, w.saturating_sub(2))
        };
        self.draw_top(buf, left_w);
        // The sides and the divider.
        for y in 1..=inner {
            buf.set_string(0, y, "│", line_style);
            buf.set_string(w - 1, y, "│", line_style);
            if self.wide() {
                buf.set_string(left_w + 1, y, "│", line_style);
            }
        }
        let bottom = if self.wide() {
            format!("└{}┴{}┘", "─".repeat(left_w as usize), "─".repeat(right_w as usize))
        } else {
            format!("└{}┘", "─".repeat(w as usize - 2))
        };
        buf.set_string(0, inner + 1, bottom, line_style);
        let right_x = if self.wide() { left_w + 2 } else { 1 };
        if self.wide() {
            self.draw_list(buf, Rect::new(1, 1, left_w, inner));
        }
        let pane = Rect::new(right_x, 1, right_w, inner);
        if self.showing_settings() {
            self.draw_settings(buf, pane);
        } else if self.showing_chat() {
            self.draw_chat(buf, pane);
        } else if self.wide() {
            self.draw_empty_pane(buf, pane);
        } else {
            self.draw_list(buf, pane);
        }
        // A pane's rule meets the frame with ├ ┤ ┼.
        for y in 1..=inner {
            // A rule may have a column's divider meeting it (Settings).
            let rule = |x0: u16, n: u16| n > 0 && (x0..x0 + n).all(|x| matches!(buf[(x, y)].symbol(), "─" | "┬"));
            let right_rule = rule(right_x, right_w);
            if self.wide() {
                let left_rule = rule(1, left_w);
                if left_rule {
                    buf.set_string(0, y, "├", line_style);
                }
                if left_rule || right_rule {
                    let mid = match (left_rule, right_rule) {
                        (true, true) => "┼",
                        (true, false) => "┤",
                        _ => "├",
                    };
                    buf.set_string(left_w + 1, y, mid, line_style);
                }
            } else if right_rule {
                buf.set_string(0, y, "├", line_style);
            }
            if right_rule {
                buf.set_string(w - 1, y, "┤", line_style);
            }
        }
        let hint = self.hint_line(&self.hints(), w as usize, false);
        buf.set_line(0, inner + 2, &hint, w);
        if let Some(scroll) = self.help {
            self.draw_help(buf, scroll);
        } else if self.prompt.is_some() {
            self.draw_prompt(buf);
        } else if self.menu.is_some() {
            self.draw_menu(buf);
        } else if self.safety.is_some() {
            self.draw_safety(buf);
        }
        if self.server_view.is_some() {
            self.draw_server_view(buf);
        }
        if self.qr.is_some() {
            self.draw_qr(buf);
        }
    }

    /// "┌ Ostrich ────┬──── @bob · online ┐".
    fn draw_top(&mut self, buf: &mut Buffer, left_w: u16) {
        let w = self.width as usize;
        let line_style = style(self.pal.line, self.pal.bg);
        let status = match self.conn {
            Conn::Online => self.seg("online", self.pal.online),
            Conn::Connecting => self.seg("connecting…", self.pal.muted),
            Conn::Offline => self.seg("offline, waiting for the network", self.pal.danger),
        };
        let name = format!(
            "@{}",
            sanitize(&self.user.as_ref().map(|u| u.account.username.clone()).unwrap_or_default())
        );
        let me_w = width(&name) + 3 + width(&status.content);
        let title_w = 7;
        let mut fill = w as isize - (2 + 1 + title_w + 1 + 1 + me_w + 1) as isize;
        let show_me = fill >= 2;
        if !show_me {
            fill = w as isize - (2 + 1 + title_w + 1) as isize;
        }
        let mut rest: Vec<char> = "─".repeat(fill.max(0) as usize).chars().collect();
        if self.wide() {
            let at = left_w as isize - (1 + title_w as isize + 1);
            if at >= 0 && (at as usize) < rest.len() {
                rest[at as usize] = '┬';
            }
        }
        let rest: String = rest.into_iter().collect();
        let mut x = 0;
        buf.set_string(x, 0, "┌ ", line_style);
        x += 2;
        buf.set_span(x, 0, &self.bold("Ostrich", self.pal.accent), 7);
        x += 7;
        buf.set_string(x, 0, format!(" {rest}"), line_style);
        x += 1 + width(&rest) as u16;
        if show_me {
            x += 1;
            let name_span = self.seg(name.clone(), self.pal.text);
            buf.set_span(x, 0, &name_span, width(&name) as u16);
            self.zones.push((Rect::new(x, 0, width(&name) as u16, 1), Zone::Me));
            x += width(&name) as u16;
            buf.set_span(x, 0, &self.seg(" · ", self.pal.muted), 3);
            x += 3;
            buf.set_span(x, 0, &status, width(&status.content) as u16);
            x += width(&status.content) as u16 + 1;
        }
        let _ = x;
        buf.set_string(self.width - 1, 0, "┐", line_style);
    }

    fn draw_empty_pane(&mut self, buf: &mut Buffer, area: Rect) {
        let w = area.width as usize;
        let lines = [
            center(vec![self.bold("No chat open", self.pal.text)], w),
            Line::default(),
            center(vec![self.seg("Choose one on the left, or press n to start one", self.pal.muted)], w),
        ];
        let top = area.height.saturating_sub(3) / 2;
        for (i, l) in lines.iter().enumerate() {
            buf.set_line(area.x, area.y + top + i as u16, l, area.width);
        }
    }

    fn draw_prompt(&mut self, buf: &mut Buffer) {
        let Some(p) = &self.prompt else { return };
        let w = (self.width as usize).saturating_sub(4).min(56);
        let inner = w.saturating_sub(4);
        let mut body = Para::default();
        body.blank();
        // The field is drawn over this line afterwards.
        body.push(self.bold("> ", self.pal.accent));
        body.blank();
        let hint = p.hint.clone();
        let title = p.title.clone();
        body.wrapped(&hint, inner, |s| self.seg(s, self.pal.muted));
        let para = self.boxed(&title, body, w);
        let x = self.width.saturating_sub(w as u16) / 2;
        let y = self.height.saturating_sub(para.lines.len() as u16) / 2;
        self.overlay(buf, &para, Some(Zone::Prompt));
        let field = Rect::new(x + 4, y + 2, inner.saturating_sub(2) as u16, 1);
        let p = self.prompt.as_ref().unwrap();
        let st = style(self.pal.text, self.pal.bg);
        p.input.draw(
            buf,
            field,
            st,
            style(self.pal.muted, self.pal.bg),
            style(self.pal.accent, self.pal.bg),
            true,
        );
    }
}
