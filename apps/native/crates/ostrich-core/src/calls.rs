//! One-to-one calls in direct chats, the same as the apps'
//! (`apps/mobile-web/src/features/calls`): the signals the two devices pass
//! through the server, encrypted for each other ([`crate::crypto::
//! encrypt_call_signal`]), the handshake that checks nobody is in the
//! middle, and what the server is told and tells.
//!
//! Signals (JSON, `k` says which):
//!   offer    {sdp, commit, t, v} in call_start: the caller's session
//!            description, its commitment to its handshake nonce, when it
//!            was made (by the server's clock), v: a video call
//!   answer   {sdp, nonce} in call_answer
//!   then in call_signal: reveal {nonce} (the caller's, after the answer),
//!   ice {c: [candidates]}, mute {on}, camera {on}, heard {ok},
//!   reoffer / reanswer {sdp} (new addresses after a network change).

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

use crate::api::{Client, Result};
use crate::crypto;

/// How long a call rings before the caller gives up.
pub const RING_MS: u64 = 45_000;
pub const KEEPALIVE_MS: u64 = 15_000;
/// Lost audio: new addresses are tried after this, the call ends after
/// [`LOST_MS`].
pub const RESTART_MS: u64 = 3_000;
pub const LOST_MS: u64 = 30_000;
/// Network candidates go in batches, at most this often.
pub const CANDIDATES_MS: u64 = 150;
/// Offers older than this (or this far ahead) are ignored.
pub const OFFER_MAX_AGE_MS: i64 = 2 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub candidate: String,
    #[serde(rename = "sdpMid")]
    pub sdp_mid: Option<String>,
    #[serde(rename = "sdpMLineIndex")]
    pub sdp_mline_index: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    Offer { sdp: String, commit: String, t: i64, video: bool },
    Answer { sdp: String, nonce: String },
    Reveal { nonce: String },
    Ice(Vec<Candidate>),
    Mute(bool),
    Camera(bool),
    Heard(bool),
    Reoffer(String),
    Reanswer(String),
}

static NONCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{32}$").unwrap());
static COMMIT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());
static FINGERPRINT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^a=fingerprint:sha-256 ([0-9A-F:]+)\s*$").unwrap());

impl Signal {
    pub fn to_json(&self) -> String {
        let v = match self {
            Signal::Offer { sdp, commit, t, video } => {
                json!({"k": "offer", "sdp": sdp, "commit": commit, "t": t, "v": video})
            }
            Signal::Answer { sdp, nonce } => json!({"k": "answer", "sdp": sdp, "nonce": nonce}),
            Signal::Reveal { nonce } => json!({"k": "reveal", "nonce": nonce}),
            Signal::Ice(c) => json!({"k": "ice", "c": c}),
            Signal::Mute(on) => json!({"k": "mute", "on": on}),
            Signal::Camera(on) => json!({"k": "camera", "on": on}),
            Signal::Heard(ok) => json!({"k": "heard", "ok": ok}),
            Signal::Reoffer(sdp) => json!({"k": "reoffer", "sdp": sdp}),
            Signal::Reanswer(sdp) => json!({"k": "reanswer", "sdp": sdp}),
        };
        v.to_string()
    }

    /// `None` for anything that is not a well-formed signal.
    pub fn read(json: &str) -> Option<Signal> {
        let s: Value = serde_json::from_str(json).ok()?;
        let text = |k: &str| s.get(k).and_then(Value::as_str);
        let flag = |k: &str| s.get(k).and_then(Value::as_bool);
        let sdp = text("sdp").filter(|d| d.len() < 30_000).map(str::to_owned);
        let nonce = text("nonce").filter(|n| NONCE_RE.is_match(n)).map(str::to_owned);
        Some(match text("k")? {
            "offer" => Signal::Offer {
                sdp: sdp?,
                commit: text("commit").filter(|c| COMMIT_RE.is_match(c))?.to_owned(),
                t: s.get("t").and_then(Value::as_f64)? as i64,
                video: flag("v") == Some(true),
            },
            "answer" => Signal::Answer { sdp: sdp?, nonce: nonce? },
            "reveal" => Signal::Reveal { nonce: nonce? },
            "ice" => Signal::Ice(
                s.get("c")?
                    .as_array()?
                    .iter()
                    .filter_map(|c| {
                        Some(Candidate {
                            candidate: c.get("candidate")?.as_str()?.to_owned(),
                            sdp_mid: c.get("sdpMid").and_then(Value::as_str).map(str::to_owned),
                            sdp_mline_index: c.get("sdpMLineIndex").and_then(Value::as_i64),
                        })
                    })
                    .take(50)
                    .collect(),
            ),
            "mute" => Signal::Mute(flag("on")?),
            "camera" => Signal::Camera(flag("on")?),
            "heard" => Signal::Heard(flag("ok")?),
            "reoffer" => Signal::Reoffer(sdp?),
            "reanswer" => Signal::Reanswer(sdp?),
            _ => return None,
        })
    }

