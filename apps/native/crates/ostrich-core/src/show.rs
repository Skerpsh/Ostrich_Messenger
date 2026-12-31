//! What the clients show of chats and messages, without drawing them:
//! decrypted here, never by the server. Shared by the desktop app and the
//! CLI.

use std::collections::{BTreeMap, HashMap};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::api::{Chat, LastMessage, Message, REACTIONS, Reaction};
use crate::crypto::{self, Decrypted};
use crate::group::{self, GroupKey};
use crate::groups::{self as groups_api, SignedGroup};
use crate::payload::{self, Attachment, CallOutcome, Payload};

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

/// A message's content for the chat: with the group's current key, or for
/// the other member (or for oneself, in Saved messages).
pub fn encrypt_for(me: &Me, chat: &Chat, id: &str, text: &str) -> Result<String, String> {
    if chat.keyed() {
        let key = me
            .group_key(&chat.id, chat.key_epoch)
            .ok_or("The group's key has not reached this device yet")?;
        return Ok(group::encrypt_group_message(
            text,
            id,
            chat.own_id(me.id),
            key,
            chat.key_epoch,
            &chat.id,
        ));
    }
    let peer_key = if chat.kind == "saved" {
        crypto::public_key_of(me.private_key)
    } else {
        chat.public_key.clone()
    };
    crypto::encrypt_message(text, id, me.id, me.private_key, &peer_key, &chat.id).map_err(|e| e.to_string())
}

fn local_time(rfc3339: &str) -> Option<OffsetDateTime> {
    crate::when::parse_local(rfc3339)
}

/// "14:05" today, "23.10" before.
pub fn short_time(rfc3339: &str) -> String {
    let Some(t) = local_time(rfc3339) else { return String::new() };
    let today = crate::when::now_local().date();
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

/// "31.12.2026".
pub fn numeric_date(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}.{:02}.{}", t.day(), u8::from(t.month()), t.year()))
        .unwrap_or_default()
}

/// Milliseconds since 1970 of a time from the server.
pub fn millis_of(rfc3339: &str) -> Option<u64> {
    let t = OffsetDateTime::parse(rfc3339, &Rfc3339).ok()?;
    u64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Over a day's messages: "Today", "Yesterday", "31 December", "2 May 2025".
pub fn day_label(rfc3339: &str) -> String {
    let Some(t) = local_time(rfc3339) else { return String::new() };
    let today = crate::when::now_local().date();
    if t.date() == today {
        return "Today".to_owned();
    }
    if today.previous_day() == Some(t.date()) {
        return "Yesterday".to_owned();
    }
    let day_month = format!("{} {}", t.day(), MONTHS[usize::from(u8::from(t.month())) - 1]);
    if t.year() == today.year() {
        day_month
    } else {
        format!("{day_month} {}", t.year())
    }
}

/// "last seen today at 09:09" (formatPresence in the web app's ui/format.ts).
pub fn last_seen(rfc3339: Option<&str>) -> String {
    let Some(at) = rfc3339 else {
        return "last seen recently".to_owned();
    };
    let (Some(t), Some(ms)) = (local_time(at), millis_of(at)) else {
        return "last seen recently".to_owned();
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let minutes = now_ms.saturating_sub(ms) / 60_000;
    if minutes < 1 {
        return "last seen just now".to_owned();
    }
    if minutes < 60 {
        return format!("last seen {minutes} min ago");
    }
    let time = format!("{:02}:{:02}", t.hour(), t.minute());
    let today = crate::when::now_local().date();
    if t.date() == today {
        format!("last seen today at {time}")
    } else if today.previous_day() == Some(t.date()) {
        format!("last seen yesterday at {time}")
    } else {
        format!("last seen {} at {time}", short_time(at))
    }
}

/// The local day of a time, to see where a new day starts.
pub fn local_day(rfc3339: &str) -> Option<time::Date> {
    local_time(rfc3339).map(|t| t.date())
}

/// "23.10 14:05": a moment that may be another day.
pub fn date_time(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}.{:02} {:02}:{:02}", t.day(), u8::from(t.month()), t.hour(), t.minute()))
        .unwrap_or_default()
}

/// The day with the year, as the apps' formatDate: "01.01.2027".
pub fn full_date(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}.{:02}.{}", t.day(), u8::from(t.month()), t.year()))
        .unwrap_or_default()
}

/// With the year, as the apps' formatWhen: "01.01.2027 20:37".
pub fn full_date_time(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| {
            format!(
                "{:02}.{:02}.{} {:02}:{:02}",
                t.day(),
                u8::from(t.month()),
                t.year(),
                t.hour(),
                t.minute()
            )
        })
        .unwrap_or_default()
}

