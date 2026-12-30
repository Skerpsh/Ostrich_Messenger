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
        let chars: Vec<char> = part.chars().collect();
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
    }
}
