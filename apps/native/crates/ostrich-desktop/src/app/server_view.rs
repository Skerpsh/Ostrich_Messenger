//! "What the server sees" of a chat or a message, as the apps show it: the
//! rows the server keeps, fetched when opened (not made up from what the app
//! knows), next to what stays inside the encryption. Also as the JSON the
//! server sent.

use ostrich_core::payload::Payload;
use ostrich_core::server_view::{CIPHERTEXT_PREVIEW, Row, chat_rows, hidden_of_chat, hidden_of_message, message_rows};
use serde_json::Value;
use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};

use super::{Controller, error_text};
use crate::view;
use crate::{Groups, ServerRow, ServerView};

/// What is being looked at.
#[derive(Clone)]
pub(super) struct Shown {
    chat_id: String,
    message_id: Option<String>,
    room: bool,
    /// The message as this device decrypted it.
    payload: Option<Payload>,
    view: Option<Value>,
}

impl Controller {
    pub(super) fn wire_server_view(&self, w: &crate::AppWindow) {
        let v = w.global::<ServerView>();
        let c = self.clone();
        v.on_open_chat(move || c.open_server_view(None));
        let c = self.clone();
        v.on_toggle_full(move || c.render_server_view());
    }

    /// Opens the view of the open chat, or of one of its messages.
    pub(super) fn open_server_view(&self, message_id: Option<String>) {
        let (acc, shown) = {
            let s = self.state.lock().unwrap();
            let (Some(acc), Some(me), Some(chat)) = (s.account.clone(), s.me(), s.open_chat()) else {
                return;
            };
            let payload = message_id
                .as_ref()
                .and_then(|id| s.messages.iter().find(|m| &m.id == id))
                .and_then(|m| view::payload_of(&me, chat, m));
            (
                acc,
                Shown {
                    chat_id: chat.id.clone(),
                    message_id: message_id.clone(),
                    room: chat.kind == "room",
                    payload,
                    view: None,
                },
            )
        };
        let intro = if message_id.is_some() {
            "This message exactly as the server stores it, fetched from it just now."
        } else {
            "This chat exactly as the server stores it, fetched from it just now."
        };
        self.state.lock().unwrap().server_view = Some(shown.clone());
        self.ui(move |w| {
            let v = w.global::<ServerView>();
            v.set_intro(intro.into());
            v.set_status("loading".into());
            v.set_full(false);
            v.set_show_json(false);
            w.global::<Groups>().set_overlay("server-view".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let result = match &shown.message_id {
                Some(id) => acc.client.message_server_view(&shown.chat_id, id).await,
                None => acc.client.chat_server_view(&shown.chat_id).await,
            };
            {
                let mut s = c.state.lock().unwrap();
                let Some(current) = s.server_view.as_mut() else { return };
                if current.chat_id != shown.chat_id || current.message_id != shown.message_id {
                    return;
                }
                match result {
                    Ok(view) => current.view = Some(view),
                    Err(e) => {
                        let text = error_text(&e);
                        drop(s);
                        return c.ui(move |w| {
                            let v = w.global::<ServerView>();
                            v.set_status("error".into());
                            v.set_error(text.into());
                        });
                    }
                }
            }
            c.render_server_view();
        });
    }

    fn render_server_view(&self) {
        let Some(shown) = self.state.lock().unwrap().server_view.clone() else {
            return;
        };
        let Some(view) = shown.view else { return };
        let json = serde_json::to_string_pretty(&view).unwrap_or_default();
        self.ui(move |w| {
            let v = w.global::<ServerView>();
            let full = v.get_full();
            let (rows, hidden, long) = match &shown.message_id {
                Some(_) => (
                    message_rows(&view, full),
                    hidden_of_message(&view, shown.payload.as_ref()),
                    view["message"]["content"]
                        .as_str()
                        .is_some_and(|t| t.chars().count() > CIPHERTEXT_PREVIEW),
                ),
                None => (chat_rows(&view), hidden_of_chat(&view), false),
            };
            let readable = rows.iter().any(|r| r.readable);
            let rows: Vec<ServerRow> = rows.into_iter().map(server_row).collect();
            let hidden: Vec<SharedString> = if shown.room {
                Vec::new()
            } else {
                hidden.into_iter().map(SharedString::from).collect()
            };
            v.set_rows(ModelRc::new(VecModel::from(rows)));
            v.set_hidden(ModelRc::new(VecModel::from(hidden)));
            v.set_room(shown.room);
            v.set_readable(readable);
            v.set_long(long);
            v.set_json(json.into());
            v.set_status("ready".into());
        });
    }
}

fn server_row(r: Row) -> ServerRow {
    ServerRow {
        label: r.label.into(),
        value: r.value.into(),
        mono: r.mono,
        readable: r.readable,
    }
}
