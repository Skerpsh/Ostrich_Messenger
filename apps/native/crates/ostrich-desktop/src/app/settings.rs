//! Settings: privacy, the app lock with its wipe and duress PINs ("Head in
//! the sand"), the background lock, and the account.

use ostrich_core::api::NewMessage;
use ostrich_core::fake::FakeData;
use ostrich_core::lock::{DuressAlert, DuressConfig, valid_pin};
use ostrich_core::payload::{self, Payload};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Controller, error_text, now_ms};

/// The apps' names: "off" turns them off.
pub(super) const NOTIFY_KEY: &str = "ostrich-notifications";
pub(super) const PREVIEWS_KEY: &str = "ostrich-notification-previews";
/// Ostrich's support address, opened in the mail app from Settings.
const SUPPORT_EMAIL: &str = "support@ostrich-messenger.com";
use crate::view;
use crate::{AppWindow, ChatChoice, Groups, Prefs};

impl Controller {
    pub(super) fn wire_settings(&self, w: &AppWindow) {
        let p = w.global::<Prefs>();
        p.set_version(crate::update::version().into());
        let c = self.clone();
        p.on_open(move || {
            c.render_settings();
            c.load_sessions();
            c.load_recovery();
            c.load_disappear();
            c.load_own_avatar();
            c.look_settings_opened();
            c.load_account_forms();
        });
        let c = self.clone();
        p.on_submit_flow(move |current, new, repeat| c.submit_flow(current.to_string(), new.to_string(), repeat.to_string()));
        let c = self.clone();
        p.on_check_pin(move |pin| c.lock().is_pin(&pin).unwrap_or(false));
        let c = self.clone();
        p.on_set_wipe_after(move |on| {
            let r = c.lock().set_wipe_after_tries(on);
            c.settings_result(r.map_err(|e| e.to_string()), "");
        });
        let c = self.clone();
        p.on_set_background(move |minutes| {
            let r = c.lock().set_background_lock(u32::try_from(minutes).ok());
            c.settings_result(r.map_err(|e| e.to_string()), "");
        });
        let c = self.clone();
        p.on_toggle_safe(move |id| c.toggle_safe(id.to_string()));
        let c = self.clone();
        p.on_save_alert(move |chat, text| c.save_alert(chat.to_string(), text.to_string()));
        let c = self.clone();
        p.on_set_privacy(move |presence, receipts| c.set_privacy(presence, receipts));
        let c = self.clone();
        p.on_copy_text(move |what, text| {
            let Some(w) = c.window.upgrade() else { return };
            let text = if what == "username" {
                w.get_username().to_string()
            } else {
                text.to_string()
            };
            c.copy(text);
            w.global::<Prefs>().set_copied(what.clone());
            // "Copied" for a moment.
            let c = c.clone();
            c.rt.clone().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                c.ui(move |w| {
                    if w.global::<Prefs>().get_copied() == what {
                        w.global::<Prefs>().set_copied("".into());
                    }
                });
            });
        });
        p.on_contact_support(|| {
            let _ = open::that_detached(format!("mailto:{SUPPORT_EMAIL}"));
        });
        let c = self.clone();
        p.on_set_notify(move |on, previews| {
            let _ = c.store.write(NOTIFY_KEY, if on { b"on" } else { b"off" });
            let _ = c.store.write(PREVIEWS_KEY, if previews { b"on" } else { b"off" });
            c.render_notify();
        });
        let c = self.clone();
        p.on_logout(move || c.logout());
        let c = self.clone();
        p.on_logout_all(move || c.logout_all());
    }

    fn duress_config(&self) -> Option<DuressConfig> {
        DuressConfig::load(&self.store.clone())
    }

    /// Notifications on (the default), and with the message's text (the
    /// default of the Electron app, which this one replaces).
    pub(super) fn notify_settings(&self) -> (bool, bool) {
        let on = |k: &str| self.store.read_string(k).as_deref() != Some("off");
        (on(NOTIFY_KEY), on(PREVIEWS_KEY))
    }

    fn render_notify(&self) {
        let (on, previews) = self.notify_settings();
        self.ui(move |w| {
            let p = w.global::<Prefs>();
            p.set_notify_on(on);
            p.set_notify_previews(previews);
        });
    }

    /// One's profile link and its QR code.
    pub(super) fn render_profile_link(&self) {
        let server = self.server.clone();
        self.ui(move |w| {
            let link = super::invites::profile_link(&server, &w.get_username());
            let p = w.global::<Prefs>();
            if p.get_profile_link() != link.as_str() {
                if let Some(qr) = super::devices::qr_image(&link) {
                    p.set_profile_qr(slint::Image::from_rgba8(qr));
                }
                p.set_profile_link(link.into());
            }
        });
    }

    pub(super) fn render_settings(&self) {
        self.render_notify();
        self.render_profile_link();
        self.ui(|w| w.global::<Prefs>().set_copied("".into()));
        let (lock_on, wipe_on, wipe_after, background, duress_on) = {
            let lock = self.lock();
            match lock.config() {
                Some(c) => (
                    true,
                    c.wipe.is_some(),
                    c.wipe_after_tries,
                    c.background.map_or(-1, |m| m as i32),
                    c.duress.is_some(),
                ),
                None => (false, false, false, -1, false),
            }
        };
        let duress_config = self.duress_config().unwrap_or_default();
        let (in_duress, safe, alert, presence, receipts) = {
            let s = self.state.lock().unwrap();
            let Some(me) = s.me() else { return };
            let choices = |picked: &dyn Fn(&str) -> bool| -> Vec<ChatChoice> {
                s.chats
                    .iter()
                    .filter(|c| c.kind != "saved")
                    .map(|c| {
                        let title = view::chat_title(&me, c);
                        ChatChoice {
                            id: c.id.clone().into(),
                            initial: view::initial_of(&title).into(),
                            icon: crate::icons::chat_icon(&c.kind).into(),
                            title: title.into(),
                            picked: picked(&c.id),
                            ..Default::default()
                        }
                    })
                    .collect()
            };
            let alert_chat = duress_config.alert.as_ref().map(|a| a.chat_id.clone()).unwrap_or_default();
            (
                s.duress,
                choices(&|id| duress_config.shows(id)),
                choices(&|id| id == alert_chat),
                s.privacy.0,
                s.privacy.1,
            )
        };
        let alert_on = duress_config.alert.is_some();
        let alert_text = duress_config.alert.map(|a| a.text).unwrap_or_default();
        self.ui(move |w| {
            let p = w.global::<Prefs>();
            p.set_duress(in_duress);
            // Opened with the duress PIN it looks like a plain app lock.
            p.set_lock_on(lock_on);
            p.set_wipe_on(wipe_on && !in_duress);
            p.set_wipe_after_tries(wipe_after && !in_duress);
            p.set_background(background);
            p.set_duress_on(duress_on && !in_duress);
            p.set_safe_count(safe.iter().filter(|c| c.picked).count().to_string().into());
            p.set_safe_chats(ModelRc::new(VecModel::from(safe)));
            p.set_alert_chats(ModelRc::new(VecModel::from(alert)));
            p.set_alert_on(alert_on);
            p.set_alert_text(alert_text.into());
            p.set_show_presence(presence);
            p.set_read_receipts(receipts);
        });
    }

    fn settings_result(&self, result: Result<(), String>, notice: &'static str) {
        let ok = result.is_ok();
        let error = result.err().unwrap_or_default();
        self.ui(move |w| {
            let p = w.global::<Prefs>();
            p.set_error(error.into());
            if ok {
                p.set_flow("".into());
                p.set_notice(notice.into());
            }
        });
        self.render_settings();
    }

    fn submit_flow(&self, current: String, new: String, repeat: String) {
        let Some(w) = self.window.upgrade() else { return };
        let flow = w.global::<Prefs>().get_flow().to_string();
        let result = (|| -> Result<&'static str, String> {
            let mut lock = self.lock();
            if flow != "on" && !lock.is_pin(&current).map_err(|e| e.to_string())? {
                return Err("Wrong PIN".into());
            }
            let asks_new = matches!(flow.as_str(), "on" | "change" | "wipe-on" | "duress-on");
            if asks_new {
                if !valid_pin(&new) {
                    return Err("The PIN is 4 digits".into());
                }
                if new != repeat {
                    return Err("The two PINs differ".into());
                }
            }
            let e = |e: ostrich_core::Error| e.to_string();
            Ok(match flow.as_str() {
                "on" => {
                    lock.turn_on(&new).map_err(e)?;
                    "App lock is on"
                }
                "change" => {
                    lock.change_pin(&new).map_err(e)?;
                    "PIN changed"
                }
                "off" => {
                    lock.turn_off().map_err(e)?;
                    let mut store = self.store.clone();
                    let _ = ostrich_core::lock::LockStore::remove(&mut store, ostrich_core::lock::DURESS_KEY);
                    "App lock is off"
                }
                "wipe-on" => {
                    lock.set_wipe_pin(Some(&new)).map_err(e)?;
                    "Wipe PIN set"
                }
                "wipe-off" => {
                    lock.set_wipe_pin(None).map_err(e)?;
                    "Wipe PIN removed"
                }
                "duress-on" => {
                    lock.set_duress_pin(Some(&new)).map_err(e)?;
                    // Made up again, from the safe chats, when first needed.
                    let mut store = self.store.clone();
                    let _ = ostrich_core::lock::LockStore::remove(&mut store, ostrich_core::lock::DURESS_FAKE_KEY);
                    if self.duress_config().is_none() {
                        let mut store = self.store.clone();
                        DuressConfig::default().save(&mut store).map_err(e)?;
                    }
                    "Duress PIN set: choose the safe chats below"
                }
                "duress-off" => {
                    lock.set_duress_pin(None).map_err(e)?;
                    let mut store = self.store.clone();
                    let _ = ostrich_core::lock::LockStore::remove(&mut store, ostrich_core::lock::DURESS_KEY);
                    let _ = ostrich_core::lock::LockStore::remove(&mut store, ostrich_core::lock::DURESS_FAKE_KEY);
                    "Head in the sand is off"
                }
                _ => "",
            })
        })();
        match result {
            Ok(notice) => self.settings_result(Ok(()), notice),
            Err(e) => self.settings_result(Err(e), ""),
        }
    }

    fn toggle_safe(&self, chat_id: String) {
        let mut config = self.duress_config().unwrap_or_default();
        if config.shows(&chat_id) {
            config.safe.retain(|id| *id != chat_id);
        } else {
            config.safe.push(chat_id);
        }
        let mut store = self.store.clone();
        let r = config.save(&mut store).map_err(|e| e.to_string());
        self.settings_result(r, "");
    }

    fn save_alert(&self, chat_id: String, text: String) {
        let mut config = self.duress_config().unwrap_or_default();
        let chat_id = if chat_id.is_empty() {
            config.alert.as_ref().map(|a| a.chat_id.clone()).unwrap_or_default()
        } else {
            chat_id
        };
        if text.trim().is_empty() || chat_id.is_empty() {
            config.alert = None;
        } else if config.shows(&chat_id) {
            return self.settings_result(Err("The alert goes to a chat that is not shown with the duress PIN".into()), "");
        } else {
            config.alert = Some(DuressAlert {
                chat_id,
                text: text.trim().to_owned(),
            });
        }
        let mut store = self.store.clone();
        let on = config.alert.is_some();
        let r = config.save(&mut store).map_err(|e| e.to_string());
        self.settings_result(r, if on { "Silent alert saved" } else { "Silent alert off" });
    }

    fn set_privacy(&self, presence: bool, receipts: bool) {
        let Some(acc) = self.client() else { return };
        self.state.lock().unwrap().privacy = (presence, receipts);
        let c = self.clone();
        self.rt.spawn(async move {
            let r = acc.client.set_privacy(presence, receipts).await.map_err(|e| error_text(&e));
            if r.is_err()
                && let Ok(me) = acc.client.me().await
            {
                c.state.lock().unwrap().privacy = (me.show_presence, me.read_receipts);
            }
            c.settings_result(r, "");
        });
    }

    /// Fetches the account's privacy choices (shown in Settings).
    pub(super) fn load_privacy(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            if let Ok(me) = acc.client.me().await {
                c.state.lock().unwrap().privacy = (me.show_presence, me.read_receipts);
            }
        });
    }

    fn logout_all(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let _ = acc.client.logout_all().await;
            c.logout();
        });
    }

    // --- "Head in the sand" ---

    /// Whether a chat shows now: opened with the duress PIN, only the safe
    /// ones.
    pub(super) fn shown_filter(&self) -> Option<DuressConfig> {
        if !self.state.lock().unwrap().duress {
            return None;
        }
        Some(self.duress_config().unwrap_or_default())
    }

    /// Opened with the duress PIN: the made-up values Settings shows for
    /// recovery, "If I disappear" and devices (made the first time, from the
    /// safe chats, and kept). `None` when not.
    pub(super) fn fake(&self) -> Option<FakeData> {
        let config = self.shown_filter()?;
        if let Some(fake) = FakeData::load(&self.store) {
            return Some(fake);
        }
        let friends: Vec<(String, String)> = {
            let s = self.state.lock().unwrap();
            s.chats
                .iter()
                .filter(|c| c.kind == "direct" && !c.user_id.is_empty() && config.shows(&c.id))
                .map(|c| (c.user_id.clone(), c.username.clone()))
                .collect()
        };
        let fake = FakeData::make(&friends);
        let mut store = self.store.clone();
        let _ = fake.save(&mut store);
        Some(fake)
    }

    /// A change made while opened with the duress PIN: only the made-up
    /// values change.
    pub(super) fn change_fake(&self, change: impl FnOnce(&mut FakeData)) -> Option<FakeData> {
        let mut fake = self.fake()?;
        change(&mut fake);
        let mut store = self.store.clone();
        let _ = fake.save(&mut store);
        Some(fake)
    }

    /// A chat started while opened with the duress PIN stays shown then.
    pub(super) fn show_in_duress(&self, chat_id: &str) {
        if let Some(mut config) = self.shown_filter()
            && !config.shows(chat_id)
        {
            config.safe.push(chat_id.to_owned());
            let mut store = self.store.clone();
            let _ = config.save(&mut store);
        }
    }

    /// The silent alert, once each time the duress PIN opens the app: sent
    /// like any message, to a chat that is not shown.
    pub(super) fn send_duress_alert(&self) {
        let Some(alert) = self.shown_filter().and_then(|c| c.alert) else {
            return;
        };
        let (chat, opened) = {
            let s = self.state.lock().unwrap();
            if s.alert_sent == s.opened {
                return;
            }
            (s.chats.iter().find(|c| c.id == alert.chat_id).cloned(), s.opened)
        };
        let (Some(chat), Some(acc)) = (chat, self.client()) else { return };
        let id = ostrich_core::crypto::new_message_id();
        let text = payload::encode_payload(&Payload {
            text: alert.text.clone(),
            ..Default::default()
        });
        let Ok(content) = self.encrypt_for(&chat, &id, &text) else { return };
        self.state.lock().unwrap().alert_sent = opened;
        let c = self.clone();
        self.rt.spawn(async move {
            if acc
                .client
                .send_message(
                    &chat.id,
                    &NewMessage {
                        id,
                        content,
                        ..Default::default()
                    },
                )
                .await
                .is_err()
            {
                // Tried again with the next change of the list.
                c.state.lock().unwrap().alert_sent = 0;
            }
        });
    }

    // --- the background lock ---

    /// Every few seconds: the window hidden or minimized long enough locks
    /// the app (Settings → App lock → Lock in the background).
    pub(super) fn check_background(&self) {
        let Some(w) = self.window.upgrade() else { return };
        if w.get_screen() != "chats" {
            return;
        }
        let away = !w.window().is_visible() || w.window().is_minimized();
        let minutes = self.lock().config().and_then(|c| c.background);
        let since = {
            let mut s = self.state.lock().unwrap();
            if !away {
                s.away_since = None;
                return;
            }
            *s.away_since.get_or_insert(now_ms())
        };
        if let Some(m) = minutes
            && now_ms().saturating_sub(since) >= u64::from(m) * 60_000
        {
            self.lock_now();
            self.ui(|w| w.global::<Groups>().set_overlay("".into()));
        }
    }
}
