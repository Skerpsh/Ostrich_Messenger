//! What the window shows of chats and messages: decrypted here, never by the
//! server. What is shown is worked out in the core (ostrich_core::show);
//! this turns it into the window's items.

use std::collections::HashMap;

use ostrich_core::api::{Chat, Message, Reaction};
use ostrich_core::crypto;
use ostrich_core::payload::Attachment;
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

pub use ostrich_core::show::{
    Me, attachments_label, chat_title, clock, date_time, decrypt, format_duration, format_size, group_info, is_image, is_voice, long_date,
    millis_of, payload_of, preview, quote_text, short_time, summary,
};

use crate::{ChatItem, FileItem, MessageItem, ReactionItem};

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
        kind: chat.kind.clone().into(),
        pinned: chat.pinned,
        muted: chat.muted,
        blocked: chat.blocked_by_me,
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
    let shown = ostrich_core::show::message(me, chat, m, read_up_to, status);
    MessageItem {
        automatic: shown.automatic.into(),
        heir_title: shown.heir_title.into(),
        heir_id: shown.heir_id.into(),
        id: m.id.clone().into(),
        mine: shown.own,
        sender: shown.sender.into(),
        rich: crate::rich::styled(if shown.system { "" } else { &shown.text }),
        text: shown.text.into(),
        time: clock(&m.created_at).into(),
        edited: m.edited_at.is_some(),
        status: shown.status.into(),
        warning: shown.warning.into(),
        files: shown.files_line.into(),
        attachments: ModelRc::new(VecModel::from(file_items(&shown.attachments, files, to_load))),
        forwarded: shown.forwarded.into(),
        quote_sender: shown.quote_sender.into(),
        quote_text: shown.quote_text.into(),
        reactions: ModelRc::new(VecModel::from(reaction_items(&m.reactions, me.in_chat(chat).id))),
        editable: shown.editable,
        system: shown.system,
        look: shown.look,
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

/// Reactions by emoji: the apps' eight first, in their order, then the rest.
pub fn reaction_items(list: &[Reaction], own_id: &str) -> Vec<ReactionItem> {
    ostrich_core::show::reactions(list, own_id)
        .into_iter()
        .map(|r| ReactionItem {
            emoji: r.emoji.into(),
            count: r.count as i32,
            mine: r.mine,
        })
        .collect()
}
