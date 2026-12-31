//! Settings → Appearance beyond the theme, the accent and the wallpaper:
//! the text size, the chats list's rows and pure black, kept as the apps
//! keep them (mobile-web features/settings/personalization.ts) under the
//! same name, so the Electron app's choice comes over and a synced look
//! reads the same.

use serde_json::{Map, Value, json};
use slint::ComponentHandle as _;

use super::Controller;
use crate::{AppWindow, Prefs, Theme};

pub(super) const PERSONALIZATION_KEY: &str = "ostrich-personalization";

/// The apps' text sizes and how much larger each makes the text.
const TEXT_SIZES: [(&str, f32); 4] = [("s", 0.9), ("m", 1.0), ("l", 1.15), ("xl", 1.3)];
const DENSITIES: [&str; 3] = ["comfortable", "compact", "minimal"];

#[derive(Debug, Clone, PartialEq)]
pub struct LookPrefs {
    pub text_size: String,
    pub density: String,
    pub pure_black: bool,
}

impl Default for LookPrefs {
    fn default() -> Self {
        Self {
            text_size: "m".into(),
            density: "comfortable".into(),
            pure_black: false,
        }
    }
}

impl LookPrefs {
    /// What any app version wrote: unknown values are the defaults.
    pub fn read(value: &Value) -> Self {
        let d = Self::default();
        let pick = |key: &str, allowed: &[&str], default: String| {
            value[key]
                .as_str()
                .filter(|v| allowed.contains(v))
                .map(str::to_owned)
                .unwrap_or(default)
        };
        Self {
            text_size: pick("textSize", &TEXT_SIZES.map(|t| t.0), d.text_size),
            density: pick("density", &DENSITIES, d.density),
            pure_black: value["pureBlack"].as_bool().unwrap_or(false),
        }
    }

    pub fn scale(&self) -> f32 {
        TEXT_SIZES.iter().find(|t| t.0 == self.text_size).map_or(1.0, |t| t.1)
    }

    /// Into the apps' object, keeping what else it holds.
    pub fn write_into(&self, value: &mut Value) {
        if !value.is_object() {
            *value = Value::Object(Map::new());
        }
        value["textSize"] = json!(self.text_size);
        value["density"] = json!(self.density);
        value["pureBlack"] = json!(self.pure_black);
    }
}

impl Controller {
    pub(super) fn wire_prefs(&self, w: &AppWindow) {
        self.apply_prefs(w);
        let c = self.clone();
        w.global::<Prefs>().on_set_look_prefs(move |size, density, black| {
            let mut value = c.personalization();
            let mut prefs = LookPrefs::read(&value);
            if !size.is_empty() {
                prefs.text_size = size.to_string();
            }
            prefs.density = density.to_string();
            prefs.pure_black = black;
            prefs.write_into(&mut value);
            let _ = c.store.write(PERSONALIZATION_KEY, value.to_string().as_bytes());
            if let Some(w) = c.window.upgrade() {
                set_prefs(&w, &LookPrefs::read(&value));
            }
            c.look_changed();
        });
    }

    /// The apps' personalization object, as kept on this device.
    pub(super) fn personalization(&self) -> Value {
        self.store
            .read_string(PERSONALIZATION_KEY)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}))
    }

    pub(super) fn apply_prefs(&self, w: &AppWindow) {
        set_prefs(w, &LookPrefs::read(&self.personalization()));
        self.render_sync(w);
    }
}

fn set_prefs(w: &AppWindow, prefs: &LookPrefs) {
    let t = w.global::<Theme>();
    t.set_text_scale(prefs.scale());
    t.set_density(prefs.density.clone().into());
    t.set_pure_black(prefs.pure_black);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_keeps_the_apps_object() {
        let mut v = json!({"textSize": "xl", "density": "minimal", "pureBlack": true, "animations": false});
        let p = LookPrefs::read(&v);
        assert_eq!((p.text_size.as_str(), p.density.as_str(), p.pure_black), ("xl", "minimal", true));
        assert_eq!(p.scale(), 1.3);
        let odd = LookPrefs::read(&json!({"textSize": "huge", "density": 3}));
        assert_eq!(odd, LookPrefs::default());
        LookPrefs::default().write_into(&mut v);
        assert_eq!(v["animations"], false);
        assert_eq!(v["textSize"], "m");
    }
}
