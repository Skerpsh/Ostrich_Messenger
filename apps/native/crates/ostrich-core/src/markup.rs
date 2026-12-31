//! The apps' text markup (features/chat/markup.ts): **bold**, *italic* or
//! _italic_, ~~strikethrough~~, `code`, ```code block```; links and
//! @mentions are found by themselves. [`parse`] splits a message into
//! styled parts for showing; [`mentioned_usernames`] gives the usernames a
//! message mentions, which groups tell the server so it notifies them.
//! Mentions: "@" not after a letter, digit, "_" or "@", then a username (3
//! to 32 of letters, digits, "_", "." and "-", not starting or ending with
//! "." or "-"); not in code.

/// How a part of a message is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// The address, for a link.
    pub link: String,
    /// The username (without "@"), for a mention.
    pub mention: String,
}

/// A part of a message with one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// A formatted part found at [start, end); `content` is what it shows.
struct Found {
    start: usize,
    end: usize,
    content: String,
    style: Style,
    /// Formatting inside is parsed too (not in code and links).
    inner: bool,
}

fn at(text: &[char], i: isize) -> char {
    if i < 0 {
        return '\0';
    }
    text.get(i as usize).copied().unwrap_or('\0')
}

fn starts_at(text: &[char], i: usize, prefix: &str) -> bool {
    let p: Vec<char> = prefix.chars().collect();
    i + p.len() <= text.len() && text[i..i + p.len()] == p[..]
}

fn mention_at(text: &[char], i: usize) -> Option<Found> {
    let prev = at(text, i as isize - 1);
    if is_word(prev) || prev == '@' {
        return None;
    }
    let mut end = i + 1;
    while end < text.len() && is_name(text[end]) {
        end += 1;
    }
    let run = &text[i + 1..end];
    if run.len() < 3 || !is_word(run[0]) {
        return None;
    }
    (3..=run.len().min(32)).rev().find_map(|n| {
        (is_word(run[n - 1]) && !is_word(at(text, (i + 1 + n) as isize))).then(|| {
            let name: String = run[..n].iter().collect();
            Found {
                start: i,
                end: i + 1 + n,
                content: format!("@{name}"),
                style: Style {
                    mention: name,
                    ..Default::default()
                },
                inner: false,
            }
        })
    })
}

/// A formatted part that starts exactly at `i`.
fn found_at(text: &[char], i: usize) -> Option<Found> {
    let c = text[i];
    let content = |a: usize, b: usize| text[a..b].iter().collect::<String>();
    if starts_at(text, i, "```") {
        for j in i + 4..=text.len().saturating_sub(3) {
            if starts_at(text, j, "```") {
                let inside = content(i + 3, j);
                let inside = inside.strip_prefix('\n').unwrap_or(&inside);
                let inside = inside.strip_suffix('\n').unwrap_or(inside).to_owned();
                if !inside.is_empty() {
                    return Some(Found {
                        start: i,
                        end: j + 3,
                        content: inside,
                        style: Style {
                            code: true,
                            ..Default::default()
                        },
                        inner: false,
                    });
                }
            }
        }
        return None;
    }
    if c == '`' {
        let mut j = i + 1;
        while j < text.len() && text[j] != '\n' {
            if text[j] == '`' {
                return (j > i + 1).then(|| Found {
                    start: i,
                    end: j + 1,
                    content: content(i + 1, j),
                    style: Style {
                        code: true,
                        ..Default::default()
                    },
                    inner: false,
                });
            }
            j += 1;
        }
        return None;
    }
    if starts_at(text, i, "**") || starts_at(text, i, "~~") {
        let marker: String = content(i, i + 2);
        if i + 2 >= text.len() || text[i + 2].is_whitespace() {
            return None;
        }
        let mut j = i + 3;
        while j + 2 <= text.len() {
            if starts_at(text, j, &marker) && !text[j - 1].is_whitespace() {
                let style = if marker == "~~" {
                    Style {
                        strike: true,
                        ..Default::default()
                    }
                } else {
                    Style {
                        bold: true,
                        ..Default::default()
                    }
                };
                return Some(Found {
                    start: i,
                    end: j + 2,
                    content: content(i + 2, j),
                    style,
                    inner: true,
                });
            }
            j += 1;
        }
        return None;
    }
    if c == '*' || c == '_' {
        let (prev, next) = (at(text, i as isize - 1), at(text, i as isize + 1));
        if is_word(prev) || prev == c || next == '\0' || next.is_whitespace() || next == c {
            return None;
        }
        let mut j = i + 1;
        while j < text.len() && text[j] != '\n' {
            if text[j] == c {
                let (before, after) = (text[j - 1], at(text, j as isize + 1));
                if !before.is_whitespace() && before != c && !is_word(after) && after != c {
                    return Some(Found {
                        start: i,
                        end: j + 1,
                        content: content(i + 1, j),
                        style: Style {
                            italic: true,
                            ..Default::default()
                        },
                        inner: true,
                    });
                }
                return None;
            }
            j += 1;
        }
        return None;
    }
    if c == '@' {
        return mention_at(text, i);
    }
    if (starts_at(text, i, "http://") || starts_at(text, i, "https://")) && !is_word(at(text, i as isize - 1)) {
        let mut j = i;
        while j < text.len() && !text[j].is_whitespace() && !"<>\"".contains(text[j]) {
            j += 1;
        }
        while j > i && ".,;:!?)]}'\"".contains(text[j - 1]) {
            j -= 1;
        }
        let link = content(i, j);
        if link.chars().count() > "https://".len() {
            return Some(Found {
                start: i,
                end: j,
                content: link.clone(),
                style: Style {
                    link,
                    ..Default::default()
                },
                inner: false,
            });
        }
    }
    None
}