pub fn clock(rfc3339: &str) -> String {
    local_time(rfc3339)
        .map(|t| format!("{:02}:{:02}", t.hour(), t.minute()))
        .unwrap_or_default()
}

/// The text and the line about a call or a letter; files are shown apart
/// (file_items).
pub fn describe(p: &Payload, own: bool) -> (String, String) {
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
        let opens = time::OffsetDateTime::from(crate::sealed::opening_time(letter.round))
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

/// The chats list's line as the web app shows it: who wrote ("You: ",
/// "@anna: " in a group, "anna: " in a room, nothing in Saved or for a
/// system message) and the message in one line.
pub fn preview_parts(me: &Me, chat: &Chat) -> (String, String) {
    let me = &me.in_chat(chat);
    let Some(last) = &chat.last_message else {
        return (String::new(), String::new());
    };
    if last.kind == "system" {
        return (
            String::new(),
            groups_api::system_text(&last.sender_id, &last.sender_username, &last.content, me.id),
        );
    }
    let prefix = if chat.kind == "saved" {
        String::new()
    } else if last.sender_id == me.id {
        "You: ".to_owned()
    } else if chat.kind == "room" && !last.sender_username.is_empty() {
        format!("{}: ", last.sender_username)
    } else if chat.keyed() && !last.sender_username.is_empty() {
        format!("@{}: ", last.sender_username)
    } else {
        String::new()
    };
    (prefix, summary(me, chat, last))
}

/// A message in one line: its text, or what it holds.
pub fn summary(me: &Me, chat: &Chat, last: &LastMessage) -> String {
    let me = &me.in_chat(chat);
    let own = last.sender_id == me.id;
    match decrypt(me, chat, &last.id, &last.sender_id, &last.content) {
        Decrypted::Ok(plain) => {
            let p = me.letter(&last.id, payload::decode_payload(&plain));
            // The list says only what it is (features/chats/preview.ts).
            if let Some(letter) = &p.sealed {
                return if letter.surprise {
                    "🎁 Surprise letter"
                } else {
                    "🔒 Sealed letter"
                }
                .to_owned();
            }
            // A call: the line it carries for every app ("📞 Call, 1:00"),
            // which the web app's list shows too.
            if p.call.is_some()
                && let Some(line) = p.text.lines().next().filter(|l| !l.trim().is_empty())
            {
                return line.to_owned();
            }
            let (text, files) = describe(&p, own);
            let text = crate::markup::plain(&text);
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

/// A message's payload, if this device can read it.
pub fn payload_of(me: &Me, chat: &Chat, m: &Message) -> Option<Payload> {
    match decrypt(me, chat, &m.id, &m.sender_id, &m.content) {
        Decrypted::Ok(plain) => Some(me.letter(&m.id, payload::decode_payload(&plain))),
        _ => None,
    }
}

pub use crate::files::is_image;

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
                crate::markup::plain(&p.text)
            } else if !p.attachments.is_empty() {
                attachments_label(&p.attachments)
            } else if !line.is_empty() {
                line
            } else {
                text
            };
            one_line(&shown)
        }
        Decrypted::Plain(text) => one_line(&text),
        Decrypted::Failed => crypto::UNREADABLE.to_owned(),
    }
}

/// Text on one line, its runs of white space as one space (the apps'
/// previewText).
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One emoji's reactions to a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionCount {
    pub emoji: String,
    pub count: usize,
    pub mine: bool,
}

/// Reactions by emoji: the apps' eight first, in their order, then the rest.
pub fn reactions(list: &[Reaction], own_id: &str) -> Vec<ReactionCount> {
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
            ReactionCount {
                emoji: emoji.to_owned(),
                count: of.len(),
                mine: of.iter().any(|r| r.user_id == own_id),
            }
        })
        .collect()
}

/// A message as the chat shows it, before it is drawn.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub own: bool,
    pub system: bool,
    /// Who wrote it, in a group or a room (a persona and its tag); empty
    /// in a one-to-one chat and for one's own.
    pub sender: String,
    pub text: String,
    /// A call's or a letter's line, or "🔑 OstrichID".
    pub files_line: String,
    pub attachments: Vec<Attachment>,
    /// Older encryption, not encrypted, an unsigned change.
    pub warning: String,
    pub forwarded: String,
    pub heir_title: String,
    pub heir_id: String,
    /// "If I disappear" sent it.
    pub automatic: String,
    /// "sent", "read", or the outbox's state.
    pub status: String,
    pub editable: bool,
    /// It changes the chat's look for everyone.
    pub look: bool,
    pub quote_sender: String,
    pub quote_text: String,
    pub reactions: Vec<ReactionCount>,
    /// A call or a sealed letter not opened yet, drawn as a card.
    pub entry: Option<Entry>,
    /// The preview of its link, made by the sender's phone.
    pub link: Option<payload::LinkPreview>,
}

