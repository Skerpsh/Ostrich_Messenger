//! A text field: one line (with the start scrolled out of view when it is
//! long) or several (the message being written, wrapped).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Default)]
pub struct Input {
    chars: Vec<char>,
    /// Where the cursor is, in chars.
    cursor: usize,
    pub placeholder: String,
    pub secret: bool,
    pub limit: usize,
    /// Alt+Enter (or Ctrl+J) adds a line.
    pub multiline: bool,
}

impl Input {
    pub fn new(placeholder: &str, limit: usize) -> Input {
        Input {
            placeholder: placeholder.to_owned(),
            limit,
            ..Default::default()
        }
    }

    pub fn secret(mut self) -> Input {
        self.secret = true;
        self
    }

    pub fn multiline(mut self) -> Input {
        self.multiline = true;
        self
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        self.chars = text.chars().take(self.limit.max(1)).collect();
        self.cursor = self.chars.len();
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, text: &str) {
        for c in text.chars() {
            let c = match c {
                '\r' => continue,
                '\n' if !self.multiline => ' ',
                '\t' => ' ',
                c if c.is_control() && c != '\n' => continue,
                c => c,
            };
            if self.chars.len() >= self.limit {
                break;
            }
            self.chars.insert(self.cursor, c);
            self.cursor += 1;
        }
    }

