//! "If I disappear": messages written ahead, sent for the user by the server
//! when they have not opened Ostrich for the days they chose (core
//! disappear.rs). Opening the app, or using it, tells the server "I'm here",
//! and the days start again. Opened with the duress PIN, Settings shows and
//! changes made-up values instead (core fake.rs).

use ostrich_core::api::ApiError;
use ostrich_core::disappear::{self, DisappearStatus, MAX_MESSAGES};
use ostrich_core::fake::FakeLeftMessage;
use ostrich_core::payload::{self, Attachment, Payload};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::files::{MAX_FILES, Picked, read_files};
use super::{Controller, error_text, now_ms};
use ostrich_core::crypto::Decrypted;

use crate::view;
use crate::{ChatChoice, Disappear, LeftFile, LeftItem};

/// Once in this long at most, while the app is in use.
const ALIVE_EVERY_MS: u64 = 10 * 60 * 1000;

/// A message being written or changed.
#[derive(Default)]
pub struct LeftDraft {
    id: String,
    /// Files already in it, kept unless removed.
    kept: Vec<Attachment>,
    picked: Vec<Picked>,
    /// The OstrichID already in it (kept unless typed again).
    heir: String,
}

const WARNED: [&str; 4] = ["", "a week", "a day", "an hour"];

impl Controller {
    pub(super) fn wire_disappear(&self, w: &crate::AppWindow) {
        let d = w.global::<Disappear>();
        let c = self.clone();
        d.on_days_edited(move |days| c.days_edited(&days));
        let c = self.clone();
        d.on_save_days(move |days| {
            if let Ok(days) = days.trim().parse::<u32>() {
                c.set_days(days);
            }
        });
        let c = self.clone();
        d.on_turn_off(move || c.turn_off_disappear());
        let c = self.clone();
        d.on_delete(move |id| c.delete_left(id.to_string()));
        let c = self.clone();
        d.on_edit(move |id| c.edit_left(id.to_string()));
        let c = self.clone();
        d.on_add_files(move |photo| c.add_left_files(photo));
        let c = self.clone();
        d.on_remove_file(move |i| {
            if let (Some(draft), Ok(i)) = (c.state.lock().unwrap().left.as_mut(), usize::try_from(i)) {
                if i < draft.kept.len() {
                    draft.kept.remove(i);
                } else if i - draft.kept.len() < draft.picked.len() {
                    draft.picked.remove(i - draft.kept.len());
                }
            }
            c.show_left_files();
        });
        let c = self.clone();
        d.on_save(move |text, target, heir, ostrich_id| c.save_left(text.to_string(), target, heir, ostrich_id.to_string()));
        let c = self.clone();
        d.on_cancel(move || c.close_left_editor());
        let c = self.clone();
        d.on_dismiss_banner(move || {
            let mut s = c.state.lock().unwrap();
            s.banner_closed = banner_key(s.disappear.as_ref(), s.came_back);
            if s.disappear
                .as_ref()
                .and_then(|d| d.switch.as_ref())
                .and_then(|s| s.triggered_at.as_ref())
                .is_none()
            {
                s.came_back = 0;
            }
            drop(s);
            c.ui(|w| w.global::<Disappear>().set_banner("".into()));
        });
    }