    /// Sealed for the other member of the chat.
    pub fn seal(
        &self,
        chat_id: &str,
        call_id: &str,
        sender_id: &str,
        private: &[u8; 32],
        peer_public: &str,
    ) -> std::result::Result<String, crate::Error> {
        crypto::encrypt_call_signal(&self.to_json(), chat_id, call_id, sender_id, private, peer_public)
    }

    /// A signal the other member sent for this call, if it is one.
    pub fn open(data: &str, chat_id: &str, call_id: &str, sender_id: &str, private: &[u8; 32], peer_public: &str) -> Option<Signal> {
        Signal::read(&crypto::decrypt_call_signal(
            data,
            chat_id,
            call_id,
            sender_id,
            private,
            peer_public,
        )?)
    }
}

// --- the handshake ---
//
// Both devices make the same two silly sentences ("Sleepy flamingo juggles
// cacti") from the fingerprints of the certificates the call is encrypted
// with. Each person reads theirs aloud and picks the other's among four: a
// sentence that is not there means someone is in the middle.
//
//   code = SHA-256("ostrich/v1 call handshake" 0 call id 0 caller's
//          fingerprint 0 callee's fingerprint 0 caller's nonce 0 callee's
//          nonce); the caller reads code[0..3], the callee code[4..7].
//
// The caller's offer commits to its nonce, the callee's answer carries its
// own, and only then the caller reveals its nonce.

pub const ADJECTIVES: [&str; 32] = [
    "sleepy", "brave", "fluffy", "grumpy", "shiny", "sneaky", "jolly", "tiny", "giant", "dizzy", "clever", "lazy", "noisy", "polite",
    "spicy", "fancy", "wobbly", "bouncy", "cosmic", "rusty", "velvet", "frosty", "sunny", "gentle", "wild", "cheeky", "royal", "silly",
    "mighty", "curious", "golden", "moody",
];

pub const ANIMALS: [(&str, &str); 32] = [
    ("flamingo", "🦩"),
    ("penguin", "🐧"),
    ("octopus", "🐙"),
    ("raccoon", "🦝"),
    ("hedgehog", "🦔"),
    ("sloth", "🦥"),
    ("otter", "🦦"),
    ("llama", "🦙"),
    ("giraffe", "🦒"),
    ("koala", "🐨"),
    ("panda", "🐼"),
    ("fox", "🦊"),
    ("owl", "🦉"),
    ("tiger", "🐯"),
    ("zebra", "🦓"),
    ("camel", "🐫"),
    ("beaver", "🦫"),
    ("badger", "🦡"),
    ("parrot", "🦜"),
    ("turtle", "🐢"),
    ("dolphin", "🐬"),
    ("whale", "🐳"),
    ("kangaroo", "🦘"),
    ("hippo", "🦛"),
    ("rhino", "🦏"),
    ("bison", "🦬"),
    ("peacock", "🦚"),
    ("swan", "🦢"),
    ("lobster", "🦞"),
    ("unicorn", "🦄"),
    ("dragon", "🐉"),
    ("mammoth", "🦣"),
];

pub const VERBS: [&str; 32] = [
    "juggles", "paints", "collects", "bakes", "hugs", "chases", "sells", "steals", "polishes", "counts", "tickles", "plants", "carries",
    "knits", "serves", "hides", "launches", "guards", "sorts", "washes", "buys", "borrows", "tosses", "eats", "builds", "delivers",
    "wraps", "stacks", "rescues", "invents", "sniffs", "inspects",
];

pub const THINGS: [(&str, &str); 32] = [
    ("cacti", "🌵"),
    ("pancakes", "🥞"),
    ("umbrellas", "☂️"),
    ("pineapples", "🍍"),
    ("rockets", "🚀"),
    ("teapots", "🫖"),
    ("balloons", "🎈"),
    ("crowns", "👑"),
    ("pizzas", "🍕"),
    ("guitars", "🎸"),
    ("donuts", "🍩"),
    ("lanterns", "🏮"),
    ("cookies", "🍪"),
    ("kites", "🪁"),
    ("bananas", "🍌"),
    ("trumpets", "🎺"),
    ("mushrooms", "🍄"),
    ("diamonds", "💎"),
    ("waffles", "🧇"),
    ("magnets", "🧲"),
    ("tacos", "🌮"),
    ("robots", "🤖"),
    ("snowmen", "⛄"),
    ("carrots", "🥕"),
    ("cherries", "🍒"),
    ("bells", "🔔"),
    ("books", "📚"),
    ("socks", "🧦"),
    ("candles", "🕯️"),
    ("planets", "🪐"),
    ("dumplings", "🥟"),
    ("cupcakes", "🧁"),
];

