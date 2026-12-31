//! Links into Ostrich, as the apps read them: an invite to a group, or a
//! user's profile; pasted, scanned, or opened as ostrich:// links.

/// A link into Ostrich: an invite to a group, or a user's profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Join(String),
    User(String),
}

/// Any address ending in /chats/join/… or /chats/u/… (also another device's
/// web address, or ostrich://chats/…), as the apps read them.
pub fn parse_link(text: &str) -> Option<Link> {
    let value = text.trim().trim_end_matches('/');
    let (head, last) = value.rsplit_once('/')?;
    let ok = |s: &str, min: usize, max: usize, extra: &[u8]| {
        (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
    };
    if head.ends_with("/chats/join") || head == "ostrich://chats/join" || head == "chats/join" {
        return ok(last, 16, 64, b"_-").then(|| Link::Join(last.to_owned()));
    }
    if head.ends_with("/chats/u") || head == "ostrich://chats/u" || head == "chats/u" {
        let name = last.replace("%2E", ".").replace("%2e", ".");
        return ok(&name, 3, 32, b"_.-").then_some(Link::User(name));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_links() {
        assert_eq!(
            parse_link("https://ostrich-messenger.online/chats/join/abcdefghijklmnop/"),
            Some(Link::Join("abcdefghijklmnop".into()))
        );
        assert_eq!(parse_link("ostrich://chats/u/bob.smith"), Some(Link::User("bob.smith".into())));
        assert_eq!(parse_link("https://x/chats/u/a%2Eb"), Some(Link::User("a.b".into())));
        assert_eq!(parse_link("https://x/chats/join/short"), None);
        assert_eq!(parse_link("@bob"), None);
    }
}