    /// Settings opened, or changed on another device.
    pub(super) fn load_disappear(&self) {
        if let Some(fake) = self.fake() {
            return self.show_disappear(fake.disappear_status());
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.disappear().await {
                Ok(status) => c.show_disappear(status),
                Err(e) => c.disappear_notice(error_text(&e)),
            }
        });
    }

    /// "I'm here": when the app opens and while it is used, at most once in
    /// ten minutes.
    pub(super) fn alive(&self) {
        {
            let mut s = self.state.lock().unwrap();
            if s.account.is_none() || now_ms().saturating_sub(s.alive_at) < ALIVE_EVERY_MS {
                return;
            }
            s.alive_at = now_ms();
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.disappear_alive().await {
                Ok(alive) => {
                    // The user is here either way; what shows is made up then.
                    if let Some(fake) = c.fake() {
                        return c.show_disappear(fake.disappear_status());
                    }
                    if alive.was_warned > 0 {
                        c.state.lock().unwrap().came_back = alive.was_warned;
                    }
                    c.show_disappear(alive.status);
                }
                // Tried again next time.
                Err(_) => c.state.lock().unwrap().alive_at = 0,
            }
        });
    }

    fn disappear_notice(&self, text: String) {
        self.ui(move |w| w.global::<Disappear>().set_notice(text.into()));
    }

    fn show_disappear(&self, status: DisappearStatus) {
        let summary = match &status.switch {
            Some(s) if s.triggered_at.is_some() => format!(
                "It went off on {}: your messages were sent. Turn it on again to write new ones.",
                ostrich_core::show::full_date(s.triggered_at.as_deref().unwrap_or_default())
            ),
            Some(s) => format!(
                "On. You last opened Ostrich on {}; without you, it goes off on {}.",
                ostrich_core::show::full_date(&s.last_active_at),
                ostrich_core::show::full_date(s.due_at.as_deref().unwrap_or_default())
            ),
            None => "Off.".to_owned(),
        };
        let duress = self.shown_filter().is_some();
        let (items, banner) = {
            let mut s = self.state.lock().unwrap();
            // A warning before coming back is not told then.
            if duress {
                s.came_back = 0;
            }
            let items: Vec<LeftItem> = status
                .messages
                .iter()
                .map(|m| {
                    let chat = s.chats.iter().find(|c| c.id == m.chat_id);
                    let shown = match (s.me(), chat) {
                        (Some(me), Some(chat)) => match view::decrypt(&me, chat, &m.id, me.id, &m.content) {
                            Decrypted::Ok(plain) => Some(payload::decode_payload(&plain)),
                            _ => None,
                        },
                        _ => None,
                    };
                    LeftItem {
                        id: m.id.clone().into(),
                        title: match (s.me(), chat) {
                            (Some(me), Some(chat)) => view::chat_title(&me, chat),
                            _ => "A chat you left".to_owned(),
                        }
                        .into(),
                        text: if m.stale {
                            "Not sendable as it is: write it again".to_owned()
                        } else {
                            shown.as_ref().map(left_preview).unwrap_or_else(|| "…".to_owned())
                        }
                        .into(),
                        stale: m.stale,
                        group: chat.is_some_and(|c| c.kind == "group"),
                    }
                })
                .collect();
            s.disappear = Some(status.clone());
            let key = banner_key(s.disappear.as_ref(), s.came_back);
            let banner = if key.is_empty() || key == s.banner_closed {
                String::new()
            } else if let Some(at) = status.switch.as_ref().and_then(|s| s.triggered_at.as_deref()) {
                format!(
                    "\"If I disappear\" went off on {}: your messages were sent. Turn it on again in Settings.",
                    ostrich_core::show::full_date(at)
                )
            } else {
                format!(
                    "Welcome back. Your \"If I disappear\" messages were less than {} from being sent; the days start again now.",
                    WARNED[usize::from(s.came_back.min(3))]
                )
            };
            (items, banner)
        };
        let on = status.on();
        let gone_off = status.switch.as_ref().is_some_and(|s| s.triggered_at.is_some());
        let days = status.switch.as_ref().map(|s| s.days.to_string()).unwrap_or_default();
        self.ui(move |w| {
            let d = w.global::<Disappear>();
            d.set_summary(summary.into());
            d.set_on(on);
            d.set_gone_off(gone_off);
            d.set_saved_days(days.clone().into());
            d.set_days(days.into());
            d.set_days_problem("".into());
            d.set_messages(ModelRc::new(VecModel::from(items)));
            d.set_banner(banner.into());
        });
    }

    fn days_edited(&self, days: &str) {
        let problem = match days.trim().parse::<u32>() {
            Ok(n) => disappear::days_problem(n).unwrap_or_default(),
            Err(_) if days.trim().is_empty() => String::new(),
            Err(_) => format!("From {} to {} days", disappear::MIN_DAYS, disappear::MAX_DAYS),
        };
        self.ui(move |w| w.global::<Disappear>().set_days_problem(problem.into()));
    }

    /// A change: shown as the server answers (or as the made-up values are).
    fn disappear_call<F, Fut>(&self, call: F)
    where
        F: FnOnce(std::sync::Arc<super::Account>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<DisappearStatus, ApiError>> + Send,
    {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.disappear_notice(String::new());
        self.rt.spawn(async move {
            match call(acc).await {
                Ok(status) => c.show_disappear(status),
                Err(e) => c.disappear_notice(error_text(&e)),
            }
        });
    }

    fn set_days(&self, days: u32) {
        if disappear::days_problem(days).is_some() {
            return;
        }
        if let Some(fake) = self.change_fake(|fake| {
            let messages = fake.disappear.take().map(|d| d.messages).unwrap_or_default();
            fake.disappear = Some(ostrich_core::fake::FakeDisappear { days, messages });
        }) {
            return self.show_disappear(fake.disappear_status());
        }
        self.disappear_call(move |acc| async move { acc.client.set_disappear(days).await });
    }

    fn turn_off_disappear(&self) {
        self.close_left_editor();
        if let Some(fake) = self.change_fake(|fake| fake.disappear = None) {
            return self.show_disappear(fake.disappear_status());
        }
        self.disappear_call(|acc| async move { acc.client.turn_off_disappear().await });
    }

    fn delete_left(&self, id: String) {
        if let Some(fake) = self.change_fake(|fake| {
            if let Some(d) = fake.disappear.as_mut() {
                d.messages.retain(|m| m.id != id);
            }
        }) {
            return self.show_disappear(fake.disappear_status());
        }
        self.disappear_call(move |acc| async move { acc.client.delete_left_message(&id).await });
    }

    // --- the editor ---

    /// Opens the editor: a new message (""), or a saved one, decrypted here.
    fn edit_left(&self, id: String) {
        let shown = self.shown_filter();
        let (draft, text, target, targets, heir) = {
            let mut s = self.state.lock().unwrap();
            // Chats and groups; not Saved messages, nor rooms (their member
            // is a persona, made at each entry).
            let chats: Vec<(String, String, bool)> = s
                .chats
                .iter()
                .filter(|c| c.kind == "direct" || c.kind == "group")
                .filter(|c| shown.as_ref().is_none_or(|d| d.shows(&c.id)))
                .filter_map(|c| s.me().map(|me| (c.id.clone(), view::chat_title(&me, c), c.kind == "group")))
                .collect();
            let saved = s.disappear.as_ref().and_then(|d| d.messages.iter().find(|m| m.id == id)).cloned();
            if saved.is_none() && s.disappear.as_ref().is_some_and(|d| d.messages.len() >= MAX_MESSAGES) {
                drop(s);
                return self.disappear_notice(format!("Up to {MAX_MESSAGES} messages"));
            }
            let mut draft = LeftDraft {
                id: if saved.is_some() {
                    id
                } else {
                    ostrich_core::crypto::new_message_id()
                },
                ..Default::default()
            };
            let mut text = String::new();
            let mut target = 0;
            if let Some(m) = &saved {
                target = chats.iter().position(|(id, _, _)| id == &m.chat_id).map_or(0, |i| i + 1);
                let chat = s.chats.iter().find(|c| c.id == m.chat_id);
                if let (Some(me), Some(chat)) = (s.me(), chat)
                    && let Decrypted::Ok(plain) = view::decrypt(&me, chat, &m.id, me.id, &m.content)
                {
                    let p = payload::decode_payload(&plain);
                    text = p.text;
                    draft.kept = p.attachments;
                    draft.heir = p.heir;
                }
            }
            let heir = !draft.heir.is_empty();
            s.left_targets = chats.iter().map(|(id, _, _)| id.clone()).collect();
            s.left = Some(draft);
            // The first is none chosen yet.
            let mut targets = vec![ChatChoice::default()];
            targets.extend(chats.into_iter().map(|(id, title, group)| ChatChoice {
                id: id.into(),
                title: title.into(),
                icon: crate::icons::glyph(if group { "people-outline" } else { "person-outline" }).into(),
                ..Default::default()
            }));
            (s.left.is_some(), text, target, targets, heir)
        };
        if !draft {
            return;
        }
        self.ui(move |w| {
            let d = w.global::<Disappear>();
            d.set_targets(ModelRc::new(VecModel::from(targets)));
            d.set_picking(false);
            d.set_target(target as i32);
            d.set_text(text.into());
            d.set_heir(heir);
            d.set_heir_kept(heir);
            d.set_ostrich_id("".into());
            d.set_error("".into());
            d.set_saving(false);
            d.set_editing(true);
        });
        self.show_left_files();
    }

    fn close_left_editor(&self) {
        self.state.lock().unwrap().left = None;
        self.ui(|w| {
            let d = w.global::<Disappear>();
            d.set_editing(false);
            d.set_text("".into());
            d.set_ostrich_id("".into());
        });
    }

    fn show_left_files(&self) {
        let files: Vec<LeftFile> = {
            let s = self.state.lock().unwrap();
            let Some(draft) = s.left.as_ref() else { return };
            draft
                .kept
                .iter()
                .map(|a| (a.name.clone(), a.size))
                .chain(draft.picked.iter().map(|p| (p.name.clone(), p.bytes.len() as i64)))
                .map(|(name, size)| LeftFile {
                    name: name.into(),
                    size: view::format_size(size).into(),
                })
                .collect()
        };
        self.ui(move |w| {
            let d = w.global::<Disappear>();
            d.set_files(ModelRc::new(VecModel::from(files)));
            d.set_sending("".into());
        });
    }

    fn add_left_files(&self, photo: bool) {
        let c = self.clone();
        self.rt.spawn(async move {
            let dialog = if photo {
                rfd::AsyncFileDialog::new()
                    .set_title("Add photos")
                    .add_filter("Pictures", &["jpg", "jpeg", "png", "webp", "gif"])
            } else {
                rfd::AsyncFileDialog::new().set_title("Add files")
            };
            let Some(handles) = dialog.pick_files().await else {
                return;
            };
            let paths: Vec<_> = handles.iter().map(|h| h.path().to_path_buf()).collect();
            let Ok((picked, mut problem)) = tokio::task::spawn_blocking(move || read_files(paths)).await else {
                return;
            };
            {
                let mut s = c.state.lock().unwrap();
                let Some(draft) = s.left.as_mut() else { return };
                for p in picked {
                    if draft.kept.len() + draft.picked.len() >= MAX_FILES {
                        problem = Some(format!("Up to {MAX_FILES} files go with one message"));
                        break;
                    }
                    draft.picked.push(p);
                }
            }
            c.show_left_files();
            if let Some(problem) = problem {
                c.ui(move |w| w.global::<Disappear>().set_error(problem.into()));
            }
        });
    }

    fn save_left(&self, text: String, target: i32, heir: bool, typed_id: String) {
        let error = |c: &Controller, text: String| {
            c.ui(move |w| {
                let d = w.global::<Disappear>();
                d.set_error(text.into());
                d.set_saving(false);
            })
        };
        let (chat, id, kept, picked, kept_heir) = {
            let mut s = self.state.lock().unwrap();
            let chat_id = usize::try_from(target - 1).ok().and_then(|i| s.left_targets.get(i).cloned());
            let chat = chat_id.and_then(|id| s.chats.iter().find(|c| c.id == id).cloned());
            let Some(draft) = s.left.as_mut() else { return };
            let Some(chat) = chat else {
                drop(s);
                return error(self, "Choose whom it goes to".into());
            };
            if text.trim().is_empty() && draft.kept.is_empty() && draft.picked.is_empty() && !heir {
                drop(s);
                return error(self, "Write the message".into());
            }
            (
                chat,
                draft.id.clone(),
                draft.kept.clone(),
                std::mem::take(&mut draft.picked),
                draft.heir.clone(),
            )
        };
        let Some(acc) = self.client() else { return };
        self.ui(|w| {
            let d = w.global::<Disappear>();
            d.set_error("".into());
            d.set_saving(true);
        });
        let fake = self.shown_filter().is_some();
        let c = self.clone();
        self.rt.spawn(async move {
            let result: Result<(), String> = async {
                // A kept OstrichID is not typed again (it is in the message).
                let heir = if !heir {
                    String::new()
                } else if !kept_heir.is_empty() && typed_id.trim().is_empty() {
                    kept_heir
                } else {
                    acc.client
                        .checked_ostrich_id(&typed_id, &acc.private_key)
                        .await
                        .map_err(|e| error_text(&e))?
                };
                let mut attachments = kept;
                // Not uploaded when opened with the duress PIN: nothing goes
                // to the server then.
                if !fake {
                    for (i, p) in picked.iter().enumerate() {
                        let line = format!("Encrypting and sending file {} of {}…", i + 1, picked.len());
                        c.ui(move |w| w.global::<Disappear>().set_sending(line.into()));
                        let up = acc.client.upload_attachment(&p.bytes).await.map_err(|e| error_text(&e))?;
                        attachments.push(Attachment {
                            id: up.id,
                            key: up.key,
                            hash: up.hash,
                            name: p.name.clone(),
                            mime: p.mime.clone(),
                            size: p.bytes.len() as i64,
                            width: p.width,
                            height: p.height,
                            ..Default::default()
                        });
                    }
                }
                let plain = payload::encode_payload(&Payload {
                    text: text.trim().to_owned(),
                    attachments: attachments.clone(),
                    heir,
                    ..Default::default()
                });
                let content = c.encrypt_for(&chat, &id, &plain)?;
                if fake {
                    let message = FakeLeftMessage {
                        id: id.clone(),
                        chat_id: chat.id.clone(),
                        content,
                        minutes_ago: 0,
                    };
                    if let Some(fake) = c.change_fake(|fake| {
                        if let Some(d) = fake.disappear.as_mut() {
                            d.messages.retain(|m| m.id != message.id);
                            d.messages.push(message);
                        }
                    }) {
                        c.show_disappear(fake.disappear_status());
                    }
                    return Ok(());
                }
                let ids: Vec<String> = attachments.iter().map(|a| a.id.clone()).collect();
                let status = acc
                    .client
                    .save_left_message(&id, &chat.id, &content, &ids)
                    .await
                    .map_err(|e| error_text(&e))?;
                c.show_disappear(status);
                Ok(())
            }
            .await;
            match result {
                Ok(()) => c.close_left_editor(),
                Err(e) => {
                    // The files stay chosen, so saving can be tried again.
                    if let Some(draft) = c.state.lock().unwrap().left.as_mut() {
                        draft.picked = picked;
                    }
                    c.show_left_files();
                    error(&c, e);
                }
            }
        });
    }
}

