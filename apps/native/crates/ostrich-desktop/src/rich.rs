//! A message's text markup (the core's `markup`) as Slint styled text.
//! The text is the sender's: every character of it is escaped, so only the
//! markup the core found gives it a style. The CommonMark made here is read
//! back before use, and when it would not show the same text and styles,
//! simpler markup is used, down to plain text.

use ostrich_core::markup::{self, Span, Style};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use slint::StyledText;

/// Links to a person in the chat, opened by the app instead of a browser.
pub const MENTION: &str = "ostrich-mention:";

/// Slint's placeholder for values put into styled text; never shown.
const PLACEHOLDER: char = '\u{e541}';

/// A character as it should come out, with its style.
#[derive(Clone, PartialEq, Debug)]
struct Cell {
    c: char,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: String,
}

fn cells(spans: &[Span]) -> Vec<Cell> {
    let mut out = Vec::new();
    for Span { text, style } in spans {
        let link = if !style.mention.is_empty() {
            format!("{MENTION}{}", style.mention)
        } else {
            style.link.clone()
        };
        for c in text.chars().filter(|c| *c != PLACEHOLDER) {
            out.push(Cell {
                c,
                bold: style.bold || !style.mention.is_empty(),
                italic: style.italic,
                strike: style.strike,
                code: style.code && c != '\n',
                link: link.clone(),
            });
        }
    }
    out
}

/// Text as CommonMark: punctuation escaped, a line break kept as a hard
/// break and spaces at the start of a line kept.
fn escape(text: &str, line_start: &mut bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '\n' => {
                out.push_str("\\\n");
                *line_start = true;
                continue;
            }
            ' ' if *line_start => {
                out.push_str("&#32;");
                continue;
            }
            '\t' if *line_start => {
                out.push_str("&#9;");
                continue;
            }
            '&' => out.push_str("&amp;"),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
        *line_start = false;
    }
}

/// A code span: a fence of backticks longer than any run in the text.
fn code(text: &str, out: &mut String) {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = text.starts_with('`') || text.ends_with('`') || text.starts_with(' ') && text.ends_with(' ');
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(text);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

/// A link's address inside `<...>`.
fn address(url: &str) -> String {
    let mut out = String::new();
    for c in url.chars() {
        match c {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            ' ' => out.push_str("%20"),
            '\\' => out.push_str("%5C"),
            '\n' | '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Runs of characters with one style, as CommonMark. `emphasis` false
/// leaves bold, italic and strike out.
fn write(spans: &[Span], emphasis: bool) -> String {
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    let mut line_start = true;
    for Span { text, style } in spans {
        let text: String = text.chars().filter(|c| *c != PLACEHOLDER).collect();
        if text.is_empty() {
            continue;
        }
        let link = !style.link.is_empty() || !style.mention.is_empty();
        let mut body = String::new();
        if style.code && !link {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    body.push_str("\\\n");
                }
                if !line.is_empty() {
                    code(line, &mut body);
                }
            }
            line_start = text.ends_with('\n');
        } else {
            escape(&text, &mut line_start, &mut body);
        }
        let bold = style.bold || !style.mention.is_empty();
        if !style.mention.is_empty() {
            body = format!("[{body}](<{MENTION}{}>)", address(&style.mention));
        } else if !style.link.is_empty() {
            body = format!("[{body}](<{}>)", address(&style.link));
        }
        if emphasis {
            // Outermost first; what neighbours share stays open between them.
            let want: Vec<&str> = [(style.strike, "~~"), (bold, "**"), (style.italic, "*")]
                .into_iter()
                .filter_map(|(on, mark)| on.then_some(mark))
                .collect();
            let keep = open.iter().zip(&want).take_while(|(a, b)| a == b).count();
            while open.len() > keep {
                out.push_str(open.pop().unwrap());
            }
            for mark in &want[keep..] {
                out.push_str(mark);
                open.push(mark);
            }
        }
        out.push_str(&body);
    }
    while let Some(mark) = open.pop() {
        out.push_str(mark);
    }
    out
}

/// What Slint will make of the CommonMark, the way `cells` describes it.
fn read_back(md: &str) -> Option<Vec<Cell>> {
    let mut out = Vec::new();
    let (mut bold, mut italic, mut strike) = (0, 0, 0);
    let mut link = String::new();
    let mut paragraphs = 0;
    let push = |out: &mut Vec<Cell>, text: &str, code: bool, b, i, s, link: &String| {
        for c in text.chars() {
            out.push(Cell {
                c,
                bold: b > 0,
                italic: i > 0,
                strike: s > 0,
                code,
                link: link.clone(),
            });
        }
    };
    for event in Parser::new_ext(md, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Paragraph) => {
                paragraphs += 1;
                if paragraphs > 1 {
                    return None;
                }
            }
            Event::End(TagEnd::Paragraph) => {}
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold -= 1,
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic -= 1,
            Event::Start(Tag::Strikethrough) => strike += 1,
            Event::End(TagEnd::Strikethrough) => strike -= 1,
            Event::Start(Tag::Link { dest_url, .. }) => link = dest_url.to_string(),
            Event::End(TagEnd::Link) => link.clear(),
            Event::Text(t) => push(&mut out, &t, false, bold, italic, strike, &link),
            Event::Code(t) => push(&mut out, &t, true, bold, italic, strike, &link),
            Event::HardBreak => push(&mut out, "\n", false, bold, italic, strike, &link),
            _ => return None,
        }
    }
    Some(out)
}

