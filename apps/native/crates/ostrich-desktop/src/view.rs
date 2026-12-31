//! What the window shows of chats and messages: decrypted here, never by the
//! server.

use ostrich_core::api::{Chat, LastMessage, Message};
use ostrich_core::crypto::{self, Decrypted};
use std::collections::{BTreeMap, HashMap};

use ostrich_core::group::{self, GroupKey};
use ostrich_core::groups::{self as groups_api, SignedGroup};
use ostrich_core::payload::{self, CallOutcome};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::{ChatItem, FileItem, MessageItem, ReactionItem};
use ostrich_core::api::{REACTIONS, Reaction};
use ostrich_core::payload::{Attachment, Payload};
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

/// The signed-in account, as decryption needs it.
pub struct Me<'a> {
    pub id: &'a str,
    pub private_key: &'a [u8; 32],
    /// The groups' keys this device has, by chat and epoch.
    pub group_keys: &'a HashMap<String, BTreeMap<u32, GroupKey>>,
    /// The groups' signed members as last checked, by chat.
    pub signed: &'a HashMap<String, SignedGroup>,
    /// Sealed letters opened on this device: what they held, by message.
    pub opened: &'a HashMap<String, Payload>,
}

impl<'a> Me<'a> {
    /// The user as they are in this chat: their persona in a room.
    pub fn in_chat<'b>(&self, chat: &'b Chat) -> Me<'b>
    where
        'a: 'b,
    {
        Me {
            id: chat.own_id(self.id),
            private_key: self.private_key,
            group_keys: self.group_keys,
            signed: self.signed,
            opened: self.opened,
        }
    }

    /// A message's payload as shown: an opened letter's own.
    pub fn letter(&self, message_id: &str, p: Payload) -> Payload {
        match (&p.sealed, self.opened.get(message_id)) {
            (Some(_), Some(inner)) => inner.clone(),
            _ => p,
        }
    }

    fn group_key(&self, chat_id: &str, epoch: u32) -> Option<&[u8; 32]> {
        self.group_keys.get(chat_id)?.get(&epoch).map(|k| &**k)
    }
}

