//! Messages' text markup in the terminal (the core's `markup`): bold,
//! italic and struck-through text as the terminal shows them, code set
//! apart, links underlined and mentions in the accent; wrapped at spaces.

use ostrich_core::markup::{self, Style as Mark};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::App;
use crate::text::sanitize;

impl App {
    fn mark_style(&self, m: &Mark) -> Style {
        let p = &self.pal;
        let mut st = Style::default().fg(p.text).bg(p.bg);
        if m.bold {
            st = st.add_modifier(Modifier::BOLD);
        }
        if m.italic {
            st = st.add_modifier(Modifier::ITALIC);
        }
        if m.strike {
            st = st.add_modifier(Modifier::CROSSED_OUT);
        }
        if m.code {
            st = if p.terminal { st.fg(Color::Indexed(6)) } else { st.bg(p.line) };
        }
        if !m.link.is_empty() {
            st = st.fg(p.accent).add_modifier(Modifier::UNDERLINED);
        }
        if !m.mention.is_empty() {
            st = st.fg(p.accent).add_modifier(Modifier::BOLD);
        }
        st
    }

    /// A message's text in lines of at most `w` cells: words move to the
    /// next line whole, longer ones are cut.
    pub(super) fn markup_lines(&self, text: &str, w: usize) -> Vec<Line<'static>> {
        let w = w.max(1);
        // Each character with its style, in paragraphs.
        let mut paragraphs: Vec<Vec<(char, Style)>> = vec![Vec::new()];
        for part in markup::parse(&sanitize(text)) {
            let st = self.mark_style(&part.style);
            for c in part.text.chars() {
                if c == '\n' {
                    paragraphs.push(Vec::new());
                } else {
                    paragraphs.last_mut().unwrap().push((c, st));
                }
            }
        }
        let cw = |c: char| c.width().unwrap_or(0);
        let mut lines: Vec<Vec<(char, Style)>> = Vec::new();
        for para in paragraphs {
            let mut line: Vec<(char, Style)> = Vec::new();
            let mut used = 0;
            let mut i = 0;
            while i < para.len() {
                // A word with the spaces before it.
                let mut j = i;
                while j < para.len() && para[j].0 == ' ' {
                    j += 1;
                }
                let mut k = j;
                while k < para.len() && para[k].0 != ' ' {
                    k += 1;
                }
                let word_w: usize = para[j..k].iter().map(|c| cw(c.0)).sum();
                let mut spaces = &para[i..j];
                if used > 0 && used + spaces.len() + word_w > w {
                    lines.push(std::mem::take(&mut line));
                    used = 0;
                    spaces = &[];
                }
                line.extend_from_slice(spaces);
                used += spaces.len();
                for &(c, st) in &para[j..k] {
                    if used + cw(c) > w && used > 0 {
                        lines.push(std::mem::take(&mut line));
                        used = 0;
                    }
                    line.push((c, st));
                    used += cw(c);
                }
                i = k;
            }
            lines.push(line);
        }
        lines
            .into_iter()
            .map(|cells| {
                let mut spans: Vec<Span<'static>> = Vec::new();
                let mut run = String::new();
                let mut run_style = None;
                for (c, st) in cells {
                    if run_style.is_some_and(|s| s != st) {
                        spans.push(Span::styled(std::mem::take(&mut run), run_style.unwrap()));
                    }
                    run_style = Some(st);
                    run.push(c);
                }
                if let Some(st) = run_style {
                    spans.push(Span::styled(run, st));
                }
                Line::from(spans)
            })
            .collect()
    }
}
