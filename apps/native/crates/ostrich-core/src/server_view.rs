//! "What the server sees" of a chat or a message, as the apps show it: the
//! rows the server keeps, as it sent them when asked, next to what stays
//! inside the encryption. Shared by the desktop app and the CLI.

use serde_json::Value;

use crate::payload::Payload;
use crate::show;

/// A thing the server keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// An id or ciphertext, shown in a monospaced font.
    pub mono: bool,
    /// Kept as it is, not encrypted.
    pub readable: bool,
}

/// What the server tells everyone who connects.
pub const IP_NOTE: &str = "While you are connected the server also sees your IP address, and its request logs record it. It does not see your OstrichID, your private key or anything in the encrypted parts above.";

/// Said when a row is readable.
pub const REACTIONS_NOTE: &str = "Reactions are not encrypted: the server keeps the emoji and who chose it.";

/// The start of a long ciphertext; all of it on asking.
pub const CIPHERTEXT_PREVIEW: usize = 96;

fn when(v: &Value) -> String {
    match v.as_str() {
        Some(t) => match show::long_date(t) {
            Some(day) => format!("{day}, {}", show::clock(t)),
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

fn row(label: impl Into<String>, value: impl Into<String>) -> Row {
    Row {
        label: label.into(),
        value: value.into(),
        mono: false,
        readable: false,
    }
}

fn mono(label: impl Into<String>, value: impl Into<String>) -> Row {
    Row {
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

pub fn message_rows(view: &Value, full: bool) -> Vec<Row> {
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
    rows.push(Row {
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
        let sizes: Vec<String> = files.iter().map(|f| show::format_size(f["size"].as_i64().unwrap_or(0))).collect();
        rows.push(row(label, sizes.join(", ")));
    }
    for r in view["reactions"].as_array().into_iter().flatten() {
        rows.push(Row {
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
    let voice = p.attachments.iter().filter(|a| show::is_voice(a)).count();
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

pub fn chat_rows(view: &Value) -> Vec<Row> {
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
                show::format_size(stats["file_bytes"].as_i64().unwrap_or(0))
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
