//! Group encryption, the same as `apps/mobile-web/src/crypto/crypto.ts` and
//! `apps/cli/group_crypto.go`: a group key per epoch, wrapped for every
//! member; "e3:<epoch>:…" messages and "i1:<epoch>:…" group info.

use std::sync::LazyLock;

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Error;
use crate::crypto::{Decrypted, KEY_LEN, b64, dh_b64, hkdf32, open, random_bytes, seal, unb64};

const GROUP_WRAP_INFO: &[u8] = b"ostrich/v1 group key-wrap";
pub const PREFIX_GROUP: &str = "e3:";
pub const PREFIX_INFO: &str = "i1:";

static GROUP_MESSAGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^e3:(\d{1,9}):([A-Za-z0-9+/]+={0,2})$").unwrap());
static GROUP_INFO_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^i1:(\d{1,9}):([A-Za-z0-9+/]+={0,2})$").unwrap());

pub type GroupKey = Zeroizing<[u8; KEY_LEN]>;

pub fn new_group_key() -> GroupKey {
    Zeroizing::new(random_bytes())
}

fn wrap_key(private: &[u8; 32], other_public: &str, chat_id: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
    let shared = dh_b64(private, other_public)?;
    Ok(hkdf32(shared.as_ref(), chat_id.as_bytes(), GROUP_WRAP_INFO))
}

fn key_aad(chat_id: &str, epoch: u32, member_id: &str) -> Vec<u8> {
    format!("ostrich/v1 group key\0{chat_id}\0{epoch}\0{member_id}").into_bytes()
}

/// Wraps a group key for a member, with their public key.
pub fn wrap_group_key(
    group_key: &[u8; KEY_LEN],
    epoch: u32,
    chat_id: &str,
    private: &[u8; 32],
    member_id: &str,
    member_public: &str,
) -> Result<String, Error> {
    let key = wrap_key(private, member_public, chat_id)?;
    Ok(b64(&seal(key.as_ref(), &key_aad(chat_id, epoch, member_id), group_key)))
}

/// Unwraps the group key wrapped for this user by the owner of
/// `wrapper_public`.
pub fn unwrap_group_key(
    wrapped: &str,
    epoch: u32,
    chat_id: &str,
    private: &[u8; 32],
    own_id: &str,
    wrapper_public: &str,
) -> Result<GroupKey, Error> {
    let data = unb64(wrapped).map_err(|_| Error::BadGroupKey)?;
    let key = wrap_key(private, wrapper_public, chat_id).map_err(|_| Error::BadGroupKey)?;
    let plain = Zeroizing::new(open(key.as_ref(), &key_aad(chat_id, epoch, own_id), &data).ok_or(Error::BadGroupKey)?);
    Ok(Zeroizing::new(plain.as_slice().try_into().map_err(|_| Error::BadGroupKey)?))
}

fn message_aad(chat_id: &str, sender_id: &str, message_id: &str, epoch: u32) -> Vec<u8> {
    format!("ostrich/v3 group message\0{chat_id}\0{sender_id}\0{message_id}\0{epoch}").into_bytes()
}

pub fn encrypt_group_message(
    text: &str,
    message_id: &str,
    sender_id: &str,
    group_key: &[u8; KEY_LEN],
    epoch: u32,
    chat_id: &str,
) -> String {
    let sealed = seal(group_key, &message_aad(chat_id, sender_id, message_id, epoch), text.as_bytes());
    format!("{PREFIX_GROUP}{epoch}:{}", b64(&sealed))
}

/// Reads "<prefix><epoch>:<base64>".
fn split_epoch(content: &str, re: &Regex) -> Option<(u32, Vec<u8>)> {
    let caps = re.captures(content)?;
    let epoch = caps[1].parse().ok()?;
    let data = unb64(&caps[2]).ok()?;
    (data.len() >= crate::crypto::NONCE_LEN).then_some((epoch, data))
}

/// The epoch whose key an "e3" message needs.
pub fn group_message_epoch(content: &str) -> Option<u32> {
    split_epoch(content, &GROUP_MESSAGE_RE).map(|(epoch, _)| epoch)
}

/// Decrypts an "e3" message with the key of its epoch (`key_of` gives it, or
/// `None` when this device does not have it).
pub fn decrypt_group_message<K: std::ops::Deref<Target = [u8; KEY_LEN]>>(
    content: &str,
    message_id: &str,
    sender_id: &str,
    key_of: impl Fn(u32) -> Option<K>,
    chat_id: &str,
) -> Decrypted {
    let Some((epoch, data)) = split_epoch(content, &GROUP_MESSAGE_RE) else {
        return Decrypted::Failed;
    };
    let Some(key) = key_of(epoch) else {
        return Decrypted::Failed;
    };
    match open(&*key, &message_aad(chat_id, sender_id, message_id, epoch), &data).map(String::from_utf8) {
        Some(Ok(text)) => Decrypted::Ok(text),
        _ => Decrypted::Failed,
    }
}

/// What a group's members see of it; the server never does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub photo: Option<GroupPhoto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupPhoto {
    pub id: String,
    pub key: String,
    pub mime: String,
}

fn info_aad(chat_id: &str, epoch: u32) -> Vec<u8> {
    format!("ostrich/v1 group info\0{chat_id}\0{epoch}").into_bytes()
}

pub fn encrypt_group_info(info: &GroupInfo, group_key: &[u8; KEY_LEN], epoch: u32, chat_id: &str) -> String {
    let data = serde_json::to_vec(info).expect("group info serializes");
    format!("{PREFIX_INFO}{epoch}:{}", b64(&seal(group_key, &info_aad(chat_id, epoch), &data)))
}

/// The group's info, or `None` if it cannot be read (yet).
pub fn decrypt_group_info<K: std::ops::Deref<Target = [u8; KEY_LEN]>>(
    encrypted: &str,
    key_of: impl Fn(u32) -> Option<K>,
    chat_id: &str,
) -> Option<GroupInfo> {
    let (epoch, data) = split_epoch(encrypted, &GROUP_INFO_RE)?;
    let key = key_of(epoch)?;
    let plain = open(&*key, &info_aad(chat_id, epoch), &data)?;
    serde_json::from_slice::<GroupInfo>(&plain)
        .ok()
        .filter(|info| !info.name.is_empty())
}
