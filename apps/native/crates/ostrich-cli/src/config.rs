//! Preferences of this computer, like the web's per-device settings:
//! settings.json in the config directory, as the Go CLI kept them.

use ostrich_core::look;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// "terminal" (its own colors) or "ostrich" (the apps' theme).
    pub colors: String,
    /// Ostrich's theme: "system", "light" or "dark".
    pub theme: String,
    /// An accent id, or "#rrggbb".
    pub accent: String,
    /// Ring the terminal bell for new messages in other chats.
    pub bell: bool,
    /// Take the theme and accent from the apps' synced settings, and save
    /// them there.
    pub sync_look: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            colors: "terminal".into(),
            theme: "system".into(),
            accent: look::DEFAULT_ACCENT.into(),
            bell: true,
            sync_look: false,
        }
    }
}

fn path() -> Option<std::path::PathBuf> {
    Some(crate::files::dir()?.join("settings.json"))
}

impl Config {
    pub fn load() -> Config {
        let mut cfg: Config = path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        if !matches!(cfg.theme.as_str(), "system" | "light" | "dark") {
            cfg.theme = "system".into();
        }
        if cfg.colors != "ostrich" {
            cfg.colors = "terminal".into();
        }
        if !look::is_accent_choice(&cfg.accent) {
            cfg.accent = look::DEFAULT_ACCENT.into();
        }
        cfg
    }

    /// Failures are ignored: the choice then lasts until the CLI is closed.
    pub fn save(&self) {
        if let (Some(p), Ok(data)) = (path(), serde_json::to_vec_pretty(self)) {
            let _ = crate::files::write_private(&p, &data);
        }
    }

    pub fn terminal_colors(&self) -> bool {
        self.colors != "ostrich"
    }
}
