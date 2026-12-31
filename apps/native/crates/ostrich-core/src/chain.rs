//! Who is in a group, signed: the same events and rules as
//! `apps/mobile-web/src/crypto/group-chain.ts` and `apps/cli/group_chain.go`.
//! Keys are wrapped only for members this chain proves, with the keys written
//! in it, so the server cannot add a member of its own.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde::{Deserialize, Serialize};

use crate::crypto::{b64, sha256, sign_with, signature_valid, unb64};

const EVENT_PREFIX: &str = "ostrich/v1 group event";

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap());
static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]{43}=$").unwrap());
// Or "" for a signing key not set up yet (an older app).
static SIGNING_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z0-9+/]{43}=)?$").unwrap());
static SEQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(0|[1-9][0-9]{0,8})$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Admin,
    Member,
}

impl Role {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "owner" => Some(Self::Owner),
            "admin" => Some(Self::Admin),
            "member" => Some(Self::Member),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainMember {
    pub id: String,
    pub role: Role,
    pub public_key: String,
    pub signing_key: String,
}

/// As stored and sent: the signed text and its signature ("" for the
/// server's unsigned "gone").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEvent {
    pub seq: u32,
    pub body: String,
    pub sig: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainState {
    /// The next event's seq and prev.
    pub seq: u32,
    pub head: String,
    /// In order of joining.
    pub members: Vec<ChainMember>,
}

pub fn event_hash(event: &SignedEvent) -> String {
    let mut data = event.body.as_bytes().to_vec();
    if !event.sig.is_empty() {
        data.extend(unb64(&event.sig).unwrap_or_default());
    }
    b64(&sha256(&data))
}

pub fn start_payload(members: &[ChainMember]) -> String {
    members
        .iter()
        .map(|m| format!("{},{},{},{}", m.id.to_lowercase(), m.role.as_str(), m.public_key, m.signing_key))
        .collect::<Vec<_>>()
        .join(";")
}

pub fn add_payload(id: &str, public_key: &str, signing_key: &str) -> String {
    format!("{},{public_key},{signing_key}", id.to_lowercase())
}

pub fn role_payload(id: &str, role: Role) -> String {
    format!("{},{}", id.to_lowercase(), role.as_str())
}

/// The next event, signed with the actor's private key.
pub fn make_event(state: Option<&ChainState>, chat_id: &str, kind: &str, actor_id: &str, payload: &str, private: &[u8; 32]) -> SignedEvent {
    let (seq, head) = state.map_or((0, ""), |s| (s.seq, s.head.as_str()));
    let body = [
        EVENT_PREFIX,
        &chat_id.to_lowercase(),
        &seq.to_string(),
        head,
        kind,
        &actor_id.to_lowercase(),
        payload,
    ]
    .join("\n");
    let sig = sign_with(private, body.as_bytes());
    SignedEvent { seq, body, sig }
}

/// The server's unsigned "gone" (for tests).
pub fn gone_event(state: &ChainState, chat_id: &str, actor_id: &str) -> SignedEvent {
    let body = [
        EVENT_PREFIX,
        &chat_id.to_lowercase(),
        &state.seq.to_string(),
        &state.head,
        "gone",
        &actor_id.to_lowercase(),
        "",
    ]
    .join("\n");
    SignedEvent {
        seq: state.seq,
        body,
        sig: String::new(),
    }
}

struct Parsed<'a> {
    chat: &'a str,
    seq: u32,
    prev: &'a str,
    kind: &'a str,
    actor: &'a str,
    payload: &'a str,
}

/// The kind and payload of an event's signed text, if it is well formed.
pub fn event_kind_and_payload(body: &str) -> Option<(&str, &str)> {
    parse_event(body).map(|p| (p.kind, p.payload))
}

fn parse_event(body: &str) -> Option<Parsed<'_>> {
    let f: Vec<&str> = body.split('\n').collect();
    if f.len() != 7 || f[0] != EVENT_PREFIX || !SEQ.is_match(f[2]) || !UUID.is_match(f[5]) {
        return None;
    }
    if !matches!(f[4], "start" | "add" | "remove" | "role" | "gone") {
        return None;
    }
    Some(Parsed {
        chat: f[1],
        seq: f[2].parse().ok()?,
        prev: f[3],
        kind: f[4],
        actor: f[5],
        payload: f[6],
    })
}

fn parse_member(text: &str, with_role: bool) -> Option<ChainMember> {
    let mut p: Vec<&str> = text.split(',').collect();
    if with_role != (p.len() == 4) || p.len() < 3 || p.len() > 4 {
        return None;
    }
    if !with_role {
        p.insert(1, "member");
    }
    let role = Role::parse(p[1])?;
    (UUID.is_match(p[0]) && KEY.is_match(p[2]) && SIGNING_KEY.is_match(p[3])).then(|| ChainMember {
        id: p[0].to_owned(),
        role,
        public_key: p[2].to_owned(),
        signing_key: p[3].to_owned(),
    })
}