pub fn decrypt(me: &Me, chat: &Chat, message_id: &str, sender_id: &str, content: &str) -> Decrypted {
    if chat.keyed() {
        if content.starts_with(group::PREFIX_GROUP) {
            return group::decrypt_group_message(content, message_id, sender_id, |e| me.group_key(&chat.id, e), &chat.id);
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

/// "9 January 2027".
pub fn long_date(rfc3339: &str) -> Option<String> {
    let t = local_time(rfc3339)?;
    Some(format!("{} {} {}", t.day(), t.month(), t.year()))
}

/// Milliseconds since 1970 of a time from the server.
pub fn millis_of(rfc3339: &str) -> Option<u64> {
    let t = OffsetDateTime::parse(rfc3339, &Rfc3339).ok()?;
    u64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// "23.10 14:05": a moment that may be another day.
pub fn date_time(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}.{:02} {:02}:{:02}", t.day(), u8::from(t.month()), t.hour(), t.minute()))
        .unwrap_or_default()
}

pub fn clock(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}:{:02}", t.hour(), t.minute()))
        .unwrap_or_default()
}

/// The text and the line about a call or a letter; files are shown apart
/// (file_items).
fn describe(p: &Payload, own: bool) -> (String, String) {
    let mut files = String::new();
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
    if let Some(letter) = &p.sealed {
        // Not opened yet: what it says to older apps is not shown.
        let opens = time::OffsetDateTime::from(ostrich_core::sealed::opening_time(letter.round))
            .format(&Rfc3339)
            .map(|t| date_time(&t))
            .unwrap_or_default();
        return (String::new(), format!("🔒 Sealed letter · opens {opens}"));
    }
    if !p.heir.is_empty() && p.text.is_empty() {
        files = "🔑 OstrichID".to_owned();
    }
    (p.text.clone(), files)
}

pub fn preview(me: &Me, chat: &Chat) -> String {
    let me = &me.in_chat(chat);
    let Some(last) = &chat.last_message else { return String::new() };
    if last.kind == "system" {
        return groups_api::system_text(&last.sender_id, &last.sender_username, &last.content, me.id);
    }
    let own = last.sender_id == me.id;
    let prefix = if own {
        "You: ".to_owned()
    } else if chat.keyed() && !last.sender_username.is_empty() {
        format!("{}: ", last.sender_username)
    } else {
        String::new()
    };
    format!("{prefix}{}", summary(me, chat, last))
}

/// A message in one line: its text, or what it holds.
pub fn summary(me: &Me, chat: &Chat, last: &LastMessage) -> String {
    let me = &me.in_chat(chat);
    let own = last.sender_id == me.id;
    match decrypt(me, chat, &last.id, &last.sender_id, &last.content) {
        Decrypted::Ok(plain) => {
            let p = me.letter(&last.id, payload::decode_payload(&plain));
            let (text, files) = describe(&p, own);
            let shown = if !text.trim().is_empty() {
                text
            } else if !p.attachments.is_empty() {
                attachments_label(&p.attachments)
            } else {
                files
            };
            shown.lines().next().unwrap_or_default().to_owned()
        }
        Decrypted::Plain(text) => format!("[not encrypted] {text}"),
        Decrypted::Failed => crypto::UNREADABLE.to_owned(),
    }
}

/// The group's name and photo, if its key is here.
pub fn group_info(me: &Me, chat: &Chat) -> Option<group::GroupInfo> {
    group::decrypt_group_info(&chat.encrypted_info, |e| me.group_key(&chat.id, e), &chat.id)
}

pub fn chat_title(me: &Me, chat: &Chat) -> String {
    match chat.kind.as_str() {
        "saved" => "Saved messages".into(),
        "group" => group_info(me, chat).map(|i| i.name).unwrap_or_else(|| "Group".into()),
        "room" => chat.room_name(),
        _ if chat.username.is_empty() => "Deleted account".into(),
        _ => chat.username.clone(),
    }
}

/// `draft`: unsent text, shown in place of the last message.
pub fn chat_item(me: &Me, chat: &Chat, draft: Option<&str>) -> ChatItem {
    ChatItem {
        id: chat.id.clone().into(),
        title: chat_title(me, chat).into(),
        preview: draft
            .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_else(|| preview(me, chat))
            .into(),
        draft: draft.is_some(),
        mentioned: chat.unread_mentions > 0 && chat.unread_count > 0,
        avatar_id: chat.avatar_id.clone().unwrap_or_default().into(),
        time: chat
            .last_message
            .as_ref()
            .map(|m| short_time(&m.created_at))
            .unwrap_or_else(|| short_time(&chat.updated_at))
            .into(),
        unread: chat.unread_count as i32,
        join_requests: chat.join_requests as i32,
        online: chat.online,
        group: chat.keyed(),
    }
}

pub fn message_item(
    me: &Me,
    chat: &Chat,
    m: &Message,
    read_up_to: Option<&str>,
    status: Option<&str>,
    files: &Files,
    to_load: &mut Vec<Attachment>,
) -> MessageItem {
    let me = &me.in_chat(chat);
    let own = m.sender_id == me.id;
    let system = m.kind == "system";
    let mut rows = Vec::new();
    let mut forwarded = String::new();
    let mut heir = String::new();
    let mut look = false;
    let (text, files_line, warning) = if system {
        let mut text = groups_api::system_text(&m.sender_id, &m.sender_username, &m.content, me.id);
        let unsigned = me.signed.get(&chat.id).is_some_and(|g| g.system_unsigned(&m.content));
        if unsigned {
            text.push_str(" (not signed by an admin)");
        }
        (
            text,
            String::new(),
            if unsigned {
                "This change does not check out".to_owned()
            } else {
                String::new()
            },
        )
    } else {
        match decrypt(me, chat, &m.id, &m.sender_id, &m.content) {
            Decrypted::Ok(plain) => {
                let p = me.letter(&m.id, payload::decode_payload(&plain));
                let (text, mut files_line) = describe(&p, own);
                // The OstrichID shows in its own box.
                if !p.heir.is_empty() && p.text.is_empty() {
                    files_line.clear();
                }
                rows = file_items(&p.attachments, files, to_load);
                if !p.forwarded_from.is_empty() {
                    forwarded = format!("Forwarded from @{}", p.forwarded_from);
                }
                heir = p.heir.clone();
                look = p.look.is_some();
                let legacy = if crypto::is_legacy_message(&m.content) {
                    "Older encryption: the server could have moved this message"
                } else {
                    ""
                };
                (text, files_line, legacy.to_owned())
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
    let (quote_sender, quote_text) = match &m.reply_to {
        Some(r) => (
            if r.sender_id == me.id {
                "You".to_owned()
            } else if r.sender_username.is_empty() {
                chat.username.clone()
            } else {
                r.sender_username.clone()
            },
            quote_text(me, chat, &r.id, &r.sender_id, &r.content),
        ),
        None => (String::new(), String::new()),
    };
    let sender = if own {
        String::new()
    } else if m.sender_username.is_empty() {
        chat.username.clone()
    } else {
        m.sender_username.clone()
    };
    // "If I disappear": sent by the server for the sender.
    let automatic = match m.sent_after_days {
        Some(days) if own => format!("Sent automatically: you had not opened Ostrich for {days} days"),
        Some(days) => format!("Sent automatically: @{sender} had not opened Ostrich for {days} days"),
        None => String::new(),
    };
    let heir_title = match (heir.is_empty(), own) {
        (true, _) => String::new(),
        (false, true) => "🔑 Your OstrichID".to_owned(),
        (false, false) => format!("🔑 @{sender} left you their OstrichID"),
    };
    MessageItem {
        automatic: automatic.into(),
        heir_title: heir_title.into(),
        heir_id: if heir.is_empty() {
            Default::default()
        } else {
            crypto::format_ostrich_id(&heir).into()
        },
        id: m.id.clone().into(),
        mine: own,
        sender: if chat.kind == "room" {
            // A persona: its name and its tag.
            format!("{} #{}", m.sender_username, ostrich_core::rooms::persona_tag(&m.sender_id)).into()
        } else if chat.kind == "group" {
            m.sender_username.clone().into()
        } else {
            Default::default()
        },
        text: text.into(),
        time: clock(&m.created_at).into(),
        edited: m.edited_at.is_some(),
        status: status.into(),
        warning: warning.into(),
        files: files_line.into(),
        attachments: ModelRc::new(VecModel::from(rows)),
        forwarded: forwarded.into(),
        quote_sender: quote_sender.into(),
        quote_text: quote_text.into(),
        reactions: ModelRc::new(VecModel::from(reaction_items(&m.reactions, me.id))),
        editable,
        system,
        look,
    }
}

/// A message's payload, if this device can read it.
pub fn payload_of(me: &Me, chat: &Chat, m: &Message) -> Option<Payload> {
    match decrypt(me, chat, &m.id, &m.sender_id, &m.content) {
        Decrypted::Ok(plain) => Some(me.letter(&m.id, payload::decode_payload(&plain))),
        _ => None,
    }
}

/// A picture of a message as this device has it so far.
pub enum Picture {
    Loading,
    Ready(SharedPixelBuffer<Rgba8Pixel>),
    Failed(String),
}

/// Pictures of messages, decrypted and scaled down for the chat, by file id.
pub type Files = HashMap<String, Picture>;

pub fn is_image(mime: &str) -> bool {
    matches!(mime, "image/jpeg" | "image/png" | "image/gif" | "image/webp")
}

pub fn is_voice(a: &Attachment) -> bool {
    a.mime.starts_with("audio/") && a.duration.is_some()
}

/// "0:07", "12:30".
pub fn format_duration(ms: i64) -> String {
    let seconds = (ms.max(0) + 500) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// "1.2 MB".
pub fn format_size(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// What a message with files says in previews when it has no text.
pub fn attachments_label(list: &[Attachment]) -> String {
    match list {
        [] => String::new(),
        [a] if is_image(&a.mime) => "🖼 Photo".into(),
        [a] if is_voice(a) => format!("🎤 Voice message ({})", format_duration(a.duration.unwrap_or(0))),
        [a] => format!("📎 {}", a.name),
        _ if list.iter().all(|a| is_image(&a.mime)) => format!("🖼 {} photos", list.len()),
        _ => format!("📎 {} files", list.len()),
    }
}

/// The loudness bars of a voice message, 0-1 each.
pub fn waveform(base64: &str) -> Vec<f32> {
    let bytes = crypto::unb64(base64).unwrap_or_default();
    let bars: Vec<f32> = bytes.iter().map(|b| f32::from(*b) / 255.0).collect();
    if bars.is_empty() { vec![0.3; 32] } else { bars }
}

fn file_items(list: &[Attachment], files: &Files, to_load: &mut Vec<Attachment>) -> Vec<FileItem> {
    list.iter()
        .map(|a| {
            let image = is_image(&a.mime);
            let voice = !image && is_voice(a);
            let mut item = FileItem {
                id: a.id.clone().into(),
                kind: if image {
                    "image"
                } else if voice {
                    "voice"
                } else {
                    "file"
                }
                .into(),
                name: a.name.clone().into(),
                detail: if voice {
                    format_duration(a.duration.unwrap_or(0))
                } else {
                    format_size(a.size)
                }
                .into(),
                duration_ms: a.duration.unwrap_or(0).clamp(0, i64::from(i32::MAX)) as i32,
                ratio: if a.width > 0 && a.height > 0 {
                    a.height as f32 / a.width as f32
                } else {
                    0.75
                },
                waveform: if voice {
                    ModelRc::new(VecModel::from(waveform(&a.waveform)))
                } else {
                    ModelRc::default()
                },
                ..Default::default()
            };
            if image {
                match files.get(&a.id) {
                    Some(Picture::Ready(buffer)) => {
                        item.ratio = buffer.height() as f32 / buffer.width().max(1) as f32;
                        item.image = Image::from_rgba8(buffer.clone());
                        item.ready = true;
                    }
                    Some(Picture::Failed(e)) => item.failed = e.clone().into(),
                    Some(Picture::Loading) => {}
                    None => to_load.push(a.clone()),
                }
            }
            item
        })
        .collect()
}

/// A message as a reply quotes it: its first line, or what it carries.
pub fn quote_text(me: &Me, chat: &Chat, id: &str, sender_id: &str, content: &str) -> String {
    let me = &me.in_chat(chat);
    if content.is_empty() {
        return "Deleted message".into();
    }
    match decrypt(me, chat, id, sender_id, content) {
        Decrypted::Ok(plain) => {
            let p = me.letter(id, payload::decode_payload(&plain));
            let (text, line) = describe(&p, sender_id == me.id);
            let shown = if !p.text.trim().is_empty() {
                p.text
            } else if !p.attachments.is_empty() {
                attachments_label(&p.attachments)
            } else if !line.is_empty() {
                line
            } else {
                text
            };
            shown.lines().next().unwrap_or_default().to_owned()
        }
        Decrypted::Plain(text) => text.lines().next().unwrap_or_default().to_owned(),
        Decrypted::Failed => crypto::UNREADABLE.to_owned(),
    }
}

/// Reactions by emoji: the apps' eight first, in their order, then the rest.
pub fn reaction_items(list: &[Reaction], own_id: &str) -> Vec<ReactionItem> {
    let mut order: Vec<&str> = REACTIONS.iter().copied().filter(|e| list.iter().any(|r| r.emoji == *e)).collect();
    for r in list {
        if !order.contains(&r.emoji.as_str()) {
            order.push(&r.emoji);
        }
    }
    order
        .into_iter()
        .map(|emoji| {
            let of: Vec<&Reaction> = list.iter().filter(|r| r.emoji == emoji).collect();
            ReactionItem {
                emoji: emoji.into(),
                count: of.len() as i32,
                mine: of.iter().any(|r| r.user_id == own_id),
            }
        })
        .collect()
}
