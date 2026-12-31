//! A QR code over the screen (an invite link, a login code): dark on white
//! with the quiet zone, as scanners need it, two modules per line.

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use qrcode::{Color as Module, EcLevel, QrCode};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};
use ratatui::text::Line;

use super::frame::{Para, center};
use super::{App, Zone};
use crate::text::clip;

/// The code as lines of half blocks; None if the text does not fit one.
pub(super) fn qr_lines(text: &str) -> Option<Vec<String>> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
    let n = code.width();
    let quiet = 2;
    let size = n + 2 * quiet;
    let dark =
        |x: usize, y: usize| x >= quiet && y >= quiet && x < n + quiet && y < n + quiet && code[(x - quiet, y - quiet)] == Module::Dark;
    let mut lines = Vec::new();
    for y in (0..size).step_by(2) {
        let line = (0..size)
            .map(|x| match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            })
            .collect();
        lines.push(line);
    }
    Some(lines)
}

impl App {
    pub(super) fn qr_key(&mut self, _key: KeyEvent) {
        self.qr = None;
    }

    pub(super) fn qr_mouse(&mut self, ev: MouseEvent) {
        if matches!(ev.kind, MouseEventKind::Down(_)) && !self.zones_at(ev.column, ev.row).contains(&Zone::Qr) {
            self.qr = None;
        }
    }

    pub(super) fn draw_qr(&mut self, buf: &mut Buffer) {
        let Some((title, text)) = self.qr.clone() else { return };
        let p = self.pal;
        let lines = qr_lines(&text);
        let code_w = lines.as_ref().and_then(|l| l.first()).map_or(0, |l| l.chars().count());
        let inner = code_w.max((self.width as usize).saturating_sub(8).min(56));
        let mut body = Para::default();
        body.blank();
        match lines {
            None => body.push(self.seg(clip("The link is too long for a QR code", inner), p.danger)),
            Some(lines) => {
                let st = Style::default().fg(Color::Black).bg(Color::White);
                for l in lines {
                    body.push(center(vec![ratatui::text::Span::styled(l, st)], inner));
                }
            }
        }
        body.blank();
        body.push(center(vec![self.seg(clip(&text, inner), p.accent)], inner));
        body.blank();
        body.push(Line::from(
            self.seg(clip("Scan it with a phone's camera.  Esc close", inner), p.muted),
        ));
        let para = self.boxed(&title, body, inner + 4);
        self.overlay(buf, &para, Some(Zone::Qr));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn draws_a_code() {
        let lines = super::qr_lines("https://example.org/chats/join/abc").unwrap();
        let w = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == w));
        // Square: two modules a line.
        assert_eq!(lines.len(), w.div_ceil(2));
    }
}
