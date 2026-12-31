//! Emoji in color: Slint asks for the system's interface family, which the
//! system expands into every font that covers a character (on Linux many
//! carry black-and-white emoji), and only after all of them for the emoji
//! family. So the interface font and the system's emoji font are given to
//! Slint as the whole list, in that order; other scripts still come from
//! the system's fallback for each script.

use std::path::PathBuf;

use fontique::{Collection, CollectionOptions, FamilyId, GenericFamily, SourceKind};

/// The files of the interface font and of the emoji font, or none if
/// either is missing (Slint then keeps its own choice).
pub fn preferred_fonts() -> Vec<PathBuf> {
    let mut fonts = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    let first = |fonts: &mut Collection, generic| fonts.generic_families(generic).next();
    let Some(ui) = first(&mut fonts, GenericFamily::SystemUi).or_else(|| first(&mut fonts, GenericFamily::SansSerif)) else {
        return Vec::new();
    };
    let Some(emoji) = first(&mut fonts, GenericFamily::Emoji) else {
        return Vec::new();
    };
    let ui = files(&mut fonts, ui);
    let emoji = files(&mut fonts, emoji);
    if ui.is_empty() || emoji.is_empty() {
        return Vec::new();
    }
    ui.into_iter().chain(emoji).collect()
}

/// The name of the system's emoji family, for text that is only emoji
/// (reactions): some interface fonts draw a few of them in black and white.
pub fn emoji_family() -> Option<String> {
    let mut fonts = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    let emoji = fonts.generic_families(GenericFamily::Emoji).next()?;
    fonts.family_name(emoji).map(str::to_owned)
}

fn files(fonts: &mut Collection, family: FamilyId) -> Vec<PathBuf> {
    let Some(info) = fonts.family(family) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = Vec::new();
    for font in info.fonts() {
        if let SourceKind::Path(path) = &font.source().kind
            && !paths.iter().any(|p| p.as_path() == &**path)
        {
            paths.push(path.to_path_buf());
        }
    }
    paths
}
