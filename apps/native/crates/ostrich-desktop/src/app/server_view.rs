//! "What the server sees" of a chat or a message, as the apps show it: the
//! rows the server keeps, fetched when opened (not made up from what the app
//! knows), next to what stays inside the encryption. Also as the JSON the
//! server sent.

use ostrich_core::payload::Payload;
use serde_json::Value;
use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};

use super::{Controller, error_text};
use crate::view;
use crate::{Groups, ServerRow, ServerView};

/// The start of a long ciphertext; all of it on asking.
const CIPHERTEXT_PREVIEW: usize = 96;

fn when(v: &Value) -> String {
    match v.as_str() {
        Some(t) => match view::long_date(t) {
            Some(day) => format!("{day}, {}", view::clock(t)),
            None => t.to_owned(),
        },
        None => "—".to_owned(),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn row(label: impl Into<String>, value: impl Into<String>) -> ServerRow {
    ServerRow {
        label: SharedString::from(label.into()),
        value: SharedString::from(value.into()),
        mono: false,
        readable: false,
    }
}

fn mono(label: impl Into<String>, value: impl Into<String>) -> ServerRow {
    ServerRow {
        mono: true,
        ..row(label, value)
    }
}

fn preview(ciphertext: &str, full: bool) -> String {
    if full || ciphertext.chars().count() <= CIPHERTEXT_PREVIEW {
        ciphertext.to_owned()
    } else {
        format!("{}…", ciphertext.chars().take(CIPHERTEXT_PREVIEW).collect::<String>())
    }
}

pub fn message_rows(view: &Value, full: bool) -> Vec<ServerRow> {
    let m = &view["message"];
    let system = m["kind"] == "system";
    let mut rows = vec![
        row("Sender", format!("@{}", text(&m["sender_username"]))),
        row("Sent", when(&m["created_at"])),
    ];
    if !m["edited_at"].is_null() {
        rows.push(row("Edited", when(&m["edited_at"])));
    }
    if !m["deliver_at"].is_null() {
        rows.push(row("Kept from the others until (a surprise)", when(&m["deliver_at"])));
    }
    let content = text(&m["content"]);
    rows.push(ServerRow {
        readable: system,
        ..mono(
            if system {
                "Content (written by the server)".to_owned()
            } else {
                format!("Content, encrypted ({} characters)", text(&m["content_length"]))
            },
            preview(&content, full),
        )
    });
    if !m["reply_to_id"].is_null() {
        rows.push(mono("Replies to the message", text(&m["reply_to_id"])));
    }
    let files = view["attachments"].as_array().cloned().unwrap_or_default();
    if !files.is_empty() {
        let label = if files.len() > 1 {
            format!("{} encrypted files", files.len())
        } else {
            "An encrypted file".to_owned()
        };
        let sizes: Vec<String> = files.iter().map(|f| view::format_size(f["size"].as_i64().unwrap_or(0))).collect();
        rows.push(row(label, sizes.join(", ")));
    }
    for r in view["reactions"].as_array().into_iter().flatten() {
        rows.push(ServerRow {
            readable: true,
            ..row("Reaction", format!("{}  {}", text(&r["emoji"]), text(&r["user_id"])))
        });
    }
    let mentions: Vec<String> = view["mentions"].as_array().into_iter().flatten().map(text).collect();
    if !mentions.is_empty() {
        rows.push(mono("Mentions", mentions.join("\n")));
    }
    rows.push(mono("Message id", text(&m["id"])));
    rows
}

/// What the message carries inside its encryption (None: this device could
/// not decrypt it either).
pub fn hidden_of_message(view: &Value, shown: Option<&Payload>) -> Vec<String> {
    if view["message"]["kind"] == "system" {
        return Vec::new();
    }
    let Some(p) = shown else {
        return vec!["Everything inside: not even this device can decrypt it".to_owned()];
    };
    let voice = p.attachments.iter().filter(|a| view::is_voice(a)).count();
    let mut hidden = Vec::new();
    let mut add = |yes: bool, what: &str| {
        if yes {
            hidden.push(what.to_owned());
        }
    };
    add(!p.text.is_empty(), "The text");
    add(p.attachments.len() > voice, "The files' names, types, contents and pictures' sizes");
    add(voice > 0, "The voice recording and its waveform");
    add(p.link.is_some(), "The link and its preview");
    add(!p.forwarded_from.is_empty(), "Who it was forwarded from");
    add(!view["message"]["reply_to_id"].is_null(), "The text it quotes");
    add(p.call.is_some(), "How the call went and how long it lasted");
    add(p.look.is_some(), "The chat's new wallpaper and color");
    hidden
}

pub fn chat_rows(view: &Value) -> Vec<ServerRow> {
    let (chat, me, stats) = (&view["chat"], &view["me"], &view["stats"]);
    let group = chat["type"] == "group";
    let kind = match chat["type"].as_str() {
        Some("group") => "Group",
        Some("saved") => "Saved messages",
        Some("room") => "Anonymous room",
        _ => "Direct chat",
    };
    let members: Vec<&Value> = view["members"].as_array().into_iter().flatten().collect();
    let member_lines: Vec<String> = members
        .iter()
        .map(|m| {
            if group {
                format!("@{} · {} · since {}", text(&m["username"]), text(&m["role"]), when(&m["joined_at"]))
            } else {
                format!("@{}", text(&m["username"]))
            }
        })
        .collect();
    let mut rows = vec![
        row("Kind", kind),
        row("Created", when(&chat["created_at"])),
        row("Last activity", when(&chat["updated_at"])),
        row(
            if group {
                format!("{} members", members.len())
            } else {
                "Members".to_owned()
            },
            member_lines.join("\n"),
        ),
        row(
            "Stored",
            format!(
                "{} messages · {} files ({})",
                text(&stats["messages"]),
                text(&stats["files"]),
                view::format_size(stats["file_bytes"].as_i64().unwrap_or(0))
            ),
        ),
    ];
    if group && let Some(info) = chat["encrypted_info"].as_str() {
        rows.push(mono("Name and photo, encrypted", preview(info, false)));
    }
    if group {
        rows.push(row(
            "Group key",
            format!(
                "version {} · {} encrypted copies, one per member and version",
                text(&chat["key_epoch"]),
                text(&stats["group_keys"])
            ),
        ));
        rows.push(row(
            "Invite link",
            if stats["invite_link"] == true {
                format!("on · {} join requests", text(&stats["join_requests"]))
            } else {
                "off".to_owned()
            },
        ));
    }
    if !chat["pinned_message_id"].is_null() {
        rows.push(mono("Pinned message", text(&chat["pinned_message_id"])));
    }
    let mut mine = vec![format!("read up to {}", when(&me["last_read_at"]))];
    if !me["pinned_at"].is_null() {
        mine.push("pinned to top".to_owned());
    }
    if me["muted"] == true {
        mine.push("muted".to_owned());
    }
    if !me["cleared_at"].is_null() {
        mine.push(format!("history cleared {}", when(&me["cleared_at"])));
    }
    rows.push(row("Your settings here", mine.join(" · ")));
    rows.push(mono("Chat id", text(&chat["id"])));
    rows
}

pub fn hidden_of_chat(view: &Value) -> Vec<String> {
    let mut hidden = vec!["Every message's text, files, voice messages and link previews".to_owned()];
    if view["chat"]["type"] == "group" {
        hidden.push("The group's name and photo".to_owned());
    }
    hidden.extend(
        [
            "The chat's wallpaper and color",
            "Call audio and video",
            "The keys: they are made and kept on your devices",
        ]
        .map(String::from),
    );
    hidden
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_rows_as_the_apps() {
        let content = "x".repeat(120);
        let v = json!({
            "message": {
                "id": "m1", "chat_id": "c1", "sender_id": "u1", "sender_username": "anna",
                "kind": "text", "content": content, "content_length": 120, "reply_to_id": null,
                "created_at": "2026-12-31T10:00:00Z", "edited_at": null, "deliver_at": null
            },
            "attachments": [{"id": "a", "size": 2048, "created_at": "2026-12-31T10:00:00Z"}],
            "reactions": [{"emoji": "👍", "user_id": "u2", "created_at": "2026-12-31T10:00:00Z"}],
            "mentions": []
        });
        let rows = message_rows(&v, false);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Sender",
                "Sent",
                "Content, encrypted (120 characters)",
                "An encrypted file",
                "Reaction",
                "Message id"
            ]
        );
        assert!(rows[2].value.ends_with('…') && rows[2].value.chars().count() == CIPHERTEXT_PREVIEW + 1);
        assert_eq!(message_rows(&v, true)[2].value.as_str(), content);
        assert!(rows[4].readable && !rows[2].readable);
        assert_eq!(
            hidden_of_message(&v, None),
            ["Everything inside: not even this device can decrypt it"]
        );
        let p = Payload {
            text: "hi".into(),
            ..Default::default()
        };
        assert_eq!(hidden_of_message(&v, Some(&p)), ["The text"]);
    }

    #[test]
    fn chat_rows_as_the_apps() {
        let v = json!({
            "chat": {"id": "c1", "type": "group", "created_at": "2026-12-01T10:00:00Z",
                     "updated_at": "2026-12-31T10:00:00Z", "encrypted_info": "abc", "key_epoch": 2,
                     "pinned_message_id": null},
            "members": [{"user_id": "u1", "username": "anna", "role": "owner", "joined_at": "2026-12-01T10:00:00Z"}],
            "me": {"joined_at": "2026-12-01T10:00:00Z", "last_read_at": "2026-12-31T10:00:00Z",
                   "pinned_at": null, "muted": true, "hidden": false, "cleared_at": null, "role": "owner"},
            "stats": {"messages": 5, "files": 1, "file_bytes": 1024, "group_keys": 3,
                      "invite_link": true, "join_requests": 2}
        });
        let rows = chat_rows(&v);
        let find = |l: &str| rows.iter().find(|r| r.label == l).map(|r| r.value.to_string());
        assert_eq!(find("Kind").as_deref(), Some("Group"));
        assert_eq!(find("Invite link").as_deref(), Some("on · 2 join requests"));
        assert!(find("Your settings here").unwrap().ends_with("· muted"));
        assert_eq!(hidden_of_chat(&v).len(), 5);
    }
}