/// The owner left: the first admin to have joined becomes the owner, else the
/// first member.
fn hand_over(mut members: Vec<ChainMember>) -> Vec<ChainMember> {
    let heir = members.iter().position(|m| m.role == Role::Admin).unwrap_or(0);
    members[heir].role = Role::Owner;
    members
}

/// The new state, or why the event is refused.
pub fn apply_event(state: Option<&ChainState>, chat_id: &str, event: &SignedEvent) -> Result<ChainState, &'static str> {
    let e = parse_event(&event.body).ok_or("malformed event")?;
    let (seq, head) = state.map_or((0, ""), |s| (s.seq, s.head.as_str()));

    if e.chat != chat_id.to_lowercase() || e.seq != event.seq || e.seq != seq || e.prev != head {
        return Err("event out of place");
    }

    let next = |members: Vec<ChainMember>| {
        Ok(ChainState {
            seq: e.seq + 1,
            head: event_hash(event),
            members,
        })
    };

    if e.kind == "start" {
        if state.is_some() {
            return Err("second start");
        }
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        for text in e.payload.split(';') {
            let m = parse_member(text, true).ok_or("malformed members")?;
            if !seen.insert(m.id.clone()) {
                return Err("malformed members");
            }
            members.push(m);
        }
        let owners = members.iter().filter(|m| m.role == Role::Owner).count();
        let actor = members.iter().find(|m| m.id == e.actor);
        match actor {
            Some(a) if owners == 1 && a.role != Role::Member => {
                if !signature_valid(&a.signing_key, event.body.as_bytes(), &event.sig) {
                    return Err("bad signature");
                }
            }
            _ => return Err("start not by the owner or an admin"),
        }
        return next(members);
    }

    let state = state.ok_or("no start")?;
    let ai = state.members.iter().position(|m| m.id == e.actor).ok_or("actor not a member")?;
    let actor = &state.members[ai];

    if e.kind == "gone" {
        // The server's: it only takes access away.
        if !event.sig.is_empty() || !e.payload.is_empty() {
            return Err("malformed event");
        }
    } else if !signature_valid(&actor.signing_key, event.body.as_bytes(), &event.sig) {
        return Err("bad signature");
    }

    let without = |i: usize| {
        let mut m = state.members.clone();
        m.remove(i);
        m
    };

    match e.kind {
        "gone" => {
            let rest = without(ai);
            if actor.role == Role::Owner && !rest.is_empty() {
                next(hand_over(rest))
            } else {
                next(rest)
            }
        }
        "add" => {
            let added = parse_member(e.payload, false).ok_or("malformed member")?;
            if actor.role == Role::Member {
                return Err("add not by an admin");
            }
            match state.members.iter().position(|m| m.id == added.id) {
                None => {
                    let mut members = state.members.clone();
                    members.push(added);
                    next(members)
                }
                Some(ki) => {
                    // A signing key for a member who had none.
                    let known = &state.members[ki];
                    if !known.signing_key.is_empty() || known.public_key != added.public_key || added.signing_key.is_empty() {
                        return Err("already a member");
                    }
                    let mut members = state.members.clone();
                    members[ki].signing_key = added.signing_key;
                    next(members)
                }
            }
        }
        "remove" => {
            let ti = state
                .members
                .iter()
                .position(|m| m.id == e.payload)
                .filter(|ti| *ti != ai)
                .ok_or("remove of a non-member")?;
            let allowed = actor.role == Role::Owner || (actor.role == Role::Admin && state.members[ti].role == Role::Member);
            if !allowed {
                return Err("remove not allowed");
            }
            next(without(ti))
        }
        "role" => {
            if actor.role != Role::Owner {
                return Err("role not by the owner");
            }
            let (id, role) = e.payload.split_once(',').unwrap_or((e.payload, ""));
            let ti = state.members.iter().position(|m| m.id == id);
            let role = match (ti, role) {
                (Some(ti), "admin" | "member") if state.members[ti].role != Role::Owner && e.payload == format!("{id},{role}") => {
                    Role::parse(role).unwrap()
                }
                _ => return Err("malformed role"),
            };
            let mut members = state.members.clone();
            members[ti.unwrap()].role = role;
            next(members)
        }
        _ => Err("malformed event"),
    }
}

/// The verified state, or why and where it failed, with the state before the
/// first bad event (nothing may be wrapped for it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainResult {
    pub state: Option<ChainState>,
    pub ok: bool,
    pub reason: &'static str,
    pub seq: u32,
}

pub fn verify_chain(chat_id: &str, events: &[SignedEvent]) -> ChainResult {
    let mut state: Option<ChainState> = None;
    for event in events {
        match apply_event(state.as_ref(), chat_id, event) {
            Ok(next) => state = Some(next),
            Err(reason) => {
                return ChainResult {
                    state,
                    ok: false,
                    reason,
                    seq: event.seq,
                };
            }
        }
    }
    match state {
        None => ChainResult {
            state: None,
            ok: false,
            reason: "no start",
            seq: 0,
        },
        Some(s) => ChainResult {
            state: Some(s),
            ok: true,
            reason: "",
            seq: 0,
        },
    }
}
