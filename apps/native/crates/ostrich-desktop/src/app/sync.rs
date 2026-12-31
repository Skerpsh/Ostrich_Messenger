//! Settings sync (Settings → Appearance → "Sync across devices"), as the
//! apps do it (mobile-web features/settings/settings-sync.tsx): while it is
//! on, the theme, the accent, the wallpaper, the text size, the chats list
//! and the chats' own looks are saved on the server encrypted with the
//! account's key a moment after every change, and loaded when another
//! device saves them. Turning it on loads what is there first; if nothing
//! is, this device's settings are saved. Photos stay on their device.

use std::time::Duration;

use ostrich_core::look::{self, ChatLook, Wallpaper};
use serde_json::{Map, Value, json};
use slint::ComponentHandle as _;

use super::looks::{ACCENT_KEY, WALLPAPER_KEY};
use super::prefs::PERSONALIZATION_KEY;
use super::{Controller, THEME_KEY, set_dark};
use crate::{AppWindow, Prefs};

const SAVE_AFTER: Duration = Duration::from_millis(1200);

/// Where this device is with the synced settings.
#[derive(Default)]
pub(super) struct SyncState {
    /// The version on the server this device has (saved or loaded).
    known: Option<String>,
    /// A save on its way: its own event may come before its answer.
    saving: bool,
    /// Bumped by every change: only the last one of a burst saves.
    changes: u64,
}

/// What is synced, read from what any app version wrote: unknown values
/// are left out, and `None` if it is not settings at all.
#[derive(Debug, PartialEq)]
pub(super) struct Synced {
    dark: bool,
    accent: String,
    /// The apps' personalization object, without "sync".
    preferences: Map<String, Value>,
    wallpaper: Option<Wallpaper>,
    chats: Vec<(String, ChatLook)>,
}