/// A call or an unopened letter in a bubble: an icon, a title and up to two
/// lines (the web app's CallEntryView and SealedEnvelope).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    /// An Ionicons name.
    pub icon: String,
    pub title: String,
    pub detail: String,
    pub note: String,
    /// A missed or declined call.
    pub missed: bool,
}

/// The card of a call or of a letter not opened yet.
pub fn entry_of(p: &Payload, own: bool) -> Option<Entry> {
    if let Some(call) = &p.call {
        let kind = if call.video { "video call" } else { "call" };
        let (title, detail, missed) = match (&call.outcome, own) {
            (CallOutcome::Answered(ms), _) => (
                format!("{} {kind}", if own { "Outgoing" } else { "Incoming" }),
                format!("{}:{:02}", ms / 60_000, ms / 1000 % 60),
                false,
            ),
            (CallOutcome::Declined, true) => ("Declined".to_owned(), String::new(), true),
            (CallOutcome::Declined, false) => (format!("Declined {kind}"), String::new(), true),
            (CallOutcome::Missed, true) => ("No answer".to_owned(), String::new(), true),
            (CallOutcome::Missed, false) => (format!("Missed {kind}"), String::new(), true),
        };
        let icon = match (call.video, missed) {
            (true, true) => "videocam-outline",
            (true, false) => "videocam",
            (false, true) => "call-outline",
            (false, false) => "call",
        };
        return Some(Entry {
            icon: icon.to_owned(),
            title,
            detail,
            note: String::new(),
            missed,
        });
    }
    let letter = p.sealed.as_ref()?;
    let opens = crate::sealed::opening_time(letter.round);
    let at = time::OffsetDateTime::from(opens)
        .format(&Rfc3339)
        .ok()
        .and_then(|t| local_time(&t))
        .map(|t| {
            format!(
                "{:02}.{:02}.{} at {:02}:{:02}",
                t.day(),
                u8::from(t.month()),
                t.year(),
                t.hour(),
                t.minute()
            )
        })
        .unwrap_or_default();
    let left = opens.duration_since(std::time::SystemTime::now()).map(|d| d.as_secs()).unwrap_or(0);
    Some(Entry {
        icon: if letter.surprise { "gift" } else { "mail" }.to_owned(),
        title: if letter.surprise { "Surprise letter" } else { "Sealed letter" }.to_owned(),
        detail: at,
        note: if left > 0 {
            format!("Opens {}", countdown(left))
        } else {
            "Opening…".to_owned()
        },
        missed: false,
    })
}

/// "in 2 years 3 months", "in 5 days 4 h", "in 3 h 12 min", "in 45 s".
pub fn countdown(s: u64) -> String {
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let days = s / 86_400;
    if days >= 365 {
        let months = days % 365 / 30;
        let rest = if months > 0 {
            format!(" {}", plural(months, "month", "months"))
        } else {
            String::new()
        };
        return format!("in {}{rest}", plural(days / 365, "year", "years"));
    }
    if days >= 30 {
        let rest = if !days.is_multiple_of(30) {
            format!(" {} d", days % 30)
        } else {
            String::new()
        };
        return format!("in {}{rest}", plural(days / 30, "month", "months"));
    }
    let hours = s % 86_400 / 3600;
    let minutes = s % 3600 / 60;
    if days > 0 {
        let rest = if hours > 0 { format!(" {hours} h") } else { String::new() };
        return format!("in {}{rest}", plural(days, "day", "days"));
    }
    if hours > 0 {
        return format!("in {hours} h {minutes} min");
    }
    if minutes > 0 {
        format!("in {minutes} min {} s", s % 60)
    } else {
        format!("in {s} s")
    }
}

