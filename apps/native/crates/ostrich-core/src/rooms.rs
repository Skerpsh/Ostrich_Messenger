//! Anonymous rooms (backend rooms.ts): public rooms of up to 50 people,
//! where the user is a persona with a name chosen at each entry. Not
//! end-to-end encrypted: the server keeps each room's key (it comes with the
//! chats list) and knows which account is behind each name. Inside a room,
//! messages go through the chats' routes, encrypted with the room's key like
//! a group's (epoch 0), from the persona.

use serde::Deserialize;
use serde_json::json;

use crate::api::{Client, Result, null_default, path_escape};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Room {
    pub id: String,
    pub room_number: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub member_count: u32,
    #[serde(default)]
    pub capacity: u32,
    /// The user is in it.
    #[serde(default)]
    pub joined: bool,
}

impl Room {
    pub fn full(&self) -> bool {
        !self.joined && self.member_count >= self.capacity
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Rooms {
    pub rooms: Vec<Room>,
    /// The name the user had last time, and a new random one.
    #[serde(default, deserialize_with = "null_default")]
    pub last_nickname: String,
    #[serde(default, deserialize_with = "null_default")]
    pub random_nickname: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Joined {
    pub chat_id: String,
    pub persona_id: String,
}

/// A persona's tag ("a3f"): its id is new at every entry, so whoever takes a
/// name someone had before can still be told apart.
pub fn persona_tag(id: &str) -> &str {
    id.get(..3).unwrap_or(id)
}

impl Client {
    pub async fn rooms(&self) -> Result<Rooms> {
        self.get("/api/rooms").await
    }

    pub async fn random_nickname(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct R {
            nickname: String,
        }
        Ok(self.get::<R>("/api/rooms/nickname").await?.nickname)
    }

    /// Enters under a name (the rules of usernames).
    pub async fn join_room(&self, room_id: &str, nickname: &str) -> Result<Joined> {
        let path = format!("/api/rooms/{}/join", path_escape(room_id));
        self.post(&path, json!({ "nickname": nickname })).await
    }

    /// What the user wrote stays, under the name they had.
    pub async fn leave_room(&self, room_id: &str) -> Result<()> {
        let path = format!("/api/rooms/{}/leave", path_escape(room_id));
        self.post::<serde_json::Value>(&path, json!({})).await.map(|_| ())
    }

    /// Reports someone else's message; three reports remove it. Whether it
    /// was removed.
    pub async fn report_room_message(&self, room_id: &str, message_id: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct R {
            #[serde(default)]
            deleted: bool,
        }
        let path = format!("/api/rooms/{}/messages/{}/report", path_escape(room_id), path_escape(message_id));
        Ok(self.post::<R>(&path, json!({})).await?.deleted)
    }
}
