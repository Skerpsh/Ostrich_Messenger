//! Settings → Account: changing the username or the password, and deleting
//! the account, as the apps' account forms do. Opened with the duress PIN
//! nothing reaches the server: the username cannot be changed "yet", a new
//! password only looks saved, and deleting wipes this device instead.

use std::time::Duration;

use ostrich_core::crypto;
use slint::ComponentHandle as _;

use super::{Controller, error_text, now_ms};
use crate::{AccountForms, AppWindow};

pub(super) const MIN_PASSWORD: usize = 8;
pub(super) const MAX_PASSWORD: usize = 128;
pub(super) const USERNAME_RULES: &str = "Username: 3–32 characters, letters, digits, _ . - only";

pub(super) fn username_valid(name: &str) -> bool {
    (3..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// "9 Jan 2027" for an ISO time; the time as given if it cannot be read.
fn date_of(iso: &str) -> String {
    crate::view::long_date(iso).unwrap_or_else(|| iso.to_owned())
}

impl Controller {
    pub(super) fn wire_account(&self, w: &AppWindow) {
        let a = w.global::<AccountForms>();
        let c = self.clone();
        a.on_change_username(move |name, password| c.change_username(name.to_string(), password.to_string()));
        let c = self.clone();
        a.on_change_password(move |current, new, repeat| c.change_password(current.to_string(), new.to_string(), repeat.to_string()));
        let c = self.clone();
        a.on_delete_account(move |password, id| c.delete_account(password.to_string(), id.to_string()));
    }

    fn account_result(&self, error: String, notice: String) {
        self.ui(move |w| {
            let a = w.global::<AccountForms>();
            a.set_busy(false);
            a.set_error(error.into());
            a.set_notice(notice.into());
        });
    }

    /// When Settings opens: whether the username can be changed now.
    pub(super) fn load_account_forms(&self) {
        self.ui(|w| {
            let a = w.global::<AccountForms>();
            a.set_form("".into());
            a.set_error("".into());
            a.set_notice("".into());
            a.set_confirming(false);
        });
        if let Some(fake) = self.fake() {
            let wait = fake.username_change_at.as_deref().map(date_of).unwrap_or_default();
            self.ui(move |w| w.global::<AccountForms>().set_username_wait(wait.into()));
            return;
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            if let Ok(me) = acc.client.me().await {
                let wait = me
                    .next_username_change_at
                    .filter(|at| crate::view::millis_of(at).is_some_and(|t| t > now_ms()))
                    .map(|at| date_of(&at))
                    .unwrap_or_default();
                c.ui(move |w| w.global::<AccountForms>().set_username_wait(wait.into()));
            }
        });
    }

    fn change_username(&self, name: String, password: String) {
        let name = name.trim().trim_start_matches('@').to_owned();
        if !username_valid(&name) {
            return self.account_result(USERNAME_RULES.into(), String::new());
        }
        if password.is_empty() {
            return self.account_result("Password is required".into(), String::new());
        }
        if self.fake().is_some() {
            // Never now under the duress PIN (the form says until when).
            return self.account_result("Failed to change username".into(), String::new());
        }
        let Some(acc) = self.client() else { return };
        self.ui(|w| w.global::<AccountForms>().set_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.change_username(&name, &password).await {
                Ok(me) => {
                    // The session remembers the name the app shows.
                    if let Some(mut saved) = c.secrets.session() {
                        saved.username = me.username.clone();
                        let _ = c.secrets.save_session(&saved);
                    }
                    let wait = me
                        .next_username_change_at
                        .filter(|at| crate::view::millis_of(at).is_some_and(|t| t > now_ms()))
                        .map(|at| date_of(&at))
                        .unwrap_or_default();
                    let username = me.username;
                    c.ui(move |w| {
                        w.set_own_initial(crate::view::initial_of(&username).into());
                        w.set_username(username.into());
                        let a = w.global::<AccountForms>();
                        a.set_username_wait(wait.into());
                        a.set_form("".into());
                    });
                    c.account_result(String::new(), "Username changed. Use the new one to log in.".into());
                }
                Err(e) => c.account_result(error_text(&e), String::new()),
            }
        });
    }

    fn change_password(&self, current: String, new: String, repeat: String) {
        if current.is_empty() {
            return self.account_result("Current password is required".into(), String::new());
        }
        if new.chars().count() < MIN_PASSWORD {
            return self.account_result(format!("New password must be at least {MIN_PASSWORD} characters"), String::new());
        }
        if new.chars().count() > MAX_PASSWORD {
            return self.account_result(format!("New password must be at most {MAX_PASSWORD} characters"), String::new());
        }
        if new != repeat {
            return self.account_result("New passwords do not match".into(), String::new());
        }
        let duress = self.fake().is_some();
        let acc = self.client();
        self.ui(|w| w.global::<AccountForms>().set_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            let result = if duress {
                // It only looks changed.
                tokio::time::sleep(Duration::from_millis(900)).await;
                Ok(())
            } else if let Some(acc) = acc {
                acc.client.change_password(&current, &new).await.map_err(|e| error_text(&e))
            } else {
                Err("Not logged in".to_owned())
            };
            match result {
                Ok(()) => {
                    c.ui(|w| w.global::<AccountForms>().set_form("".into()));
                    c.account_result(String::new(), "Password changed. Other devices have been logged out.".into());
                }
                Err(e) => c.account_result(e, String::new()),
            }
        });
    }

    /// Needs the password and the OstrichID, and a second press.
    fn delete_account(&self, password: String, ostrich_id: String) {
        let id = crypto::normalize_ostrich_id(&ostrich_id);
        let (Some(id), false) = (id, password.is_empty()) else {
            return self.account_result("Enter your password and OstrichID".into(), String::new());
        };
        let confirming = self.window.upgrade().is_some_and(|w| w.global::<AccountForms>().get_confirming());
        if !confirming {
            self.account_result(String::new(), String::new());
            self.ui(|w| w.global::<AccountForms>().set_confirming(true));
            return;
        }
        // The account stays; this device is wiped, so it looks deleted.
        if self.fake().is_some() {
            return self.wipe();
        }
        let Some(acc) = self.client() else { return };
        self.ui(|w| w.global::<AccountForms>().set_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.delete_account(&password, &id).await {
                Ok(()) => {
                    c.ui(|w| w.global::<AccountForms>().set_busy(false));
                    c.logout();
                }
                Err(e) => {
                    c.ui(|w| w.global::<AccountForms>().set_confirming(false));
                    c.account_result(error_text(&e), String::new());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert!(username_valid("anna_2.b-c"));
        assert!(!username_valid("ab"));
        assert!(!username_valid("has space"));
        assert!(!username_valid(&"a".repeat(33)));
        assert!(!username_valid("ünï"));
    }
}