/// `read_up_to`: the other side has read up to then; `status`: the
/// outbox's for a message on its way.
pub fn message(me: &Me, chat: &Chat, m: &Message, read_up_to: Option<&str>, status: Option<&str>) -> Shown {
    let me = &me.in_chat(chat);
    let own = m.sender_id == me.id;
    let system = m.kind == "system";
    let mut shown = Shown {
        own,
        system,
        ..Default::default()
    };
    let mut heir = String::new();
    if system {
        shown.text = groups_api::system_text(&m.sender_id, &m.sender_username, &m.content, me.id);
        if me.signed.get(&chat.id).is_some_and(|g| g.system_unsigned(&m.content)) {
            shown.text.push_str(" (not signed by an admin)");
            shown.warning = "This change does not check out".into();
        }
    } else {
        match decrypt(me, chat, &m.id, &m.sender_id, &m.content) {
            Decrypted::Ok(plain) => {
                let p = me.letter(&m.id, payload::decode_payload(&plain));
                let (text, mut files_line) = describe(&p, own);
                // The OstrichID shows in its own box.
                if !p.heir.is_empty() && p.text.is_empty() {
                    files_line.clear();
                }
                shown.text = text;
                shown.files_line = files_line;
                shown.attachments = p.attachments.clone();
                shown.link = p.link.clone();
                if !p.forwarded_from.is_empty() {
                    shown.forwarded = format!("Forwarded from @{}", p.forwarded_from);
                }
                heir = p.heir.clone();
                shown.look = p.look.is_some();
                shown.entry = entry_of(&p, own);
                if crypto::is_legacy_message(&m.content) {
                    shown.warning = "Older encryption: the server could have moved this message".into();
                }
            }
            Decrypted::Plain(text) => {
                shown.text = text;
                shown.warning = "Not end-to-end encrypted".into();
            }
            Decrypted::Failed => shown.text = crypto::UNREADABLE.to_owned(),
        }
    }
    shown.status = match status {
        Some(s) => s.to_owned(),
        None if own => match read_up_to {
            Some(at) if at >= m.created_at.as_str() => "read".to_owned(),
            _ => "sent".to_owned(),
        },
        None => String::new(),
    };
    shown.editable = own && !system && (shown.status == "sent" || shown.status == "read");
    if let Some(r) = &m.reply_to {
        shown.quote_sender = if r.sender_id == me.id {
            "You".to_owned()
        } else if r.sender_username.is_empty() {
            chat.username.clone()
        } else {
            r.sender_username.clone()
        };
        shown.quote_text = quote_text(me, chat, &r.id, &r.sender_id, &r.content);
    }
    let sender = if own {
        String::new()
    } else if m.sender_username.is_empty() {
        chat.username.clone()
    } else {
        m.sender_username.clone()
    };
    // "If I disappear": sent by the server for the sender.
    shown.automatic = match m.sent_after_days {
        Some(days) if own => format!("Sent automatically: you had not opened Ostrich for {days} days"),
        Some(days) => format!("Sent automatically: @{sender} had not opened Ostrich for {days} days"),
        None => String::new(),
    };
    if !heir.is_empty() {
        shown.heir_title = if own {
            "🔑 Your OstrichID".to_owned()
        } else {
            format!("🔑 @{sender} left you their OstrichID")
        };
        shown.heir_id = crypto::format_ostrich_id(&heir);
    }
    shown.sender = match chat.kind.as_str() {
        // A persona: its name and its tag.
        "room" => format!("{} #{}", m.sender_username, crate::rooms::persona_tag(&m.sender_id)),
        "group" => m.sender_username.clone(),
        _ => String::new(),
    };
    shown.reactions = reactions(&m.reactions, me.id);
    shown
}

/// A link card's first line: the address's own host (what the card opens),
/// after the site's name when the sender's app gave another one
/// (features/chat/link-card.tsx).
pub fn link_site(link: &payload::LinkPreview) -> String {
    let host = link_host(&link.url);
    if !link.site.is_empty() && link.site.to_lowercase() != host {
        format!("{} · {host}", link.site)
    } else {
        host
    }
}

/// An address's host name, without "www.".
fn link_host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    let host = host.to_lowercase();
    host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
}

#[cfg(test)]
mod countdown_tests {
    use super::countdown;

    #[test]
    fn says_what_is_left_like_the_web_app() {
        assert_eq!(countdown(45), "in 45 s");
        assert_eq!(countdown(125), "in 2 min 5 s");
        assert_eq!(countdown(3 * 3600 + 12 * 60), "in 3 h 12 min");
        assert_eq!(countdown(5 * 86_400 + 4 * 3600), "in 5 days 4 h");
        assert_eq!(countdown(86_400), "in 1 day");
        assert_eq!(countdown(65 * 86_400), "in 2 months 5 d");
        assert_eq!(countdown(800 * 86_400), "in 2 years 2 months");
    }
}

#[cfg(test)]
mod link_tests {
    #[test]
    fn link_sites() {
        let link = |url: &str, site: &str| crate::payload::LinkPreview {
            url: url.into(),
            title: String::new(),
            description: String::new(),
            site: site.into(),
            image: None,
        };
        assert_eq!(super::link_site(&link("https://www.example.com/a?b", "")), "example.com");
        assert_eq!(
            super::link_site(&link("https://user@Example.com:8080/", "Example.com")),
            "example.com"
        );
        assert_eq!(super::link_site(&link("https://youtu.be/x", "YouTube")), "YouTube · youtu.be");
    }
}
