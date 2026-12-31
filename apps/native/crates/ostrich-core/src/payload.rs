//! What a message carries inside its encryption, the same as
//! `apps/mobile-web/src/features/chat/payload.ts` and `apps/cli/payload.go`:
//! usually just its text; forwarded messages and messages with files carry a
//! small JSON object after a marker, so the server sees none of it.

use std::sync::LazyLock;

use crate::crypto;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub const MARKER: &str = "\u{1e}ostrich1:";

static ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$").unwrap());
// An OstrichID: 20 characters of its alphabet.
static HEIR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[2-9A-HJKMNP-Z]{20}$").unwrap());
static LINK_URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://\S+$").unwrap());

/// A file of a message, encrypted with its own key and uploaded under its id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub key: String,
    /// hex(SHA-256) of the encrypted file, checked on download; empty for
    /// files of older messages.
    pub hash: String,
    /// As the sender gave them: shown, never used as a path without cleaning.
    pub name: String,
    pub mime: String,
    /// Bytes, before encryption.
    pub size: i64,
    /// Pictures: their size in pixels (0 when unknown).
    pub width: u32,
    pub height: u32,
    /// Voice messages: their length in milliseconds and the loudness along
    /// it, base64 of one byte per bar.
    pub duration: Option<i64>,
    pub waveform: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// With how long, in milliseconds.
    Answered(i64),
    Missed,
    Declined,
}

/// The chat's entry for a call, sent by the caller's app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEntry {
    pub id: String,
    pub outcome: CallOutcome,
    pub video: bool,
}

/// A preview of the text's first link, made by the sender's app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub description: String,
    pub site: String,
    pub image: Option<Attachment>,
}

/// A sealed letter: the real payload time-locked to a drand round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedLetter {
    pub round: u64,
    /// tlock's armored age file of the encoded payload.
    pub r#box: String,
    /// Sent as a surprise: the server kept it from the others until then.
    pub surprise: bool,
}

/// A new look of the chat for all its members, sent from the chat's
/// "Wallpaper & color"; empty (no accent, no wallpaper, no photo): the
/// chat's look was reset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookEntry {
    /// An accent's id or "#rrggbb".
    pub accent: String,
    /// The pattern ("running", "large", "heads", "photo", "none") and its
    /// brightness (1 to 3).
    pub wallpaper: Option<(String, u8)>,
    /// The "photo" wallpaper's picture, encrypted and uploaded like a file.
    pub photo: Option<Attachment>,
}

const AGE_ARMOR_HEADER: &str = "-----BEGIN AGE ENCRYPTED FILE-----";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Payload {
    pub text: String,
    /// The username a forwarded message comes from.
    pub forwarded_from: String,
    pub attachments: Vec<Attachment>,
    pub link: Option<LinkPreview>,
    pub call: Option<CallEntry>,
    pub sealed: Option<SealedLetter>,
    pub look: Option<LookEntry>,
    /// "If I disappear": the sender's OstrichID, left to the chat.
    pub heir: String,
}

#[derive(Serialize, Deserialize, Default)]
struct WireAttachment {
    i: String,
    k: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    m: String,
    #[serde(default)]
    s: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    w: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    h: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    d: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    v: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    x: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize)]
struct WireCall {
    i: String,
    o: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    d: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    v: bool,
}

#[derive(Serialize, Deserialize)]
struct WireLink {
    u: String,
    t: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    d: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    s: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    i: Option<WireAttachment>,
}

#[derive(Serialize, Deserialize)]
struct WireSealed {
    r: u64,
    b: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    s: bool,
}

#[derive(Serialize)]
struct WireLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    a: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    b: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    i: Option<WireAttachment>,
}

#[derive(Serialize)]
struct WireOut<'a> {
    t: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    f: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    a: Vec<WireAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    l: Option<WireLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    c: Option<WireCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    w: Option<WireLook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    z: Option<WireSealed>,
    #[serde(skip_serializing_if = "str::is_empty")]
    h: &'a str,
}

#[derive(Deserialize)]
struct WireIn<'a> {
    t: Option<String>,
    #[serde(default)]
    f: String,
    #[serde(default, borrow)]
    a: Vec<&'a RawValue>,
    #[serde(default, borrow)]
    l: Option<&'a RawValue>,
    #[serde(default, borrow)]
    c: Option<&'a RawValue>,
    #[serde(default, borrow)]
    w: Option<&'a RawValue>,
    #[serde(default, borrow)]
    z: Option<&'a RawValue>,
    #[serde(default)]
    h: String,
}

fn to_wire(a: &Attachment) -> WireAttachment {
    let sized = a.width > 0 && a.height > 0;
    WireAttachment {
        i: a.id.clone(),
        k: a.key.clone(),
        n: a.name.clone(),
        m: a.mime.clone(),
        s: a.size,
        w: if sized { a.width } else { 0 },
        h: if sized { a.height } else { 0 },
        d: a.duration,
        v: a.waveform.clone(),
        x: a.hash.clone(),
    }
}

fn from_wire(a: WireAttachment) -> Option<Attachment> {
    (ID_RE.is_match(&a.i) && !a.k.is_empty()).then(|| Attachment {
        id: a.i,
        key: a.k,
        name: a.n,
        mime: a.m,
        size: a.s,
        width: a.w,
        height: a.h,
        duration: a.d.filter(|d| *d >= 0),
        waveform: a.v,
        hash: if crypto::is_attachment_hash(&a.x) { a.x } else { String::new() },
    })
}

