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
        _ => "",
    }
}
