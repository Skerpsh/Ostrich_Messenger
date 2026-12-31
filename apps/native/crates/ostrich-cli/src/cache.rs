//! The local cache, like the apps': the chats list, the newest messages of
//! the chats opened and the outbox, so a remembered session opens at once
//! and works offline. Only with "Remember me" (without it the CLI keeps
//! nothing). Messages are kept as the server sends them: end-to-end
//! encrypted. One file per server and account, readable only by the user
//! (the Go CLI's own), removed on logging out.

use std::collections::HashMap;

use ostrich_core::api::{Chat, Message};
use serde::{Deserialize, Serialize};

use crate::files;

/// How many of a chat's newest messages are kept.
pub const KEPT_MESSAGES: usize = 300;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachedOutgoing {
    pub message: Message,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    pub state: String,
    #[serde(default, rename = "error", skip_serializing_if = "String::is_empty")]
    pub err: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheFile {
    #[serde(default, deserialize_with = "null_default")]
    pub chats: Vec<Chat>,
    #[serde(default, deserialize_with = "null_default")]
    pub messages: HashMap<String, Vec<Message>>,
    #[serde(default, deserialize_with = "null_default")]
    pub outbox: Vec<CachedOutgoing>,
}

fn null_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn path(user_id: &str) -> Option<std::path::PathBuf> {
    if !files::is_user_id(user_id) {
        return None;
    }
    files::per_server("cache", &format!("-{user_id}.json"))
}

pub fn load(user_id: &str) -> CacheFile {
    path(user_id)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

/// Writes the cache if it changed since `previous`; returns what is on disk.
pub fn write(user_id: &str, cache: &CacheFile, previous: Vec<u8>) -> Vec<u8> {
    let Some(path) = path(user_id) else { return previous };
    match serde_json::to_vec(cache) {
        Ok(data) if data != previous && files::write_private(&path, &data).is_ok() => data,
        _ => previous,
    }
}

pub fn forget(user_id: &str) {
    if let Some(p) = path(user_id) {
        let _ = std::fs::remove_file(p);
    }
}
