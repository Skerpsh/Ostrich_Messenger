//! The apps' text markup, as far as the protocol needs it: the usernames a
//! message mentions, which groups tell the server so it notifies them.
//! Same rules as the apps (features/chat/markup.ts): "@" not after a
//! letter, digit, "_" or "@", then a username (3 to 32 of letters, digits,
//! "_", "." and "-", not starting or ending with "." or "-"); not in code.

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
    use super::mentioned_usernames;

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
