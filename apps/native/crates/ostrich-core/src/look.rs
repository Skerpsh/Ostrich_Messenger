//! The apps' personalization: the accent color, chat wallpapers, and chats'
//! own looks, the same as `apps/mobile-web/src/ui/colors.ts`,
//! `features/settings/personalization.ts` and `features/chat/chat-looks.tsx`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::payload::LookEntry;

/// An accent: its id and name, and its color and the color of text on it,
/// for the dark and the light theme.
pub struct Accent {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: (u32, u32),
    pub light: (u32, u32),
}

/// The accents the user can choose. Each passes WCAG AA (4.5:1) for the
/// text on it and for it on the page.
pub const ACCENTS: &[Accent] = &[
    Accent {
        id: "orange",
        name: "Orange",
        dark: (0xff8a3d, 0x1a0e04),
        light: (0xb84e08, 0xffffff),
    },
    Accent {
        id: "red",
        name: "Red",
        dark: (0xff7070, 0x2a0505),
        light: (0xc0262d, 0xffffff),
    },
    Accent {
        id: "pink",
        name: "Pink",
        dark: (0xff7ab6, 0x2b0418),
        light: (0xb3206a, 0xffffff),
    },
    Accent {
        id: "purple",
        name: "Purple",
        dark: (0xb392ff, 0x170838),
        light: (0x6a3cd0, 0xffffff),
    },
    Accent {
        id: "blue",
        name: "Blue",
        dark: (0x5aa9ff, 0x04162b),
        light: (0x1c5fc4, 0xffffff),
    },
    Accent {
        id: "teal",
        name: "Teal",
        dark: (0x3ed6c5, 0x03211d),
        light: (0x0a756a, 0xffffff),
    },
    Accent {
        id: "green",
        name: "Green",
        dark: (0x6fdc6f, 0x062006),
        light: (0x2b7a30, 0xffffff),
    },
    Accent {
        id: "gold",
        name: "Gold",
        dark: (0xf5c542, 0x2a2000),
        light: (0x856400, 0xffffff),
    },
    Accent {
        id: "mono",
        name: "Mono",
        dark: (0xf5f5f5, 0x111113),
        light: (0x111113, 0xffffff),
    },
];

pub const DEFAULT_ACCENT: &str = "orange";

// The page's color in each theme (the accent must stand out from it).
const DARK_BG: u32 = 0x0f0f10;
const LIGHT_BG: u32 = 0xf4f4f5;