/// The CommonMark for a message's text, or None when plain text says it best.
pub fn markdown(text: &str) -> Option<String> {
    let spans = markup::parse(text);
    if spans.iter().all(|s| s.style == Style::default()) {
        return None;
    }
    let mut want = cells(&spans);
    if let Some(md) = [true, false].into_iter().map(|emphasis| write(&spans, emphasis)).find(|md| {
        let got = read_back(md);
        if got.as_ref() == Some(&want) {
            return true;
        }
        // Without emphasis, only links and code are to match.
        for c in want.iter_mut() {
            c.bold = false;
            c.italic = false;
            c.strike = false;
        }
        got.as_ref() == Some(&want)
    }) {
        return Some(md);
    }
    None
}

pub fn styled(text: &str) -> StyledText {
    let plain: String = text.chars().filter(|c| *c != PLACEHOLDER).collect();
    markdown(&plain)
        .and_then(|md| StyledText::from_markdown(&md).ok())
        .unwrap_or_else(|| StyledText::from_plain_text(&plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_read_back() {
        for text in [
            "a **bold** _it_ `x * y` ~~gone~~ see https://example.com/a. hi @anna",
            "**bold _both_**",
            "line one\n  indented\n\nafter a gap",
            "# not a heading\n- not a list\n1. no\n> no quote",
            "`` a ` b ``",
            "<b>not html</b> &amp; {} \\ *",
            "https://example.com/a_(b)_c?d=<e>",
        ] {
            let md = markdown(text);
            if let Some(md) = &md {
                assert!(StyledText::from_markdown(md).is_ok(), "{text:?} -> {md:?}");
            }
            let spans = markup::parse(text);
            let fancy = spans.iter().any(|s| s.style.bold || s.style.italic || s.style.strike);
            if fancy {
                let md = md.unwrap_or_default();
                assert_eq!(read_back(&md), Some(cells(&spans)), "{text:?} -> {md:?}");
            }
        }
    }

    #[test]
    fn keeps_emphasis() {
        let md = markdown("a **bold** _it_ `x * y` ~~gone~~ see https://example.com/a. hi @anna").unwrap();
        assert_eq!(
            md,
            "a **bold** *it* `x * y` ~~gone~~ see [https\\:\\/\\/example\\.com\\/a](<https://example.com/a>)\\. hi \
             **[\\@anna](<ostrich-mention:anna>)**"
        );
        assert_eq!(markdown("**bold _both_**").unwrap(), "**bold *both***");
        assert_eq!(markdown("a\n\n  b `c`").unwrap(), "a\\\n\\\n&#32;&#32;b `c`");
    }

    #[test]
    fn falls_back_when_commonmark_cannot_say_it() {
        // Bold between letters that starts with punctuation is not bold in
        // CommonMark: the text stays whole, without the bold.
        assert_eq!(markdown("a**(x)**b `c`").unwrap(), "a\\(x\\)b `c`");
    }

    #[test]
    fn plain_text_stays_plain() {
        assert_eq!(markdown("just words, 2 * 3"), None);
    }
}
