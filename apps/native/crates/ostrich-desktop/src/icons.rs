//! Glyphs of the Ionicons font (assets/Ionicons.ttf) that Rust code picks;
//! the UI's own are in ui/icons.slint.

/// The glyph of an icon by its Ionicons name, "" if not here.
pub fn glyph(name: &str) -> &'static str {
    match name {
        "mail" => "\u{f430}",
        "gift" => "\u{f337}",
        "call" => "\u{f1d8}",
        "call-outline" => "\u{f1d9}",
        "videocam" => "\u{f60d}",
        "videocam-outline" => "\u{f611}",
        "globe-outline" => "\u{f350}",
        "phone-portrait-outline" => "\u{f4b5}",
        "laptop-outline" => "\u{f3ad}",
        "desktop-outline" => "\u{f29f}",
        "terminal-outline" => "\u{f5c9}",
        "help-circle-outline" => "\u{f37e}",
        "people-outline" => "\u{f4a3}",
        "person-outline" => "\u{f4ac}",
        _ => "",
    }
}

/// A chat's avatar icon when it has no picture: people for a group, a
/// bookmark for Saved messages, glasses for an anonymous room; "" (its
/// letter) for a direct chat.
pub fn chat_icon(kind: &str) -> &'static str {
    match kind {
        "group" => "\u{f49f}",
        "saved" => "\u{f1a8}",
        "room" => "\u{f34c}",
        _ => "",
    }
}