/// "#rrggbb": the user's own color.
pub fn custom_accent(choice: &str) -> Option<u32> {
    let hex = choice.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// One of the accents' ids, or "#rrggbb".
pub fn is_accent_choice(choice: &str) -> bool {
    custom_accent(choice).is_some() || ACCENTS.iter().any(|a| a.id == choice)
}

/// The accent's color and the color of text on it, for the theme; an
/// unknown choice is the default accent.
pub fn accent_variant(choice: &str, dark: bool) -> (u32, u32) {
    if let Some(rgb) = custom_accent(choice) {
        return custom_variant(rgb, dark);
    }
    let a = ACCENTS.iter().find(|a| a.id == choice).unwrap_or(&ACCENTS[0]);
    if dark { a.dark } else { a.light }
}

fn channels(rgb: u32) -> [f64; 3] {
    [(rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255].map(|v| f64::from(v as u8))
}

fn luminance(rgb: u32) -> f64 {
    let [r, g, b] = channels(rgb).map(|v| {
        let c = v / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The WCAG contrast ratio of two colors.
pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn hsl_of(rgb: u32) -> (f64, f64, f64) {
    let [r, g, b] = channels(rgb).map(|v| v / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if max == g {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> u32 {
    let k = |n: f64| (n + h / 30.0) % 12.0;
    let a = s * l.min(1.0 - l);
    let f = |n: f64| l - a * (-1f64).max((k(n) - 3.0).min((9.0 - k(n)).min(1.0)));
    let byte = |v: f64| (v * 255.0).clamp(0.0, 255.0).round() as u32;
    (byte(f(0.0)) << 16) | (byte(f(8.0)) << 8) | byte(f(4.0))
}

/// The user's own color for the theme: for the dark one lightened until it
/// stands out from the page with dark text on it, for the light one
/// darkened until white text reads on it, both to WCAG AA.
fn custom_variant(rgb: u32, dark: bool) -> (u32, u32) {
    let (h, s, own_l) = hsl_of(rgb);
    let mut color = rgb;
    if dark {
        let mut l = own_l.max(0.55);
        while l <= 1.0 {
            color = hsl_to_rgb(h, s, l);
            if contrast(color, DARK_BG) >= 4.5 && contrast(color, 0x111113) >= 4.5 {
                break;
            }
            l += 0.02;
        }
        (color, hsl_to_rgb(h, s.min(0.8), 0.07))
    } else {
        let mut l = own_l.min(0.5);
        while l >= 0.0 {
            color = hsl_to_rgb(h, s, l);
            if contrast(color, LIGHT_BG) >= 4.5 && contrast(color, 0xffffff) >= 4.5 {
                break;
            }
            l -= 0.02;
        }
        (color, 0xffffff)
    }
}

// --- wallpapers ---

/// The wallpapers' patterns, with their names: ostriches in the accent
/// color, a photo, or nothing.
pub const PATTERNS: &[(&str, &str)] = &[
    ("running", "Running"),
    ("large", "Large"),
    ("heads", "Heads"),
    ("photo", "Photo"),
    ("none", "None"),
];

/// A wallpaper: its pattern and brightness (1 to 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wallpaper {
    pub pattern: String,
    pub brightness: u8,
}

impl Default for Wallpaper {
    fn default() -> Self {
        Wallpaper {
            pattern: "running".into(),
            brightness: 2,
        }
    }
}

impl Wallpaper {
    /// `None` for a pattern this app does not know (a newer app's).
    pub fn read(pattern: &str, brightness: u8) -> Option<Wallpaper> {
        PATTERNS.iter().any(|(p, _)| *p == pattern).then(|| Wallpaper {
            pattern: pattern.to_owned(),
            brightness: if matches!(brightness, 1 | 3) { brightness } else { 2 },
        })
    }

    /// The pattern's opacity, or the photo's (how much of it shows through
    /// the page's color), for the theme.
    pub fn opacity(&self, dark: bool) -> f32 {
        let level = usize::from(self.brightness.clamp(1, 3) - 1);
        match (self.pattern == "photo", dark) {
            (false, true) => [0.2, 0.34, 0.5][level],
            (false, false) => [0.13, 0.22, 0.32][level],
            (true, true) => [0.35, 0.55, 0.75][level],
            (true, false) => [0.4, 0.6, 0.8][level],
        }
    }

    /// The tile's size, in logical pixels, of a pattern of ostriches.
    pub fn tile(&self) -> Option<u32> {
        match self.pattern.as_str() {
            "running" | "heads" => Some(600),
            "large" => Some(900),
            _ => None,
        }
    }
}

/// A chat's own look, instead of the device-wide one: set by the user for
/// themselves, or by a member for everyone (a message).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper: Option<Wallpaper>,
}

impl ChatLook {
    /// What this app can use of a look; `None` if nothing.
    pub fn read(accent: Option<&str>, wallpaper: Option<&Wallpaper>) -> Option<ChatLook> {
        let look = ChatLook {
            accent: accent.filter(|a| is_accent_choice(a)).map(str::to_owned),
            wallpaper: wallpaper.and_then(|w| Wallpaper::read(&w.pattern, w.brightness)),
        };
        (look.accent.is_some() || look.wallpaper.is_some()).then_some(look)
    }

    fn checked(&self) -> Option<ChatLook> {
        Self::read(self.accent.as_deref(), self.wallpaper.as_ref())
    }

    /// The entry of a message that sets it for everyone; `None`: reset.
    pub fn entry(look: Option<&ChatLook>, photo: Option<crate::payload::Attachment>) -> LookEntry {
        let Some(look) = look else { return LookEntry::default() };
        LookEntry {
            accent: look.accent.clone().unwrap_or_default(),
            wallpaper: look.wallpaper.as_ref().map(|w| (w.pattern.clone(), w.brightness)),
            photo,
        }
    }
}

/// The text of a message that sets a chat's look for everyone.
pub fn entry_text(reset: bool) -> &'static str {
    if reset {
        "🎨 Reset the chat's wallpaper"
    } else {
        "🎨 Set a new wallpaper for the chat"
    }
}

/// The newest look a member set for everyone; `look` `None`: reset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedLook {
    pub look: Option<ChatLook>,
    pub at: String,
    #[serde(rename = "messageId")]
    pub message_id: String,
}

/// The chats' own looks of an account, as kept on the device: the user's
/// own ones ("for me") and those set for everyone by a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLooks {
    #[serde(default)]
    pub mine: HashMap<String, ChatLook>,
    #[serde(default)]
    pub shared: HashMap<String, SharedLook>,
}

/// What a chat draws: the accent (`None`: the device-wide one), the
/// wallpaper, and whose photo it is when the wallpaper is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub accent: Option<String>,
    pub wallpaper: Wallpaper,
    pub photo: PhotoOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoOf {
    Mine,
    Shared,
    Device,
}

impl PhotoOf {
    pub fn key(self) -> &'static str {
        match self {
            PhotoOf::Mine => "mine",
            PhotoOf::Shared => "shared",
            PhotoOf::Device => "device",
        }
    }
}

impl ChatLooks {
    pub fn mine_of(&self, chat_id: &str) -> Option<&ChatLook> {
        self.mine.get(chat_id)
    }

    pub fn shared_of(&self, chat_id: &str) -> Option<&ChatLook> {
        self.shared.get(chat_id).and_then(|s| s.look.as_ref())
    }

    /// Records a look message of the chat; `false` if an equal or newer one
    /// is known already. A photo wallpaper without its photo is none.
    pub fn record_shared(&mut self, chat_id: &str, entry: &LookEntry, message_id: &str, created_at: &str) -> bool {
        if let Some(known) = self.shared.get(chat_id)
            && (known.message_id == message_id || known.at.as_str() >= created_at)
        {
            return false;
        }
        let wallpaper = entry.wallpaper.as_ref().map(|(p, b)| Wallpaper {
            pattern: p.clone(),
            brightness: *b,
        });
        let mut look = ChatLook::read(Some(entry.accent.as_str()).filter(|a| !a.is_empty()), wallpaper.as_ref());
        if let Some(l) = look.as_mut()
            && l.wallpaper.as_ref().is_some_and(|w| w.pattern == "photo")
            && entry.photo.is_none()
        {
            l.wallpaper = None;
        }
        let look = look.and_then(|l| l.checked());
        self.shared.insert(
            chat_id.to_owned(),
            SharedLook {
                look,
                at: created_at.to_owned(),
                message_id: message_id.to_owned(),
            },
        );
        true
    }

    /// The user's own look first, then the chat's, then the device-wide
    /// one; a photo wallpaper whose photo is not on this device falls
    /// through to the next.
    pub fn resolve(&self, chat_id: &str, device: &Wallpaper, has_photo: impl Fn(PhotoOf) -> bool) -> Resolved {
        let mine = self.mine_of(chat_id);
        let shared = self.shared_of(chat_id);
        let candidates = [
            (mine.and_then(|l| l.wallpaper.as_ref()), PhotoOf::Mine),
            (shared.and_then(|l| l.wallpaper.as_ref()), PhotoOf::Shared),
            (Some(device), PhotoOf::Device),
        ];
        let (wallpaper, photo) = candidates
            .into_iter()
            .find_map(|(w, of)| {
                let w = w.and_then(|w| Wallpaper::read(&w.pattern, w.brightness))?;
                (w.pattern != "photo" || has_photo(of)).then_some((w, of))
            })
            .unwrap_or_else(|| (Wallpaper::default(), PhotoOf::Device));
        let accent = mine
            .and_then(|l| l.accent.clone())
            .or_else(|| shared.and_then(|l| l.accent.clone()))
            .filter(|a| is_accent_choice(a));
        Resolved { accent, wallpaper, photo }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_accents_read() {
        for (rgb, dark) in [(0x00ff00, true), (0x202020, true), (0xffff00, false), (0x00ffff, false)] {
            let (accent, on) = custom_variant(rgb, dark);
            assert!(contrast(accent, on) >= 4.5, "{rgb:06x} {dark}");
            assert!(contrast(accent, if dark { DARK_BG } else { LIGHT_BG }) >= 4.5);
        }
        assert_eq!(accent_variant("teal", true), (0x3ed6c5, 0x03211d));
        assert_eq!(accent_variant("nope", false), (0xb84e08, 0xffffff));
        assert!(is_accent_choice("#A0b1c2") && !is_accent_choice("#abc") && !is_accent_choice("cyan"));
    }

    #[test]
    fn looks_resolve_in_order() {
        let mut looks = ChatLooks::default();
        let device = Wallpaper::default();
        let entry = LookEntry {
            accent: "teal".into(),
            wallpaper: Some(("heads".into(), 3)),
            photo: None,
        };
        assert!(looks.record_shared("c", &entry, "m1", "2026-01-02T00:00:00Z"));
        // An older one does not replace it.
        assert!(!looks.record_shared("c", &LookEntry::default(), "m0", "2026-01-01T00:00:00Z"));
        let r = looks.resolve("c", &device, |_| false);
        assert_eq!((r.accent.as_deref(), r.wallpaper.pattern.as_str()), (Some("teal"), "heads"));

        looks.mine.insert(
            "c".into(),
            ChatLook {
                accent: Some("pink".into()),
                wallpaper: Some(Wallpaper {
                    pattern: "photo".into(),
                    brightness: 1,
                }),
            },
        );
        // Its photo is not here: the chat's wallpaper shows.
        let r = looks.resolve("c", &device, |_| false);
        assert_eq!((r.accent.as_deref(), r.wallpaper.pattern.as_str()), (Some("pink"), "heads"));
        let r = looks.resolve("c", &device, |of| of == PhotoOf::Mine);
        assert_eq!((r.wallpaper.pattern.as_str(), r.photo), ("photo", PhotoOf::Mine));

        // A photo wallpaper sent without its photo is none.
        let photo = LookEntry {
            accent: String::new(),
            wallpaper: Some(("photo".into(), 2)),
            photo: None,
        };
        assert!(looks.record_shared("d", &photo, "m2", "2026-01-03T00:00:00Z"));
        assert_eq!(looks.shared_of("d"), None);

        // Kept the same as the apps keep it.
        let json = serde_json::to_string(&looks.shared["c"]).unwrap();
        assert!(json.contains("\"messageId\":\"m1\""), "{json}");
    }
}
