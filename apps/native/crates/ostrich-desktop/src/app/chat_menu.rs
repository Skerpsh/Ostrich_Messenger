//! A chat's menu in the list (right click): pin it to the top, mute it,
//! block the other member, clear its history for oneself or delete it for
//! both, as in the apps. What cannot be undone asks first.

use slint::ComponentHandle as _;

use super::{Controller, error_text};
use crate::{AppWindow, ChatMenu, Groups};

impl Controller {
    pub(super) fn wire_chat_menu(&self, w: &AppWindow) {
        let m = w.global::<ChatMenu>();
        let c = self.clone();
        m.on_act(move |action, chat_id| c.chat_action(action.to_string(), chat_id.to_string(), false));
        let c = self.clone();
        m.on_confirm(move || {
            let Some(w) = c.window.upgrade() else { return };
            let m = w.global::<ChatMenu>();
            w.global::<Groups>().set_overlay("".into());
            c.chat_action(m.get_action().to_string(), m.get_chat_id().to_string(), true);
        });
    }

    pub(super) fn chat_action(&self, action: String, chat_id: String, confirmed: bool) {
        let Some(acc) = self.client() else { return };
        let Some(chat) = self.state.lock().unwrap().chats.iter().find(|c| c.id == chat_id).cloned() else {
            return;
        };
        let question = match action.as_str() {
            "Block" => Some((format!("Block @{}? They won't be able to message you.", chat.username), "Block")),
            "Clear" if chat.kind == "saved" => Some(("Clear Saved messages?".to_owned(), "Clear")),
            "Clear" => Some((
                format!("Clear the history for you? @{} keeps the messages.", chat.username),
                "Clear",
            )),
            "Delete" if chat.kind == "group" => Some(("Delete the group for all its members?".to_owned(), "Delete")),
            "Delete" => Some(("Delete the chat for both of you?".to_owned(), "Delete")),
            _ => None,
        };
        if let (Some((question, label)), false) = (question, confirmed) {
            return self.ui(move |w| {
                let m = w.global::<ChatMenu>();
                m.set_chat_id(chat_id.into());
                m.set_action(action.into());
                m.set_question(question.into());
                m.set_confirm_label(label.into());
                w.global::<Groups>().set_overlay("confirm".into());
            });
        }
        let c = self.clone();
        self.rt.spawn(async move {
            let client = &acc.client;
            let result = match action.as_str() {
                "Pin" | "Unpin" => client.set_chat_settings(&chat.id, Some(action == "Pin"), None).await,
                "Mute" | "Unmute" => client.set_chat_settings(&chat.id, None, Some(action == "Mute")).await,
                "Block" | "Unblock" => client.set_blocked(&chat.user_id, action == "Block").await,
                "Clear" | "Delete" => client.delete_chat(&chat.id, action == "Delete").await,
                _ => return,
            };
            if let Err(e) = result {
                let t = error_text(&e);
                return c.ui(move |w| w.set_status(t.into()));
            }
            if action == "Clear" || action == "Delete" {
                c.chat_gone(&chat.id).await;
            } else {
                c.reload_chats().await;
            }
        });
    }

    /// The chat is no longer in the list (cleared or deleted, here or by
    /// the other member): close it and forget what this device kept of it.
    pub(super) async fn chat_gone(&self, chat_id: &str) {
        let open = self.state.lock().unwrap().open.as_deref() == Some(chat_id);
        if open {
            self.close_chat();
        }
        self.forget_cached_chat(chat_id);
        self.drop_draft(chat_id);
        self.reload_chats().await;
    }
}