pub fn encode_payload(p: &Payload) -> String {
    if p.forwarded_from.is_empty()
        && p.attachments.is_empty()
        && p.link.is_none()
        && p.call.is_none()
        && p.sealed.is_none()
        && p.look.is_none()
        && p.heir.is_empty()
    {
        return p.text.clone();
    }
    let wire = WireOut {
        t: &p.text,
        f: &p.forwarded_from,
        a: p.attachments.iter().map(to_wire).collect(),
        l: p.link.as_ref().map(|l| WireLink {
            u: l.url.clone(),
            t: l.title.clone(),
            d: l.description.clone(),
            s: l.site.clone(),
            i: l.image.as_ref().map(to_wire),
        }),
        c: p.call.as_ref().map(|c| {
            let (o, d) = match c.outcome {
                CallOutcome::Answered(d) => ("answered", Some(d)),
                CallOutcome::Missed => ("missed", None),
                CallOutcome::Declined => ("declined", None),
            };
            WireCall {
                i: c.id.clone(),
                o: o.into(),
                d,
                v: c.video,
            }
        }),
        w: p.look.as_ref().map(|l| WireLook {
            a: (!l.accent.is_empty()).then(|| l.accent.clone()),
            p: l.wallpaper.as_ref().map(|(p, _)| p.clone()),
            b: l.wallpaper.as_ref().map(|(_, b)| *b),
            i: l.photo.as_ref().map(to_wire),
        }),
        z: p.sealed.as_ref().map(|s| WireSealed {
            r: s.round,
            b: s.r#box.clone(),
            s: s.surprise,
        }),
        h: &p.heir,
    };
    format!("{MARKER}{}", serde_json::to_string(&wire).expect("payload serializes"))
}

/// Anything that is not a well-formed payload is text; malformed parts are
/// left out.
pub fn decode_payload(plain: &str) -> Payload {
    let text_only = || Payload {
        text: plain.to_owned(),
        ..Default::default()
    };
    let Some(rest) = plain.strip_prefix(MARKER) else {
        return text_only();
    };
    let Ok(wire) = serde_json::from_str::<WireIn>(rest) else {
        return text_only();
    };
    let Some(text) = wire.t else {
        return text_only();
    };
    let mut p = Payload {
        text,
        forwarded_from: wire.f,
        ..Default::default()
    };

    if HEIR_RE.is_match(&wire.h) {
        p.heir = wire.h;
    }
    p.attachments = wire
        .a
        .iter()
        .filter_map(|raw| serde_json::from_str(raw.get()).ok().and_then(from_wire))
        .collect();

    // Each read on its own, so a malformed part does not lose the message.
    if let Some(l) = wire.l.and_then(|raw| serde_json::from_str::<WireLink>(raw.get()).ok()) {
        p.link = read_link(l, &p.text);
    }
    if let Some(c) = wire.c.and_then(|raw| serde_json::from_str::<WireCall>(raw.get()).ok())
        && ID_RE.is_match(&c.i)
    {
        let outcome = match c.o.as_str() {
            "answered" => Some(CallOutcome::Answered(c.d.filter(|d| *d >= 0).unwrap_or(0))),
            "missed" => Some(CallOutcome::Missed),
            "declined" => Some(CallOutcome::Declined),
            _ => None,
        };
        p.call = outcome.map(|outcome| CallEntry {
            id: c.i,
            outcome,
            video: c.v,
        });
    }
    if let Some(w) = wire.w.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
        && w.is_object()
    {
        p.look = Some(read_look(&w));
    }
    if let Some(z) = wire.z.and_then(|raw| serde_json::from_str::<WireSealed>(raw.get()).ok())
        && z.r >= 1
        && z.b.len() <= 40_000
        && z.b.starts_with(AGE_ARMOR_HEADER)
    {
        p.sealed = Some(SealedLetter {
            round: z.r,
            r#box: z.b,
            surprise: z.s,
        });
    }
    p
}

/// Each field on its own, the same as the apps' readLook: a malformed one is
/// left out.
fn read_look(w: &serde_json::Value) -> LookEntry {
    let short = |k: &str| w.get(k).and_then(|v| v.as_str()).filter(|s| s.len() <= 16).map(str::to_owned);
    let photo = w
        .get("i")
        .and_then(|i| serde_json::from_value::<WireAttachment>(i.clone()).ok())
        .and_then(from_wire)
        .filter(|a| matches!(a.mime.as_str(), "image/jpeg" | "image/png" | "image/webp"));
    LookEntry {
        accent: short("a").unwrap_or_default(),
        wallpaper: short("p").map(|p| {
            let b = w.get("b").and_then(|b| b.as_f64()).unwrap_or(2.0).round().clamp(1.0, 3.0);
            (p, b as u8)
        }),
        photo,
    }
}

/// `None` unless the preview is well-formed and of a link in the message's
/// text (it must not lead elsewhere than the text shows).
fn read_link(l: WireLink, text: &str) -> Option<LinkPreview> {
    if !LINK_URL_RE.is_match(&l.u) || l.u.len() > 2048 || !text.contains(&l.u) || l.t.trim().is_empty() {
        return None;
    }
    let clip = |s: &str, n: usize| s.trim().chars().take(n).collect::<String>();
    Some(LinkPreview {
        title: clip(&l.t, 200),
        description: clip(&l.d, 400),
        site: clip(&l.s, 80),
        image: l.i.and_then(from_wire).filter(|i| i.mime.starts_with("image/")),
        url: l.u,
    })
}
