//! The theme and accent synced with the apps (Settings → Appearance →
//! "Sync the theme with my devices"): kept in the account's synced
//! settings, encrypted with its key, next to what the apps keep there.

use ostrich_core::api::ApiError;
use ostrich_core::look;
use serde_json::{Value, json};

use super::App;

/// The theme and accent in the synced settings (None where unset or not
/// known here).
fn synced_look(data: &Value) -> (Option<String>, Option<String>) {
    let look = &data["look"];
    let theme = look["theme"]
        .as_str()
        .filter(|t| matches!(*t, "system" | "light" | "dark"))
        .map(str::to_owned);
    let accent = look["accent"].as_str().filter(|a| look::is_accent_choice(a)).map(str::to_owned);
    (theme, accent)
}

/// The synced settings with this theme and accent, the rest kept (or new
/// ones when there are none yet).
fn with_look(data: Option<Value>, theme: &str, accent: &str) -> Value {
    let mut data = match data {
        Some(v @ Value::Object(_)) => v,
        _ => json!({ "v": 1, "chats": {} }),
    };
    if !data["look"].is_object() {
        data["look"] = json!({ "preferences": {} });
    }
    data["look"]["theme"] = theme.into();
    data["look"]["accent"] = accent.into();
    data
}

impl App {
    /// Takes the theme and accent from the synced settings; with none there
    /// yet, this computer's are saved.
    pub(super) fn load_synced_look(&mut self) {
        if !self.cfg.sync_look {
            return;
        }
        let Some(u) = &self.user else { return };
        let (key, user_id) = (u.private_key.clone(), u.account.id.clone());
        self.with_client(
            move |c| async move { c.synced_settings(&key, &user_id).await },
            |app, result| {
                if !app.cfg.sync_look {
                    return;
                }
                match result {
                    Err(ApiError::SessionExpired) => app.sign_out("Your session has ended, please log in again"),
                    Err(_) => {}
                    Ok(None) => app.save_synced_look(),
                    Ok(Some(s)) => {
                        let data: Value = serde_json::from_str(&s.plain).unwrap_or(Value::Null);
                        let (theme, accent) = synced_look(&data);
                        let before = app.cfg.clone();
                        if let Some(t) = theme {
                            app.cfg.theme = t;
                        }
                        if let Some(a) = accent {
                            app.cfg.accent = a;
                        }
                        if app.cfg != before {
                            app.cfg.save();
                            app.apply_theme();
                        }
                    }
                }
            },
        );
    }

    /// Writes this computer's theme and accent into the synced settings,
    /// keeping what else is there (the apps' text size, chats' looks...).
    fn save_synced_look(&mut self) {
        if !self.cfg.sync_look {
            return;
        }
        let Some(u) = &self.user else { return };
        let (key, user_id) = (u.private_key.clone(), u.account.id.clone());
        let (theme, accent) = (self.cfg.theme.clone(), self.cfg.accent.clone());
        self.with_client(
            move |c| async move {
                let current = c.synced_settings(&key, &user_id).await?;
                let data = current.and_then(|s| serde_json::from_str(&s.plain).ok());
                let plain = with_look(data, &theme, &accent).to_string();
                c.save_synced_settings(&plain, &key, &user_id).await
            },
            |app, result| match result {
                Ok(_) => {}
                Err(ApiError::SessionExpired) => app.sign_out("Your session has ended, please log in again"),
                Err(e) => app.show_toast(format!("Could not sync the theme: {}", super::error_text(&e)), true),
            },
        );
    }

    /// A new theme or accent: saved, shown, and synced when that is on.
    pub(super) fn look_changed(&mut self) {
        self.cfg.save();
        self.apply_theme();
        self.save_synced_look();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_the_apps_sync() {
        let data = json!({"v":1,"look":{"theme":"light","accent":"blue","preferences":{"textSize":"l"}},"chats":{"a":1}});
        assert_eq!(synced_look(&data), (Some("light".into()), Some("blue".into())));
        let out = with_look(Some(data), "dark", "#3ed6c5");
        assert_eq!(out["look"]["preferences"]["textSize"], "l");
        assert_eq!(out["chats"]["a"], 1);
        assert_eq!(synced_look(&out), (Some("dark".into()), Some("#3ed6c5".into())));
        let fresh = with_look(None, "system", "orange");
        assert_eq!(fresh["v"], 1);
        assert!(fresh["look"]["preferences"].is_object());
        assert_eq!(synced_look(&json!({"look":{"theme":"pink","accent":"nope"}})), (None, None));
    }
}