impl Synced {
    pub(super) fn read(json: &str) -> Option<Synced> {
        let data: Value = serde_json::from_str(json).ok()?;
        let look = &data["look"];
        let accent = look["accent"].as_str().filter(|a| look::is_accent_choice(a))?;
        let mut preferences = look["preferences"].as_object().cloned().unwrap_or_default();
        preferences.remove("sync");
        let wallpaper = preferences
            .get("wallpaper")
            .and_then(|w| serde_json::from_value::<Wallpaper>(w.clone()).ok())
            .and_then(|w| Wallpaper::read(&w.pattern, w.brightness));
        let chats = data["chats"]
            .as_object()
            .map(|chats| {
                chats
                    .iter()
                    .filter_map(|(id, value)| {
                        let l = serde_json::from_value::<ChatLook>(value.clone()).ok()?;
                        Some((id.clone(), ChatLook::read(l.accent.as_deref(), l.wallpaper.as_ref())?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Synced {
            // This app has no "system" theme: it is dark unless light.
            dark: look["theme"].as_str() != Some("light"),
            accent: accent.to_owned(),
            preferences,
            wallpaper,
            chats,
        })
    }
}

impl Controller {
    pub(super) fn wire_sync(&self, w: &AppWindow) {
        let c = self.clone();
        w.global::<Prefs>().on_set_sync(move |on| c.set_sync(on));
    }

    pub(super) fn render_sync(&self, w: &AppWindow) {
        w.global::<Prefs>().set_sync_on(self.personalization()["sync"] == json!(true));
    }

    /// On for this device and an account to sync with; never under the
    /// duress PIN, which shows made-up chats.
    fn sync_on(&self) -> bool {
        let s = self.state.lock().unwrap();
        if s.account.is_none() || s.duress {
            return false;
        }
        drop(s);
        self.personalization()["sync"] == json!(true)
    }

    fn set_sync(&self, on: bool) {
        let mut value = self.personalization();
        if !value.is_object() {
            value = json!({});
        }
        value["sync"] = json!(on);
        let _ = self.store.write(PERSONALIZATION_KEY, value.to_string().as_bytes());
        self.ui(move |w| w.global::<Prefs>().set_sync_on(on));
        self.state.lock().unwrap().sync.known = None;
        if on {
            self.sync_now();
        }
    }

    /// Signed in, back online or turned on: load, or save if there is
    /// nothing.
    pub(super) fn sync_now(&self) {
        if !self.sync_on() {
            return;
        }
        let c = self.clone();
        self.rt.spawn(async move {
            if let Ok(false) = c.load_synced().await {
                let _ = c.save_synced().await;
            }
        });
    }

    /// The user changed the look: saved a moment later.
    pub(super) fn look_changed(&self) {
        if !self.sync_on() {
            return;
        }
        let changes = {
            let mut s = self.state.lock().unwrap();
            s.sync.changes += 1;
            s.sync.changes
        };
        let c = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(SAVE_AFTER).await;
            if c.state.lock().unwrap().sync.changes == changes {
                let _ = c.save_synced().await;
            }
        });
    }

    /// Another device saved.
    pub(super) async fn settings_changed(&self, version: String) {
        let skip = {
            let s = self.state.lock().unwrap();
            s.sync.saving || s.sync.known.as_deref() == Some(version.as_str())
        };
        if !skip && self.sync_on() {
            let _ = self.load_synced().await;
        }
    }

    /// True if something was loaded.
    async fn load_synced(&self) -> Result<bool, ()> {
        let Some(acc) = self.client() else { return Err(()) };
        let settings = acc.client.synced_settings(&acc.private_key, &acc.user_id).await.map_err(drop)?;
        let Some(settings) = settings else { return Ok(false) };
        if self.state.lock().unwrap().sync.known.as_deref() == Some(settings.version.as_str()) {
            return Ok(true);
        }
        if !self.sync_on() {
            return Err(());
        }
        if let Some(synced) = Synced::read(&settings.plain) {
            self.apply_synced(synced);
        }
        self.state.lock().unwrap().sync.known = Some(settings.version);
        Ok(true)
    }

    async fn save_synced(&self) -> Result<(), ()> {
        let Some(acc) = self.client() else { return Err(()) };
        if !self.sync_on() {
            return Err(());
        }
        let plain = self.synced_json().to_string();
        self.state.lock().unwrap().sync.saving = true;
        let saved = acc.client.save_synced_settings(&plain, &acc.private_key, &acc.user_id).await;
        let mut s = self.state.lock().unwrap();
        s.sync.saving = false;
        match saved {
            Ok(version) => {
                s.sync.known = Some(version);
                Ok(())
            }
            Err(_) => Err(()),
        }
    }

    /// This device's look, as the apps sync it.
    fn synced_json(&self) -> Value {
        let theme = if self.store.read_string(THEME_KEY).as_deref() == Some("light") {
            "light"
        } else {
            "dark"
        };
        let mut preferences = self.personalization();
        if !preferences.is_object() {
            preferences = json!({});
        }
        if let Some(p) = preferences.as_object_mut() {
            p.remove("sync");
        }
        let s = self.state.lock().unwrap();
        let (accent, wallpaper, mine) = s.look.synced();
        preferences["wallpaper"] = json!(wallpaper);
        json!({
            "v": 1,
            "look": { "theme": theme, "accent": accent, "preferences": preferences },
            "chats": mine,
        })
    }

    /// Takes another device's look; this device's "sync" stays on, and its
    /// photo wallpaper stays if the other one is a photo this one lacks.
    fn apply_synced(&self, synced: Synced) {
        let _ = self.store.write(THEME_KEY, if synced.dark { b"dark" } else { b"light" });
        let _ = self.store.write(ACCENT_KEY, synced.accent.as_bytes());
        if let Some(w) = synced.wallpaper.filter(|w| w.pattern != "photo" || self.has_device_photo()) {
            let _ = self.store.write(WALLPAPER_KEY, &serde_json::to_vec(&w).unwrap_or_default());
        }
        let mut preferences = Value::Object(synced.preferences);
        preferences["sync"] = json!(true);
        let _ = self.store.write(PERSONALIZATION_KEY, preferences.to_string().as_bytes());
        self.state.lock().unwrap().look.set_mine(synced.chats.into_iter().collect());
        self.save_looks();
        self.load_device_look();
        let dark = synced.dark;
        let c = self.clone();
        self.ui(move |w| {
            set_dark(w, dark);
            c.apply_prefs(w);
            c.apply_look_now(w);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_apps_sync() {
        let synced = Synced::read(
            r##"{"v":1,"look":{"theme":"system","accent":"#3ed6c5","preferences":{"textSize":"l","sync":true,
            "wallpaper":{"pattern":"heads","brightness":2}}},
            "chats":{"a":{"accent":"pink"},"b":{"accent":"no such"},"c":{}}}"##,
        )
        .unwrap();
        assert!(synced.dark);
        assert_eq!(synced.accent, "#3ed6c5");
        assert_eq!(synced.preferences.get("textSize"), Some(&json!("l")));
        assert!(!synced.preferences.contains_key("sync"));
        assert_eq!(synced.wallpaper.as_ref().map(|w| w.pattern.as_str()), Some("heads"));
        assert_eq!(synced.chats.len(), 1);
        assert_eq!(synced.chats[0].0, "a");
        assert!(Synced::read(r#"{"look":{"theme":"light"}}"#).is_none());
        assert!(Synced::read("not json").is_none());
    }
}