/// What the banner over the chats is about: "" (nothing), the switch gone
/// off, or a warning sent before the user came back.
fn banner_key(status: Option<&DisappearStatus>, came_back: u8) -> String {
    match status.and_then(|d| d.switch.as_ref()).and_then(|s| s.triggered_at.as_deref()) {
        Some(at) => format!("off:{at}"),
        None if came_back > 0 => format!("back:{came_back}"),
        None => String::new(),
    }
}

/// A saved message in a line.
fn left_preview(p: &Payload) -> String {
    let mut line = String::new();
    if !p.heir.is_empty() {
        line.push_str("🔑 OstrichID · ");
    }
    let files = view::attachments_label(&p.attachments);
    line.push_str(match (p.text.as_str(), files.as_str()) {
        ("", "") => "…",
        ("", files) => files,
        (text, _) => text,
    });
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_banner() {
        let p = Payload {
            text: "Goodbye".into(),
            heir: "ABCDEFGHJKMNPQRSTVWX".into(),
            ..Default::default()
        };
        assert_eq!(left_preview(&p), "🔑 OstrichID · Goodbye");
        assert_eq!(left_preview(&Payload::default()), "…");
        let off: DisappearStatus = serde_json::from_str(
            r#"{"switch":{"days":7,"last_active_at":"x","due_at":null,"warned":3,"triggered_at":"2026-12-30T10:00:00.000Z"},"messages":[]}"#,
        )
        .unwrap();
        assert_eq!(banner_key(Some(&off), 0), "off:2026-12-30T10:00:00.000Z");
        assert_eq!(banner_key(None, 2), "back:2");
        assert_eq!(banner_key(None, 0), "");
    }
}