const WORDS: u8 = 32;

/// Indexes of the adjective, animal, verb and thing.
pub type Phrase = [u8; 4];

pub fn phrase_text(p: Phrase) -> String {
    let first = ADJECTIVES[usize::from(p[0])];
    let mut chars = first.chars();
    let upper: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    format!(
        "{upper} {} {} {}",
        ANIMALS[usize::from(p[1])].0,
        VERBS[usize::from(p[2])],
        THINGS[usize::from(p[3])].0
    )
}

pub fn phrase_emoji(p: Phrase) -> String {
    format!("{} {}", ANIMALS[usize::from(p[1])].1, THINGS[usize::from(p[3])].1)
}

pub struct HandshakeInput<'a> {
    pub call_id: &'a str,
    pub caller_fingerprint: &'a str,
    pub callee_fingerprint: &'a str,
    pub caller_nonce: &'a str,
    pub callee_nonce: &'a str,
}

/// The caller's and the callee's sentences.
pub fn handshake_phrases(i: &HandshakeInput) -> (Phrase, Phrase) {
    let text = [
        "ostrich/v1 call handshake".to_owned(),
        i.call_id.to_owned(),
        i.caller_fingerprint.to_uppercase(),
        i.callee_fingerprint.to_uppercase(),
        i.caller_nonce.to_lowercase(),
        i.callee_nonce.to_lowercase(),
    ]
    .join("\0");
    let code = crypto::sha256(text.as_bytes());
    let phrase = |at: usize| [code[at] % WORDS, code[at + 1] % WORDS, code[at + 2] % WORDS, code[at + 3] % WORDS];
    (phrase(0), phrase(4))
}

/// The right sentence among three others sharing no word with it, in a
/// random order.
pub fn phrase_choices(right: Phrase) -> Vec<Phrase> {
    let mut choices = vec![right];
    while choices.len() < 4 {
        let b: [u8; 4] = crypto::random_bytes();
        let candidate = b.map(|x| x % WORDS);
        if choices.iter().all(|other| candidate.iter().zip(other).all(|(a, b)| a != b)) {
            choices.push(candidate);
        }
    }
    for i in (1..choices.len()).rev() {
        let j = random_below(i + 1);
        choices.swap(i, j);
    }
    choices
}

/// 0 ≤ n < limit, unbiased.
fn random_below(limit: usize) -> usize {
    let top = 256 - (256 % limit);
    loop {
        let [byte] = crypto::random_bytes::<1>();
        if usize::from(byte) < top {
            return usize::from(byte) % limit;
        }
    }
}

/// A nonce for the handshake (hex).
pub fn new_nonce() -> String {
    hex(&crypto::random_bytes::<16>())
}

/// What the offer commits to.
pub fn commitment(nonce: &str) -> String {
    hex(&crypto::sha256(
        format!("ostrich/v1 call commit\0{}", nonce.to_lowercase()).as_bytes(),
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The certificate fingerprint of a session description.
pub fn fingerprint_of(sdp: &str) -> Option<String> {
    FINGERPRINT_RE
        .captures(sdp)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_uppercase())
}

// --- the server ---

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential: Option<String>,
}

impl Client {
    /// The STUN and TURN servers to reach the other device through.
    pub async fn ice_servers(&self) -> Result<Vec<IceServer>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            ice_servers: Vec<IceServer>,
        }
        let a: Answer = self.get("/api/calls/ice-servers").await?;
        Ok(a.ice_servers)
    }
}