    fn word_left(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    fn word_right(&self) -> usize {
        let mut i = self.cursor;
        let n = self.chars.len();
        while i < n && self.chars[i].is_whitespace() {
            i += 1;
        }
        while i < n && !self.chars[i].is_whitespace() {
            i += 1;
        }
        i
    }

    fn line_start(&self) -> usize {
        self.chars[..self.cursor].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.chars[self.cursor..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(self.chars.len(), |i| self.cursor + i)
    }

    /// Moves the cursor a line up or down (in a field of several lines);
    /// false at the first or last line.
    fn vertical(&mut self, down: bool) -> bool {
        let start = self.line_start();
        let column = self.cursor - start;
        if down {
            let end = self.line_end();
            if end >= self.chars.len() {
                return false;
            }
            let next_start = end + 1;
            let next_end = self.chars[next_start..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(self.chars.len(), |i| next_start + i);
            self.cursor = (next_start + column).min(next_end);
        } else {
            if start == 0 {
                return false;
            }
            let prev_end = start - 1;
            let prev_start = self.chars[..prev_end].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
            self.cursor = (prev_start + column).min(prev_end);
        }
        true
    }

    /// Handles a key meant for the field; false if it is not one.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('j') if ctrl && self.multiline => self.insert("\n"),
            KeyCode::Enter if alt && self.multiline => self.insert("\n"),
            KeyCode::Char('e') if ctrl => self.cursor = self.line_end(),
            KeyCode::Char('u') if ctrl => {
                let start = self.line_start();
                self.chars.drain(start..self.cursor);
                self.cursor = start;
            }
            KeyCode::Char('w') if ctrl => self.delete_back_to(self.word_left()),
            KeyCode::Char(c) if !ctrl => self.insert(&c.to_string()),
            KeyCode::Backspace if alt || ctrl => self.delete_back_to(self.word_left()),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            KeyCode::Up if self.multiline => return self.vertical(false),
            KeyCode::Down if self.multiline => return self.vertical(true),
            _ => return false,
        }
        true
    }

    fn delete_back_to(&mut self, to: usize) {
        self.chars.drain(to..self.cursor);
        self.cursor = to;
    }

    fn shown(&self, c: char) -> char {
        if self.secret { '•' } else { c }
    }

    /// The field's lines when wrapped at `w` cells, each with the char
    /// index it starts at.
    fn layout(&self, w: usize) -> Vec<(usize, usize)> {
        let w = w.max(1);
        let mut lines = vec![(0usize, 0usize)];
        let mut line_w = 0;
        for (i, c) in self.chars.iter().enumerate() {
            if *c == '\n' {
                lines.last_mut().unwrap().1 = i;
                lines.push((i + 1, i + 1));
                line_w = 0;
                continue;
            }
            let cw = self.shown(*c).width().unwrap_or(0);
            if line_w + cw > w {
                lines.last_mut().unwrap().1 = i;
                lines.push((i, i));
                line_w = 0;
            }
            line_w += cw;
            lines.last_mut().unwrap().1 = i + 1;
        }
        lines
    }

    /// How many lines the field takes at `w` cells.
    pub fn height(&self, w: usize) -> usize {
        if self.multiline { self.layout(w).len() } else { 1 }
    }

    /// Draws the field in `area`; the cursor shows while focused.
    pub fn draw(&self, buf: &mut Buffer, area: Rect, style: Style, muted: Style, cursor: Style, focused: bool) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let w = area.width as usize;
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                buf[(x, y)].set_symbol(" ").set_style(style);
            }
        }
        if self.chars.is_empty() {
            if !self.placeholder.is_empty() {
                buf.set_stringn(area.x, area.y, &self.placeholder, w, muted);
            }
            if focused {
                let first = self.placeholder.chars().next().map_or(" ".to_owned(), |c| c.to_string());
                buf[(area.x, area.y)]
                    .set_symbol(&first)
                    .set_style(cursor.add_modifier(Modifier::REVERSED));
            }
            return;
        }
        if !self.multiline {
            // The cursor stays in view: the start scrolls out.
            let before: usize = self.chars[..self.cursor].iter().map(|c| self.shown(*c).width().unwrap_or(0)).sum();
            let mut from = 0;
            let mut skipped = 0;
            while before - skipped >= w && from < self.cursor {
                skipped += self.shown(self.chars[from]).width().unwrap_or(0);
                from += 1;
            }
            self.draw_run(buf, area.x, area.y, w, from, self.chars.len(), style, cursor, focused);
            return;
        }
        let lines = self.layout(w);
        let at = lines.iter().rposition(|(start, _)| *start <= self.cursor).unwrap_or(0);
        let h = area.height as usize;
        let top = if at >= h { at + 1 - h } else { 0 };
        for (row, (start, end)) in lines.iter().enumerate().skip(top).take(h) {
            let y = area.y + (row - top) as u16;
            self.draw_run(buf, area.x, y, w, *start, *end, style, cursor, focused);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_run(&self, buf: &mut Buffer, x0: u16, y: u16, w: usize, from: usize, to: usize, style: Style, cursor: Style, focused: bool) {
        let mut x = 0usize;
        for i in from..=to {
            let at_cursor = focused && i == self.cursor;
            let (symbol, cw) = match self.chars.get(i) {
                Some(c) if i < to && *c != '\n' => {
                    let s = self.shown(*c);
                    (s.to_string(), s.width().unwrap_or(0))
                }
                _ if at_cursor => (" ".to_owned(), 1),
                _ => break,
            };
            if cw == 0 && !at_cursor {
                continue;
            }
            if x + cw > w {
                break;
            }
            let cell_style = if at_cursor {
                cursor.add_modifier(Modifier::REVERSED)
            } else {
                style
            };
            buf[(x0 + x as u16, y)].set_symbol(&symbol).set_style(cell_style);
            if cw == 2 && x + 1 < w {
                buf[(x0 + x as u16 + 1, y)].set_symbol("").set_style(cell_style);
            }
            x += cw.max(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn edits() {
        let mut i = Input::new("", 10);
        i.insert("hello world, too long");
        assert_eq!(i.value(), "hello worl");
        i.key(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(i.value(), "hello ");
        i.key(&key(KeyCode::Home));
        i.key(&key(KeyCode::Delete));
        assert_eq!(i.value(), "ello ");
    }

    #[test]
    fn moves_between_lines() {
        let mut i = Input::new("", 100).multiline();
        i.insert("first\nsecond line");
        assert!(i.key(&key(KeyCode::Up)));
        assert!(!i.key(&key(KeyCode::Up)));
        assert_eq!(i.layout(6).len(), 3);
        i.insert("!");
        assert_eq!(i.value(), "first!\nsecond line");
    }
}
