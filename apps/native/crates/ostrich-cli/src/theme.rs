//! Colors, in one of two ways (Settings → Appearance):
//!   - the terminal's own: no backgrounds at all, text in the 16 ANSI colors,
//!     so it looks at home in any theme, tmux or ssh (the default);
//!   - Ostrich's theme, the same as the apps': one even background, the
//!     theme's text colors and the accent.
//!
//! Nothing is drawn on a filled panel: lines and the color of the text do
//! the layout.

use ostrich_core::look;
use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub mode: Mode,
    /// The terminal's own colors.
    pub terminal: bool,
    pub bg: Color,
    pub text: Color,
    pub muted: Color,
    /// Dividers and borders.
    pub line: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub danger: Color,
    pub online: Color,
}

fn rgb(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `top` drawn with opacity `alpha` over `under`.
fn blend(top: u32, under: u32, alpha: f64) -> u32 {
    let ch = |v: u32, shift: u32| f64::from(((v >> shift) & 255) as u8);
    let mix = |shift| ((ch(top, shift) * alpha + ch(under, shift) * (1.0 - alpha)).round() as u32) << shift;
    mix(16) | mix(8) | mix(0)
}

/// The accents as ANSI colors, for the terminal's own colors.
fn ansi_accent(id: &str) -> Color {
    match id {
        "orange" | "gold" => Color::Indexed(3),
        "red" => Color::Indexed(1),
        "pink" | "purple" => Color::Indexed(5),
        "blue" => Color::Indexed(4),
        "teal" => Color::Indexed(6),
        "green" => Color::Indexed(2),
        _ => Color::Reset,
    }
}

/// The listed accent closest to a color of the user's own.
fn nearest_accent(rgb: u32) -> &'static str {
    let ch = |v: u32| [(v >> 16) & 255, (v >> 8) & 255, v & 255].map(|c| c as i64);
    let c = ch(rgb);
    look::ACCENTS
        .iter()
        .min_by_key(|a| {
            let v = ch(a.dark.0);
            (0..3).map(|i| (c[i] - v[i]).pow(2)).sum::<i64>()
        })
        .map_or(look::DEFAULT_ACCENT, |a| a.id)
}

pub fn accent_name(id: &str) -> String {
    if look::custom_accent(id).is_some() {
        return format!("Your own ({id})");
    }
    look::ACCENTS
        .iter()
        .find(|a| a.id == id)
        .unwrap_or(&look::ACCENTS[0])
        .name
        .to_owned()
}

impl Palette {
    pub fn new(terminal: bool, mode: Mode, accent: &str) -> Palette {
        if terminal {
            let id = match look::custom_accent(accent) {
                Some(rgb) => nearest_accent(rgb),
                None => accent,
            };
            return Palette {
                mode,
                terminal,
                bg: Color::Reset,
                text: Color::Reset,
                muted: Color::Indexed(8),
                line: Color::Indexed(8),
                accent: ansi_accent(id),
                on_accent: Color::Indexed(0),
                danger: Color::Indexed(1),
                online: Color::Indexed(2),
            };
        }
        let dark = mode == Mode::Dark;
        let (bg, text, muted, danger, online, line) = if dark {
            (0x0f0f10, 0xf5f5f5, 0x8e8e93, 0xff6b6b, 0x4cd964, 0xffffff)
        } else {
            (0xf4f4f5, 0x111113, 0x6e6e73, 0xc62828, 0x2e7d32, 0x000000)
        };
        let (accent_rgb, on) = look::accent_variant(accent, dark);
        Palette {
            mode,
            terminal,
            bg: rgb(bg),
            text: rgb(text),
            muted: rgb(muted),
            line: rgb(blend(line, bg, 0.22)),
            accent: rgb(accent_rgb),
            on_accent: rgb(on),
            danger: rgb(danger),
            online: rgb(online),
        }
    }

    /// A person's color: a name keeps its color, picked from the username.
    pub fn person(&self, username: &str) -> Color {
        let mut h: i64 = 0;
        for c in username.chars() {
            h = h.wrapping_mul(31).wrapping_add(c as i64);
        }
        let h = h.unsigned_abs() as usize;
        if self.terminal {
            // No black, white or the dim one.
            const ANSI: [u8; 12] = [1, 2, 3, 4, 5, 6, 9, 10, 11, 12, 13, 14];
            return Color::Indexed(ANSI[h % ANSI.len()]);
        }
        const COLORS: [u32; 10] = [
            0xe57373, 0xf06292, 0xba68c8, 0x7986cb, 0x4fc3f7, 0x4db6ac, 0x81c784, 0xffb74d, 0xa1887f, 0x90a4ae,
        ];
        rgb(COLORS[h % COLORS.len()])
    }
}
