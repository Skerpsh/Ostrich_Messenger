//! What the window shows of chats and messages: decrypted here, never by the
//! server.

use ostrich_core::api::{Chat, Message};
use ostrich_core::crypto::{self, Decrypted};
use ostrich_core::group;
use ostrich_core::payload::{self, CallOutcome};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::{ChatItem, MessageItem};

/// The signed-in account, as decryption needs it.
pub struct Me<'a> {
    pub id: &'a str,
    pub private_key: &'a [u8; 32],
}

pub fn decrypt(me: &Me, chat: &Chat, message_id: &str, sender_id: &str, content: &str) -> Decrypted {
    if chat.kind == "group" {
        if content.starts_with(group::PREFIX_GROUP) {
            // Group keys come with the groups stage; until then such
            // messages are shown as not readable here.
            return Decrypted::Failed;
        }
        return crypto::decrypt_message(content, message_id, sender_id, None, "", &chat.id);
    }
    crypto::decrypt_message(content, message_id, sender_id, Some(me.private_key), &chat.public_key, &chat.id)
}

fn local_time(rfc3339: &str) -> Option<OffsetDateTime> {
    let t = OffsetDateTime::parse(rfc3339, &Rfc3339).ok()?;
    Some(match time::UtcOffset::current_local_offset() {
        Ok(offset) => t.to_offset(offset),
        Err(_) => t,
    })
}

/// "14:05" today, "23.10" before.
pub fn short_time(rfc3339: &str) -> String {
    let Some(t) = local_time(rfc3339) else { return String::new() };
    let today = OffsetDateTime::now_utc().to_offset(t.offset()).date();
    if t.date() == today {
        format!("{:02}:{:02}", t.hour(), t.minute())
    } else {
        format!("{:02}.{:02}", t.day(), u8::from(t.month()))
    }
}

pub fn clock(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}:{:02}", t.hour(), t.minute()))
        .unwrap_or_default()
}

fn describe(plain: &str, own: bool) -> (String, String) {
    let p = payload::decode_payload(plain);
    let mut files = p
        .attachments
        .iter()
        .map(|a| {
            if a.duration.is_some() {
                format!("🎤 Voice message, {}s", a.duration.unwrap_or(0) / 1000)
            } else {
                format!("📎 {}", a.name)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(call) = &p.call {
        let kind = if call.video { "video call" } else { "call" };
        files = match (&call.outcome, own) {
            (CallOutcome::Answered(ms), true) => format!("Outgoing {kind} · {}:{:02}", ms / 60_000, ms / 1000 % 60),
            (CallOutcome::Answered(ms), false) => format!("Incoming {kind} · {}:{:02}", ms / 60_000, ms / 1000 % 60),
            (CallOutcome::Declined, _) => format!("{kind} declined"),
            (CallOutcome::Missed, true) => format!("{kind}, no answer"),
            (CallOutcome::Missed, false) => format!("Missed {kind}"),
        };
        return (String::new(), files);
    }
    if p.sealed.is_some() {
        files = "✉ A sealed letter".into();
    }
    let mut text = p.text;
    if !p.forwarded_from.is_empty() {
        text = format!("Forwarded from @{}\n{text}", p.forwarded_from);
    }
    (text, files)
}

pub fn preview(me: &Me, chat: &Chat) -> String {
    let Some(last) = &chat.last_message else { return String::new() };
    if last.kind == "system" {
        return "Group changed".into();
    }
    let own = last.sender_id == me.id;
    let prefix = if own { "You: " } else { "" };
    match decrypt(me, chat, &last.id, &last.sender_id, &last.content) {
        Decrypted::Ok(plain) => {
            let (text, files) = describe(&plain, own);
            let shown = if text.trim().is_empty() { files } else { text };
            format!("{prefix}{}", shown.lines().next().unwrap_or_default())
        }
        Decrypted::Plain(text) => format!("{prefix}[not encrypted] {text}"),
        Decrypted::Failed => format!("{prefix}{}", crypto::UNREADABLE),
    }
}

pub fn chat_title(chat: &Chat) -> String {
    match chat.kind.as_str() {
        "saved" => "Saved messages".into(),
        "group" => "Group".into(),
        _ if chat.username.is_empty() => "Deleted account".into(),
        _ => chat.username.clone(),
    }
}

pub fn chat_item(me: &Me, chat: &Chat) -> ChatItem {
    ChatItem {
        id: chat.id.clone().into(),
        title: chat_title(chat).into(),
        preview: preview(me, chat).into(),
        time: chat
            .last_message
            .as_ref()
            .map(|m| short_time(&m.created_at))
            .unwrap_or_else(|| short_time(&chat.updated_at))
            .into(),
        unread: chat.unread_count as i32,
        online: chat.online,
        group: chat.kind == "group",
    }
}

pub fn message_item(me: &Me, chat: &Chat, m: &Message, read_up_to: Option<&str>, status: Option<&str>) -> MessageItem {
    let own = m.sender_id == me.id;
    let (text, files, warning) = if m.kind == "system" {
        (String::new(), String::new(), "The group changed".to_owned())
    } else {
        match decrypt(me, chat, &m.id, &m.sender_id, &m.content) {
            Decrypted::Ok(plain) => {
                let (text, files) = describe(&plain, own);
                let legacy = if crypto::is_legacy_message(&m.content) {
                    "Older encryption: the server could have moved this message"
                } else {
                    ""
                };
                (text, files, legacy.to_owned())
            }
            Decrypted::Plain(text) => (text, String::new(), "Not end-to-end encrypted".to_owned()),
            Decrypted::Failed => (crypto::UNREADABLE.to_owned(), String::new(), String::new()),
        }
    };
    let status = match status {
        Some(s) => s.to_owned(),
        None if own => match read_up_to {
            Some(at) if at >= m.created_at.as_str() => "read".to_owned(),
            _ => "sent".to_owned(),
        },
        None => String::new(),
    };
    let editable = own && m.kind != "system" && (status == "sent" || status == "read");
    MessageItem {
        id: m.id.clone().into(),
        mine: own,
        sender: if chat.kind == "group" {
            m.sender_username.clone().into()
        } else {
            Default::default()
        },
        text: text.into(),
        time: clock(&m.created_at).into(),
        edited: m.edited_at.is_some(),
        status: status.into(),
        warning: warning.into(),
        files: files.into(),
        editable,
    }
}
