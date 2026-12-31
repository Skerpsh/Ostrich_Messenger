//! Groups over the server's API: their keys, their signed members and the
//! changes an admin makes, as the app (`group-events.ts`, `groups.ts`) and
//! the CLI (`groups.go`) do them.
//!
//! A group key counts only if whoever wrapped it is known by the account key
//! this device has for them (`known`): otherwise the server could hand out
//! a key of its own and read what is written with it. A new key goes only to
//! the members the signed list holds, with the keys it holds for them.

use std::collections::BTreeMap;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{ApiError, Chat, Client, Result, null_default, path_escape};
use crate::chain::{self, ChainMember, ChainState, Role, SignedEvent};
use crate::crypto;
use crate::group::{self, GroupInfo, GroupKey};
use crate::known::KnownKeys;

/// The most members a group can have (the server's limit).
pub const MAX_MEMBERS: usize = 50;

/// A user found by @username, with their keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct FoundUser {
    pub id: String,
    pub username: String,
    #[serde(default, deserialize_with = "null_default")]
    pub public_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub signing_key: String,
    #[serde(default)]
    pub is_developer: bool,
    /// Their profile picture, "" for none.
    #[serde(default, deserialize_with = "null_default")]
    pub avatar_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct GroupMember {
    #[serde(flatten)]
    pub user: FoundUser,
    pub role: String,
    #[serde(default)]
    pub joined_at: String,
    #[serde(default)]
    pub online: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WrappedGroupKey {
    pub epoch: u32,
    pub wrapped_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub wrapper_id: String,
    pub wrapper_public_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberKey {
    pub user_id: String,
    pub wrapped_key: String,
}

/// The group's next key, wrapped for each member, with its info.
#[derive(Debug, Clone, Serialize)]
pub struct Rotation {
    pub epoch: u32,
    pub keys: Vec<MemberKey>,
    pub encrypted_info: String,
    /// The signed members the keys were wrapped for (a new key)...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// ...or the removal (removing someone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<SignedEvent>,
}

/// Who acts: the account's ID and private key.
#[derive(Clone, Copy)]
pub struct Me<'a> {
    pub id: &'a str,
    pub private_key: &'a [u8; 32],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChainStatus {
    /// Made before members were signed; nobody signed it yet.
    #[default]
    None,
    Ok,
    /// An event does not check out.
    Broken,
}

/// The group's members as this device checks them.
#[derive(Debug, Clone, Default)]
pub struct SignedGroup {
    pub status: ChainStatus,
    pub state: Option<ChainState>,
    /// In the chain and listed by the server, with the keys the chain holds.
    pub members: Vec<ChainMember>,
    /// Listed by the server, not in the chain: nothing is wrapped for them.
    pub unconfirmed: Vec<GroupMember>,
    /// Who the server lists.
    pub listed: Vec<GroupMember>,
    /// The signed events, to check the server's messages about the group.
    pub events: Vec<SignedEvent>,
}

impl SignedGroup {
    /// What is wrong with the members, for a banner ("" if nothing), and
    /// whether it is a danger rather than "not signed yet".
    pub fn trouble(&self) -> (String, bool) {
        match self.status {
            ChainStatus::Broken => (
                "This group's list of members does not check out: a change in it was not made by an admin. Its key is not shared with anyone from here.".into(),
                true,
            ),
            ChainStatus::Ok if !self.unconfirmed.is_empty() => (
                format!(
                    "{} {} listed here, but no admin added them. The group's key is not shared with them.",
                    self.unconfirmed_names(),
                    if self.unconfirmed.len() == 1 { "is" } else { "are" }
                ),
                true,
            ),
            ChainStatus::None => ("This group's members are not signed yet: an admin's updated app signs them when they open it.".into(), false),
            ChainStatus::Ok => (String::new(), false),
        }
    }

    /// A message the server wrote about the group names a signed event
    /// (seq) that is missing or says something else.
    pub fn system_unsigned(&self, content: &str) -> bool {
        if self.status == ChainStatus::None {
            return false;
        }
        let Ok(event) = serde_json::from_str::<SystemEvent>(content) else {
            return false;
        };
        let Some(seq) = event.seq else { return false };
        let wanted = match event.kind.as_str() {
            "created" => "start",
            "added" => "add",
            "removed" => "remove",
            "left" => "gone",
            "role" => "role",
            _ => "",
        };
        let target = event
            .users
            .first()
            .or(event.user.as_ref())
            .map(|u| u.id.to_lowercase())
            .unwrap_or_default();
        match self.events.iter().find(|e| e.seq == seq) {
            Some(signed) => match chain::event_kind_and_payload(&signed.body) {
                Some((kind, payload)) => kind != wanted || !payload.starts_with(&target),
                None => true,
            },
            None => true,
        }
    }

    fn unconfirmed_names(&self) -> String {
        self.unconfirmed
            .iter()
            .map(|u| format!("@{}", u.user.username))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// A new key goes to every member the server lists, so it is refused
    /// while some of them are not signed.
    pub fn everyone_signed(&self) -> Result<()> {
        if self.unconfirmed.is_empty() {
            return Ok(());
        }
        Err(refused(format!(
            "{} {} listed in this group, but no admin added them: the group's key is not shared with them",
            self.unconfirmed_names(),
            if self.unconfirmed.len() == 1 { "is" } else { "are" }
        )))
    }

    /// The signed members but `except`, to wrap a key for.
    fn users_but(&self, except: &str) -> Vec<FoundUser> {
        self.members
            .iter()
            .filter(|c| c.id != except)
            .map(|c| FoundUser {
                id: c.id.clone(),
                public_key: c.public_key.clone(),
                ..Default::default()
            })
            .collect()
    }
}

#[derive(Debug, Default, Deserialize)]
struct SystemUser {
    #[serde(default)]
    id: String,
    #[serde(default)]
    username: String,
}

#[derive(Debug, Default, Deserialize)]
struct SystemEvent {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    users: Vec<SystemUser>,
    #[serde(default)]
    user: Option<SystemUser>,
    #[serde(default)]
    role: String,
    #[serde(default)]
    seq: Option<u32>,
}

/// What a message the server wrote about a group says, e.g. "@ann added
/// @bob".
pub fn system_text(sender_id: &str, sender_username: &str, content: &str, own_id: &str) -> String {
    let name = |u: &SystemUser| {
        if u.id == own_id {
            "you".to_owned()
        } else {
            format!("@{}", u.username)
        }
    };
    let actor = if sender_id == own_id {
        "You".to_owned()
    } else {
        format!("@{sender_username}")
    };
    let Ok(event) = serde_json::from_str::<SystemEvent>(content) else {
        return "Group changed".into();
    };
    let names = event.users.iter().map(name).collect::<Vec<_>>().join(", ");
    match (event.kind.as_str(), &event.user) {
        ("created", _) => format!("{actor} created the group"),
        ("added", _) => format!("{actor} added {names}"),
        ("removed", _) => format!("{actor} removed {names}"),
        ("left", _) => format!("{actor} left the group"),
        ("role", Some(u)) if event.role == "admin" => format!("{actor} made {} an admin", name(u)),
        ("role", Some(u)) => format!("{actor} made {} a member", name(u)),
        ("info", _) => format!("{actor} changed the group's name or photo"),
        ("owner", Some(u)) if u.id == own_id => "You are now the owner".into(),
        ("owner", Some(u)) => format!("@{} is now the owner", u.username),
        _ => "Group changed".into(),
    }
}

fn refused(message: impl Into<String>) -> ApiError {
    ApiError::Server {
        status: 0,
        code: String::new(),
        message: message.into(),
    }
}

fn chat_path(chat_id: &str) -> String {
    format!("/api/chats/{}", path_escape(chat_id))
}

/// The keys of a group wrapped for this user that it can trust, by epoch;
/// `distrusted` when one came from someone whose key changed. Keys of
/// wrappers seen for the first time are remembered in `known`.
#[derive(Default)]
pub struct Unwrapped {
    pub keys: BTreeMap<u32, GroupKey>,
    pub distrusted: bool,
    pub known_changed: bool,
}

pub fn unwrap_keys(chat_id: &str, wrapped: &[WrappedGroupKey], me: Me<'_>, known: &mut KnownKeys, have: impl Fn(u32) -> bool) -> Unwrapped {
    let own = crypto::public_key_of(me.private_key);
    let mut out = Unwrapped::default();
    for item in wrapped {
        if have(item.epoch) || out.keys.contains_key(&item.epoch) {
            continue;
        }
        if item.wrapper_public_key != own {
            // Nobody to check the key against: the server could have made it.
            if item.wrapper_id.is_empty() {
                continue;
            }
            match known.public_of(&item.wrapper_id) {
                None => {
                    known.remember(&item.wrapper_id, &item.wrapper_public_key, "");
                    out.known_changed = true;
                }
                Some(public) if public != item.wrapper_public_key => {
                    out.distrusted = true;
                    continue;
                }
                Some(_) => {}
            }
        }
        if let Ok(key) = group::unwrap_group_key(
            &item.wrapped_key,
            item.epoch,
            chat_id,
            me.private_key,
            me.id,
            &item.wrapper_public_key,
        ) {
            out.keys.insert(item.epoch, key);
        }
    }
    out
}

fn wrap_for(key: &[u8; 32], epoch: u32, chat_id: &str, me: Me<'_>, members: &[FoundUser]) -> Result<Vec<MemberKey>> {
    if let Some(u) = members.iter().find(|u| u.public_key.is_empty()) {
        return Err(refused(format!("@{} has not set up end-to-end encryption yet", u.username)));
    }
    members
        .iter()
        .map(|m| {
            Ok(MemberKey {
                user_id: m.id.clone(),
                wrapped_key: group::wrap_group_key(key, epoch, chat_id, me.private_key, &m.id, &m.public_key)?,
            })
        })
        .collect()
}

fn next_key(chat: &Chat, info: &GroupInfo, me: Me<'_>, members: &[FoundUser]) -> Result<(Rotation, GroupKey)> {
    let epoch = chat.key_epoch + 1;
    let key = group::new_group_key();
    let keys = wrap_for(&key, epoch, &chat.id, me, members)?;
    let encrypted_info = group::encrypt_group_info(info, &key, epoch, &chat.id);
    Ok((
        Rotation {
            epoch,
            keys,
            encrypted_info,
            head: None,
            event: None,
        },
        key,
    ))
}

/// What an invite link to a group says before joining: the group's name is
/// encrypted, so it shows once the user is a member.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct InviteInfo {
    /// Only once the user is a member.
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub invited_by: Option<String>,
    #[serde(default)]
    pub member_count: u32,
    /// "member", "requested" or "none".
    pub status: String,
}

/// Someone who opened the group's invite link and asks to join.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct JoinRequest {
    #[serde(flatten)]
    pub user: FoundUser,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

impl Client {
    // --- invite links: opening one asks to join, an admin lets people in ---

    /// The group's invite link token, if it has one (admins).
    pub async fn invite(&self, chat_id: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct R {
            token: Option<String>,
        }
        Ok(self.get::<R>(&format!("/api/chats/{}/invite", path_escape(chat_id))).await?.token)
    }

    /// A new link (the old one stops working).
    pub async fn make_invite(&self, chat_id: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct R {
            token: String,
        }
        let r: R = self
            .request(Method::PUT, &format!("/api/chats/{}/invite", path_escape(chat_id)), None)
            .await?;
        Ok(r.token)
    }

    pub async fn remove_invite(&self, chat_id: &str) -> Result<()> {
        self.request::<Value>(Method::DELETE, &format!("/api/chats/{}/invite", path_escape(chat_id)), None)
            .await
            .map(drop)
    }

    pub async fn invite_info(&self, token: &str) -> Result<InviteInfo> {
        #[derive(Deserialize)]
        struct R {
            invite: InviteInfo,
        }
        Ok(self.get::<R>(&format!("/api/invites/{}", path_escape(token))).await?.invite)
    }

    pub async fn request_to_join(&self, token: &str) -> Result<()> {
        self.request::<Value>(Method::POST, &format!("/api/invites/{}/request", path_escape(token)), None)
            .await
            .map(drop)
    }

    pub async fn cancel_join_request(&self, token: &str) -> Result<()> {
        self.request::<Value>(Method::DELETE, &format!("/api/invites/{}/request", path_escape(token)), None)
            .await
            .map(drop)
    }

    pub async fn join_requests(&self, chat_id: &str) -> Result<Vec<JoinRequest>> {
        #[derive(Deserialize)]
        struct R {
            requests: Vec<JoinRequest>,
        }
        Ok(self
            .get::<R>(&format!("/api/chats/{}/requests", path_escape(chat_id)))
            .await?
            .requests)
    }

    pub async fn decline_join_request(&self, chat_id: &str, user_id: &str) -> Result<()> {
        self.request::<Value>(
            Method::DELETE,
            &format!("/api/chats/{}/requests/{}", path_escape(chat_id), path_escape(user_id)),
            None,
        )
        .await
        .map(drop)
    }

    pub async fn find_user(&self, username: &str) -> Result<FoundUser> {
        #[derive(Deserialize)]
        struct R {
            user: FoundUser,
        }
        Ok(self
            .get::<R>(&format!("/api/users/by-username/{}", path_escape(username)))
            .await?
            .user)
    }

    pub async fn group_members(&self, chat_id: &str) -> Result<Vec<GroupMember>> {
        #[derive(Deserialize)]
        struct R {
            members: Vec<GroupMember>,
        }
        Ok(self.get::<R>(&format!("{}/members", chat_path(chat_id))).await?.members)
    }

    pub async fn group_keys(&self, chat_id: &str) -> Result<Vec<WrappedGroupKey>> {
        #[derive(Deserialize)]
        struct R {
            keys: Vec<WrappedGroupKey>,
        }
        Ok(self.get::<R>(&format!("{}/keys", chat_path(chat_id))).await?.keys)
    }

    pub async fn group_events(&self, chat_id: &str) -> Result<Vec<SignedEvent>> {
        #[derive(Deserialize)]
        struct R {
            events: Vec<SignedEvent>,
        }
        Ok(self.get::<R>(&format!("{}/events", chat_path(chat_id))).await?.events)
    }

    /// The start of a group made before members were signed, or a signing
    /// key for a member who had none.
    async fn post_group_event(&self, chat_id: &str, event: &SignedEvent) -> Result<()> {
        self.post::<Value>(&format!("{}/events", chat_path(chat_id)), json!({ "event": event }))
            .await
            .map(drop)
    }

    async fn load_chain(&self, chat_id: &str) -> Result<(ChainStatus, Option<ChainState>, Vec<SignedEvent>)> {
        let events = self.group_events(chat_id).await?;
        if events.is_empty() {
            return Ok((ChainStatus::None, None, events));
        }
        let result = chain::verify_chain(chat_id, &events);
        Ok(if result.ok {
            (ChainStatus::Ok, result.state, events)
        } else {
            (ChainStatus::Broken, None, events)
        })
    }

    /// A group made before members were signed: its owner's or an admin's
    /// app signs who is in it now (the one time the server's list is taken
    /// as it is).
    async fn start_chain(&self, me: Me<'_>, chat_id: &str, listed: &[GroupMember], known: &KnownKeys) -> Result<()> {
        if !listed.iter().any(|m| m.user.id == me.id && m.role != "member") {
            return Err(refused(
                "this group's members are not signed yet: an admin's updated app does it when they open it",
            ));
        }
        self.set_signing_key(me.private_key).await?;
        let mut sorted = listed.to_vec();
        sorted.sort_by(|a, b| a.joined_at.cmp(&b.joined_at).then_with(|| a.user.id.cmp(&b.user.id)));
        let mut members = Vec::with_capacity(sorted.len());
        for m in &sorted {
            let role = match m.role.as_str() {
                "owner" => Role::Owner,
                "admin" => Role::Admin,
                _ => Role::Member,
            };
            let (public_key, signing_key) = if m.user.id == me.id {
                (crypto::public_key_of(me.private_key), crypto::signing_key_of(me.private_key))
            } else if m.user.public_key.is_empty() || known.changed(&m.user.id, &m.user.public_key, &m.user.signing_key) {
                return Err(refused(
                    "a member's security key has changed: compare safety codes before the group's members are signed",
                ));
            } else {
                (m.user.public_key.clone(), m.user.signing_key.clone())
            };
            members.push(ChainMember {
                id: m.user.id.clone(),
                role,
                public_key,
                signing_key,
            });
        }
        let event = chain::make_event(None, chat_id, "start", me.id, &chain::start_payload(&members), me.private_key);
        match self.post_group_event(chat_id, &event).await {
            // Someone else started it meanwhile: theirs is loaded next.
            Err(ApiError::Server { status: 409, .. }) => Ok(()),
            other => other,
        }
    }

    /// Members on an older app had no signing key when they were signed in;
    /// an admin's app gives the one their app has set since.
    async fn give_signing_keys(&self, me: Me<'_>, chat_id: &str, mut state: ChainState, listed: &[GroupMember]) -> ChainState {
        if !state.members.iter().any(|m| m.id == me.id && m.role != Role::Member) {
            return state;
        }
        let missing: Vec<_> = state
            .members
            .iter()
            .filter(|m| m.signing_key.is_empty())
            .filter_map(|m| {
                let l = listed.iter().find(|l| l.user.id == m.id)?;
                (!l.user.signing_key.is_empty() && l.user.public_key == m.public_key).then(|| (m.clone(), l.user.signing_key.clone()))
            })
            .collect();
        for (m, signing_key) in missing {
            let event = chain::make_event(
                Some(&state),
                chat_id,
                "add",
                me.id,
                &chain::add_payload(&m.id, &m.public_key, &signing_key),
                me.private_key,
            );
            if self.post_group_event(chat_id, &event).await.is_err() {
                break;
            }
            match self.load_chain(chat_id).await {
                Ok((ChainStatus::Ok, Some(next), _)) => state = next,
                _ => break,
            }
        }
        state
    }

    /// The group's members as this device checks them. An error if they
    /// cannot be checked (not signed yet and this user is no admin, or an
    /// event that does not check out); the group still comes back for the
    /// banner.
    pub async fn signed_members(&self, me: Me<'_>, chat_id: &str, known: &KnownKeys) -> (SignedGroup, Result<()>) {
        let mut out = SignedGroup::default();
        let listed = match self.group_members(chat_id).await {
            Ok(l) => l,
            Err(e) => return (out, Err(e)),
        };
        out.listed = listed.clone();
        let (mut status, mut state, mut events) = match self.load_chain(chat_id).await {
            Ok(r) => r,
            Err(e) => return (out, Err(e)),
        };
        if status == ChainStatus::None {
            if let Err(e) = self.start_chain(me, chat_id, &listed, known).await {
                return (out, Err(e));
            }
            (status, state, events) = match self.load_chain(chat_id).await {
                Ok(r) => r,
                Err(e) => return (out, Err(e)),
            };
        }
        if let (ChainStatus::Ok, Some(s)) = (status, state.take()) {
            let before = s.seq;
            let s = self.give_signing_keys(me, chat_id, s, &listed).await;
            if s.seq != before
                && let Ok(fresh) = self.group_events(chat_id).await
            {
                events = fresh;
            }
            state = Some(s);
        }
        out.events = events;
        out.status = status;
        let Some(state) = state.filter(|_| status == ChainStatus::Ok) else {
            return (
                out,
                Err(refused(
                    "this group's members could not be checked: its key is not shared with anyone from here",
                )),
            );
        };
        out.unconfirmed = listed
            .iter()
            .filter(|l| !state.members.iter().any(|c| c.id == l.user.id))
            .cloned()
            .collect();
        out.members = state
            .members
            .iter()
            .filter(|c| listed.iter().any(|l| l.user.id == c.id))
            .cloned()
            .collect();
        out.state = Some(state);
        (out, Ok(()))
    }

    async fn checked(&self, me: Me<'_>, chat_id: &str, known: &KnownKeys) -> Result<SignedGroup> {
        let (signed, result) = self.signed_members(me, chat_id, known).await;
        result.map(|_| signed)
    }

    /// Creates a group with these members (found by @username, with their
    /// keys checked against `known` by the caller); returns its id and key.
    pub async fn create_group(&self, me: Me<'_>, name: &str, members: &[FoundUser]) -> Result<(String, GroupKey)> {
        let id = crypto::new_message_id();
        let key = group::new_group_key();
        let own = FoundUser {
            id: me.id.to_owned(),
            public_key: crypto::public_key_of(me.private_key),
            ..Default::default()
        };
        let everyone: Vec<FoundUser> = std::iter::once(own.clone()).chain(members.iter().cloned()).collect();
        let keys = wrap_for(&key, 1, &id, me, &everyone)?;
        self.set_signing_key(me.private_key).await?;
        // Who is in it is signed from the start.
        let mut list = vec![ChainMember {
            id: me.id.to_owned(),
            role: Role::Owner,
            public_key: own.public_key,
            signing_key: crypto::signing_key_of(me.private_key),
        }];
        list.extend(members.iter().map(|u| ChainMember {
            id: u.id.clone(),
            role: Role::Member,
            public_key: u.public_key.clone(),
            signing_key: u.signing_key.clone(),
        }));
        let body = json!({
            "id": id,
            "encrypted_info": group::encrypt_group_info(&GroupInfo { name: name.to_owned(), photo: None }, &key, 1, &id),
            "keys": keys,
            "event": chain::make_event(None, &id, "start", me.id, &chain::start_payload(&list), me.private_key),
        });
        self.post::<Value>("/api/groups", body).await?;
        Ok((id, key))
    }

    /// Adds a user (an admin), signed with the keys this device knows them
    /// by, with the group's current key wrapped for them.
    pub async fn add_member(&self, me: Me<'_>, chat: &Chat, key: &[u8; 32], user: &FoundUser, known: &KnownKeys) -> Result<()> {
        if known.changed(&user.id, &user.public_key, &user.signing_key) {
            return Err(refused(format!(
                "@{}'s security key has changed: compare safety codes first",
                user.username
            )));
        }
        let keys = wrap_for(key, chat.key_epoch, &chat.id, me, std::slice::from_ref(user))?;
        let signed = self.checked(me, &chat.id, known).await?;
        let event = chain::make_event(
            signed.state.as_ref(),
            &chat.id,
            "add",
            me.id,
            &chain::add_payload(&user.id, &user.public_key, &user.signing_key),
            me.private_key,
        );
        let body = json!({ "user_id": user.id, "wrapped_key": keys[0].wrapped_key, "epoch": chat.key_epoch, "event": event });
        self.post::<Value>(&format!("{}/members", chat_path(&chat.id)), body)
            .await
            .map(drop)
    }

    /// The group's next key for its signed members (an admin wants one, or
    /// someone left); returns its epoch and key.
    pub async fn rotate_key(&self, me: Me<'_>, chat: &Chat, info: &GroupInfo, known: &KnownKeys) -> Result<(u32, GroupKey)> {
        let signed = self.checked(me, &chat.id, known).await?;
        signed.everyone_signed()?;
        let (mut rotation, key) = next_key(chat, info, me, &signed.users_but(""))?;
        rotation.head = signed.state.map(|s| s.head);
        self.post::<Value>(
            &format!("{}/keys", chat_path(&chat.id)),
            serde_json::to_value(&rotation).expect("serializes"),
        )
        .await?;
        Ok((rotation.epoch, key))
    }

    /// Removes a member; the others get the next key right away.
    pub async fn remove_member(
        &self,
        me: Me<'_>,
        chat: &Chat,
        info: &GroupInfo,
        member_id: &str,
        known: &KnownKeys,
    ) -> Result<(u32, GroupKey)> {
        let signed = self.checked(me, &chat.id, known).await?;
        signed.everyone_signed()?;
        let (mut rotation, key) = next_key(chat, info, me, &signed.users_but(member_id))?;
        rotation.event = Some(chain::make_event(
            signed.state.as_ref(),
            &chat.id,
            "remove",
            me.id,
            &member_id.to_lowercase(),
            me.private_key,
        ));
        let body = serde_json::to_value(&rotation).expect("serializes");
        self.request::<Value>(
            Method::DELETE,
            &format!("{}/members/{}", chat_path(&chat.id), path_escape(member_id)),
            Some(&body),
        )
        .await?;
        Ok((rotation.epoch, key))
    }

    pub async fn set_member_role(&self, me: Me<'_>, chat_id: &str, member_id: &str, role: Role, known: &KnownKeys) -> Result<()> {
        let signed = self.checked(me, chat_id, known).await?;
        let event = chain::make_event(
            signed.state.as_ref(),
            chat_id,
            "role",
            me.id,
            &chain::role_payload(member_id, role),
            me.private_key,
        );
        let body = json!({ "role": role.as_str(), "event": event });
        self.request::<Value>(
            Method::PUT,
            &format!("{}/members/{}/role", chat_path(chat_id), path_escape(member_id)),
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// Renames the group (its photo stays), with its current key.
    pub async fn rename_group(&self, chat: &Chat, key: &[u8; 32], info: &GroupInfo, name: &str) -> Result<()> {
        let info = GroupInfo {
            name: name.to_owned(),
            ..info.clone()
        };
        let body = json!({ "encrypted_info": group::encrypt_group_info(&info, key, chat.key_epoch, &chat.id) });
        self.request::<Value>(Method::PUT, &format!("{}/info", chat_path(&chat.id)), Some(&body))
            .await
            .map(drop)
    }

    /// Sets the group's photo (an uploaded attachment), or takes it away.
    pub async fn set_group_photo(&self, chat: &Chat, key: &[u8; 32], info: &GroupInfo, photo: Option<group::GroupPhoto>) -> Result<()> {
        let info = GroupInfo { photo, ..info.clone() };
        let body = json!({ "encrypted_info": group::encrypt_group_info(&info, key, chat.key_epoch, &chat.id) });
        self.request::<Value>(Method::PUT, &format!("{}/info", chat_path(&chat.id)), Some(&body))
            .await
            .map(drop)
    }

    /// The group's key to write with now: its keys are fetched again (the
    /// server refused a message because the key changed), and if someone
    /// left, this member makes the next key first. Keys found are added to
    /// `keys`; returns the chat as it is now and the epoch to use.
    pub async fn key_to_send(
        &self,
        me: Me<'_>,
        chat_id: &str,
        keys: &mut BTreeMap<u32, GroupKey>,
        known: &mut KnownKeys,
    ) -> Result<(Chat, u32)> {
        let chat = self
            .chats()
            .await?
            .into_iter()
            .find(|c| c.id == chat_id && c.kind == "group")
            .ok_or_else(|| refused("you are no longer in this group"))?;
        let got = unwrap_keys(chat_id, &self.group_keys(chat_id).await?, me, known, |e| keys.contains_key(&e));
        keys.extend(got.keys);
        let mut epoch = chat.key_epoch;
        if chat.rotation_needed {
            let info = group::decrypt_group_info(&chat.encrypted_info, |e| keys.get(&e).map(|k| &**k), chat_id)
                .ok_or_else(|| refused("the group's key has not loaded yet"))?;
            let (next, key) = self.rotate_key(me, &chat, &info, known).await?;
            keys.insert(next, key);
            epoch = next;
        }
        if !keys.contains_key(&epoch) {
            return Err(refused("the group's key has not loaded yet"));
        }
        Ok((chat, epoch))
    }

    pub async fn leave_group(&self, me: Me<'_>, chat_id: &str) -> Result<()> {
        self.request::<Value>(
            Method::DELETE,
            &format!("{}/members/{}", chat_path(chat_id), path_escape(me.id)),
            None,
        )
        .await
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_texts() {
        let c = r#"{"type":"added","users":[{"id":"b","username":"bob"},{"id":"me","username":"x"}],"seq":2}"#;
        assert_eq!(system_text("a", "ann", c, "me"), "@ann added @bob, you");
        assert_eq!(
            system_text("me", "x", r#"{"type":"created","seq":0}"#, "me"),
            "You created the group"
        );
        assert_eq!(
            system_text(
                "a",
                "ann",
                r#"{"type":"role","user":{"id":"b","username":"bob"},"role":"admin"}"#,
                "me"
            ),
            "@ann made @bob an admin"
        );
        assert_eq!(system_text("a", "ann", "nonsense", "me"), "Group changed");
    }

    #[test]
    fn unsigned_system_messages_are_caught() {
        let key = [7u8; 32];
        let me = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let bob = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
        let start = chain::make_event(
            None,
            "chat",
            "start",
            me,
            &chain::start_payload(&[ChainMember {
                id: me.into(),
                role: Role::Owner,
                public_key: crypto::public_key_of(&key),
                signing_key: crypto::signing_key_of(&key),
            }]),
            &key,
        );
        let g = SignedGroup {
            status: ChainStatus::Ok,
            events: vec![start],
            ..Default::default()
        };
        assert!(!g.system_unsigned(r#"{"type":"created","seq":0}"#));
        // The server says Bob was added in event 1, which does not exist.
        let added = format!(r#"{{"type":"added","users":[{{"id":"{bob}","username":"bob"}}],"seq":1}}"#);
        assert!(g.system_unsigned(&added));
        // Event 0 is the start, not an add.
        let wrong = format!(r#"{{"type":"added","users":[{{"id":"{bob}","username":"bob"}}],"seq":0}}"#);
        assert!(g.system_unsigned(&wrong));
        // Without a seq (made before signing) it is not judged.
        assert!(!g.system_unsigned(r#"{"type":"added","users":[]}"#));
    }
}