/// What this device tells the server about a call (over the websocket).
pub enum CallCommand<'a> {
    Start { chat_id: &'a str, call_id: &'a str, data: &'a str },
    Answer { call_id: &'a str, data: &'a str },
    Signal { call_id: &'a str, data: &'a str },
    Decline { call_id: &'a str },
    Hangup { call_id: &'a str },
    Keepalive { call_id: &'a str },
    Resume { call_id: &'a str },
}

impl CallCommand<'_> {
    pub fn to_value(&self) -> Value {
        match self {
            CallCommand::Start { chat_id, call_id, data } => {
                json!({"type": "call_start", "chatId": chat_id, "callId": call_id, "data": data})
            }
            CallCommand::Answer { call_id, data } => json!({"type": "call_answer", "callId": call_id, "data": data}),
            CallCommand::Signal { call_id, data } => json!({"type": "call_signal", "callId": call_id, "data": data}),
            CallCommand::Decline { call_id } => json!({"type": "call_decline", "callId": call_id}),
            CallCommand::Hangup { call_id } => json!({"type": "call_hangup", "callId": call_id}),
            CallCommand::Keepalive { call_id } => json!({"type": "call_keepalive", "callId": call_id}),
            CallCommand::Resume { call_id } => json!({"type": "call_resume", "callId": call_id}),
        }
    }
}

/// What the server tells about a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallEvent {
    Incoming {
        call_id: String,
        chat_id: String,
        caller_id: String,
        data: String,
    },
    Answered {
        call_id: String,
        data: String,
    },
    Signal {
        call_id: String,
        data: String,
    },
    Ended {
        call_id: String,
        reason: String,
    },
    Error {
        call_id: String,
        error: String,
        code: String,
    },
}

impl CallEvent {
    pub fn call_id(&self) -> &str {
        match self {
            CallEvent::Incoming { call_id, .. }
            | CallEvent::Answered { call_id, .. }
            | CallEvent::Signal { call_id, .. }
            | CallEvent::Ended { call_id, .. }
            | CallEvent::Error { call_id, .. } => call_id,
        }
    }

    pub(crate) fn read(v: &Value) -> Option<CallEvent> {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        Some(match v.get("type")?.as_str()? {
            "call_incoming" => {
                let call = v.get("call")?;
                let field = |k: &str| call.get(k).and_then(Value::as_str).map(str::to_owned);
                CallEvent::Incoming {
                    call_id: field("id")?,
                    chat_id: field("chatId")?,
                    caller_id: field("callerId")?,
                    data: text("data"),
                }
            }
            "call_answered" => CallEvent::Answered {
                call_id: text("callId"),
                data: text("data"),
            },
            "call_signal" => CallEvent::Signal {
                call_id: text("callId"),
                data: text("data"),
            },
            "call_ended" => CallEvent::Ended {
                call_id: text("callId"),
                reason: text("reason"),
            },
            "call_error" => CallEvent::Error {
                call_id: text("callId"),
                error: text("error"),
                code: text("code"),
            },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_read_back() {
        let all = [
            Signal::Offer {
                sdp: "v=0".into(),
                commit: commitment("ab"),
                t: 1_700_000_000_000,
                video: true,
            },
            Signal::Answer {
                sdp: "v=0".into(),
                nonce: new_nonce(),
            },
            Signal::Ice(vec![Candidate {
                candidate: "candidate:1 1 udp 1 1.2.3.4 5 typ host".into(),
                sdp_mid: Some("0".into()),
                sdp_mline_index: Some(0),
            }]),
            Signal::Mute(true),
            Signal::Camera(false),
            Signal::Heard(true),
            Signal::Reoffer("v=0".into()),
        ];
        for s in all {
            assert_eq!(Signal::read(&s.to_json()), Some(s));
        }
        assert_eq!(Signal::read(r#"{"k":"reveal","nonce":"xyz"}"#), None);
        assert_eq!(Signal::read(r#"{"k":"what"}"#), None);
    }

    #[test]
    fn phrases_and_choices() {
        assert_eq!(phrase_text([0, 0, 0, 0]), "Sleepy flamingo juggles cacti");
        for i in 0..32 {
            assert_eq!(phrase_emoji([i, i, i, i]).split(' ').count(), 2);
        }
        let right = [1, 2, 3, 4];
        let mut places = std::collections::HashSet::new();
        for _ in 0..200 {
            let choices = phrase_choices(right);
            assert_eq!(choices.len(), 4);
            for (i, a) in choices.iter().enumerate() {
                for b in &choices[i + 1..] {
                    assert!(a.iter().zip(b).all(|(x, y)| x != y));
                }
            }
            places.insert(choices.iter().position(|c| *c == right).unwrap());
        }
        assert_eq!(places.len(), 4);
        let sdp = "v=0\r\na=group:BUNDLE 0\r\na=fingerprint:sha-256 0a:1B:2C\r\na=setup:actpass\r\n";
        assert_eq!(fingerprint_of(sdp).as_deref(), Some("0A:1B:2C"));
        assert_eq!(fingerprint_of("v=0\r\n"), None);
    }
}