fn combine(a: &Style, b: &Style) -> Style {
    Style {
        bold: a.bold || b.bold,
        italic: a.italic || b.italic,
        strike: a.strike || b.strike,
        code: a.code || b.code,
        link: format!("{}{}", a.link, b.link),
        mention: format!("{}{}", a.mention, b.mention),
    }
}

fn parse_styled(text: &[char], outer: &Style, out: &mut Vec<Span>) {
    let mut plain_from = 0;
    let mut i = 0;
    while i < text.len() {
        let Some(f) = found_at(text, i) else {
            i += 1;
            continue;
        };
        if f.start > plain_from {
            out.push(Span {
                text: text[plain_from..f.start].iter().collect(),
                style: outer.clone(),
            });
        }
        let style = combine(outer, &f.style);
        if f.inner && !outer.code {
            let inner: Vec<char> = f.content.chars().collect();
            parse_styled(&inner, &style, out);
        } else {
            out.push(Span { text: f.content, style });
        }
        i = f.end;
        plain_from = f.end;
    }
    if plain_from < text.len() {
        out.push(Span {
            text: text[plain_from..].iter().collect(),
            style: outer.clone(),
        });
    }
}

/// The message in parts, each with its style.
pub fn parse(text: &str) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    parse_styled(&chars, &Style::default(), &mut out);
    out
}

/// The text without the markers, for previews and search.
pub fn plain(text: &str) -> String {
    parse(text).into_iter().map(|s| s.text).collect()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_name(c: char) -> bool {
    is_word(c) || c == '.' || c == '-'
}

/// The mentioned usernames, lower case, each once, in order.
pub fn mentioned_usernames(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for part in outside_code(text) {
        let chars: Vec<char> = without_links(part).chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let after_word = i > 0 && (is_word(chars[i - 1]) || chars[i - 1] == '@');
            if chars[i] != '@' || after_word {
                i += 1;
                continue;
            }
            let run: Vec<char> = chars[i + 1..].iter().copied().take_while(|c| is_name(*c)).collect();
            // The longest name that ends on a word character and is not
            // followed by one.
            let name = (3..=run.len().min(32))
                .rev()
                .find(|&n| is_word(run[0]) && is_word(run[n - 1]) && run.get(n).is_none_or(|c| !is_word(*c)));
            if let Some(n) = name {
                let name: String = run[..n].iter().collect::<String>().to_lowercase();
                if !found.contains(&name) {
                    found.push(name);
                }
            }
            i += 1 + run.len();
        }
    }
    found
}

