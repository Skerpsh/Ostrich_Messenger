//! Plain text for the terminal: widths in cells, clipping, wrapping, and
//! taking out what could steer the terminal.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Removes terminal control characters (escape sequences, bidi controls)
/// from text others wrote or the server sent, so they cannot mess with the
/// terminal. Newlines are kept, tabs become spaces.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' => Some(c),
            '\t' => Some(' '),
            c if c.is_control() => None,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' => None,
            c => Some(c),
        })
        .collect()
}

/// Whitespace joined, for previews.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `w` cells, with an ellipsis when cut.
pub fn clip(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    if width(s) <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w - 1 {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    out
}

/// Lines of at most `w` cells, broken at spaces where possible.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut lines = Vec::new();
    for paragraph in s.split('\n') {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_w = 0;
        for word in paragraph.split_inclusive(' ') {
            let word_w = width(word);
            let bare_w = width(word.trim_end_matches(' '));
            if line_w + bare_w > w && !line.is_empty() {
                lines.push(line.trim_end_matches(' ').to_owned());
                line.clear();
                line_w = 0;
            }
            if bare_w > w {
                // A word longer than a line: cut it.
                for c in word.chars() {
                    let cw = c.width().unwrap_or(0);
                    if line_w + cw > w && !line.is_empty() {
                        lines.push(std::mem::take(&mut line));
                        line_w = 0;
                    }
                    line.push(c);
                    line_w += cw;
                }
                continue;
            }
            line.push_str(word);
            line_w += word_w;
        }
        lines.push(line.trim_end_matches(' ').to_owned());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces_and_cuts_long_words() {
        assert_eq!(wrap("hello brave new world", 11), ["hello brave", "new world"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\n\nb", 5), ["a", "", "b"]);
    }

    #[test]
    fn clips_by_cells() {
        assert_eq!(clip("hello", 5), "hello");
        assert_eq!(clip("hello world", 6), "hello…");
        assert_eq!(clip("日本語テキスト", 5), "日本…");
    }

    #[test]
    fn takes_out_controls() {
        assert_eq!(sanitize("a\x1b[31mb\tc\u{202e}d\n"), "a[31mb cd\n");
    }
}