/// Links blanked out: an "@" in an address is not a mention.
fn without_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["http://", "https://"].iter().filter_map(|p| rest.find(p)).min() {
        out.push_str(&rest[..at]);
        let end = rest[at..].find(char::is_whitespace).map_or(rest.len(), |e| at + e);
        out.extend(std::iter::repeat_n(' ', rest[at..end].chars().count()));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The text without its code (between backticks, single or triple).
fn outside_code(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    loop {
        let Some(start) = rest.find('`') else {
            parts.push(rest);
            break;
        };
        let fence = if rest[start..].starts_with("```") { "```" } else { "`" };
        let after = &rest[start + fence.len()..];
        match after.find(fence) {
            Some(end) if end > 0 => {
                parts.push(&rest[..start]);
                rest = &after[end + fence.len()..];
            }
            _ => {
                // An unmatched backtick is plain text.
                parts.push(&rest[..start + fence.len()]);
                rest = after;
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, style: Style) -> Span {
        Span { text: text.into(), style }
    }

    fn bold() -> Style {
        Style {
            bold: true,
            ..Default::default()
        }
    }

    fn italic() -> Style {
        Style {
            italic: true,
            ..Default::default()
        }
    }

    fn link(l: &str) -> Style {
        Style {
            link: l.into(),
            ..Default::default()
        }
    }

    /// The Go CLI's cases (apps/cli/markup_test.go).
    #[test]
    fn parses_as_the_apps_do() {
        let none = Style::default;
        assert_eq!(parse("a **b** c"), [span("a ", none()), span("b", bold()), span(" c", none())]);
        let strike = Style {
            strike: true,
            ..Default::default()
        };
        let code = Style {
            code: true,
            ..Default::default()
        };
        assert_eq!(
            parse("_it_ and *it* ~~s~~ `x * y`"),
            [
                span("it", italic()),
                span(" and ", none()),
                span("it", italic()),
                span(" ", none()),
                span("s", strike),
                span(" ", none()),
                span("x * y", code.clone()),
            ]
        );
        let both = Style {
            bold: true,
            italic: true,
            ..Default::default()
        };
        assert_eq!(parse("**bold _both_**"), [span("bold ", bold()), span("both", both)]);
        assert_eq!(parse("```\nconst a = 1;\n```"), [span("const a = 1;", code)]);
        assert_eq!(
            parse("see https://example.com/a?b=1."),
            [
                span("see ", none()),
                span("https://example.com/a?b=1", link("https://example.com/a?b=1")),
                span(".", none())
            ]
        );
        assert_eq!(
            parse("(https://x.org)"),
            [span("(", none()), span("https://x.org", link("https://x.org")), span(")", none())]
        );
        let mention = Style {
            mention: "anna".into(),
            ..Default::default()
        };
        assert_eq!(parse("hi @anna"), [span("hi ", none()), span("@anna", mention)]);
        for text in ["snake_case_name", "2 * 3 * 4", "** not bold **", "a_b", "*", "**", "Привет, мир 👋"] {
            assert_eq!(plain(text), text);
        }
    }

    #[test]
    fn finds_mentions_as_the_apps_do() {
        assert_eq!(mentioned_usernames("hi @Anna and @bob_1."), ["anna", "bob_1"]);
        assert_eq!(mentioned_usernames("@anna, @Anna again"), ["anna"]);
        assert!(mentioned_usernames("mail me at a@anna.org").is_empty());
        assert!(mentioned_usernames("@@anna @ab").is_empty());
        assert_eq!(mentioned_usernames("(@j.doe-2)"), ["j.doe-2"]);
        assert_eq!(mentioned_usernames("@ann."), ["ann"]);
        assert!(mentioned_usernames("`@anna` and ```\n@bob\n```").is_empty());
        assert_eq!(mentioned_usernames("a ` stray @carl"), ["carl"]);
        assert!(mentioned_usernames("see https://x.org/@bob").is_empty());
    }

    /// The cases the apps and the CLI share (shared/test-vectors).
    #[test]
    fn shared_vectors() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../shared/test-vectors/markup-mentions.json");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for case in v["mentions"].as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            let mut want: Vec<String> = Vec::new();
            for name in case[1].as_array().unwrap() {
                let name = name.as_str().unwrap().to_lowercase();
                if !want.contains(&name) {
                    want.push(name);
                }
            }
            assert_eq!(mentioned_usernames(text), want, "{text}");
        }
    }
}
