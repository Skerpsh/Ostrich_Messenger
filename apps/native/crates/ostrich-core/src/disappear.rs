//! "If I disappear", as the apps do it (backend disappear.ts): messages
//! written ahead, encrypted for their chat like any message, that the server
//! sends for the user when they have not opened Ostrich for the days they
//! chose. Opening the app tells the server "I'm here" and the days start
//! again.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::api::{AccountKeys, ApiError, Client, Result, null_default, path_escape};
use crate::crypto;

pub const MIN_DAYS: u32 = 2;
pub const MAX_DAYS: u32 = 3650;
/// The most messages one account can leave.
pub const MAX_MESSAGES: usize = 20;
/// The days the apps offer.
pub const PRESETS: [u32; 5] = [7, 30, 90, 180, 365];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub days: u32,
    pub last_active_at: String,
    /// When it goes off; none once it has.
    #[serde(default)]
    pub due_at: Option<String>,
    /// Warnings sent: 1 a week before, 2 a day before, 3 an hour before.
    #[serde(default)]
    pub warned: u8,
    #[serde(default)]
    pub triggered_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftMessage {
    pub id: String,
    pub chat_id: String,
    /// Encrypted for the chat, like any message.
    pub content: String,
    #[serde(default, deserialize_with = "null_default")]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    /// Not sendable as it is (left the chat, or the group's key changed).
    #[serde(default)]
    pub stale: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisappearStatus {
    pub switch: Option<Switch>,
    #[serde(default, deserialize_with = "null_default")]
    pub messages: Vec<LeftMessage>,
}

impl DisappearStatus {
    /// On and not gone off.
    pub fn on(&self) -> bool {
        self.switch.as_ref().is_some_and(|s| s.triggered_at.is_none())
    }
}

/// The answer to "I'm here".
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Alive {
    #[serde(flatten)]
    pub status: DisappearStatus,
    /// The warning sent before (1 to 3), or 0.
    #[serde(default)]
    pub was_warned: u8,
}

/// Why these days cannot be chosen, if they cannot.
pub fn days_problem(days: u32) -> Option<String> {
    (!(MIN_DAYS..=MAX_DAYS).contains(&days)).then(|| format!("From {MIN_DAYS} to {MAX_DAYS} days"))
}

impl Client {
    pub async fn disappear(&self) -> Result<DisappearStatus> {
        self.get("/api/disappear").await
    }

    /// On, or a new period: the days start again.
    pub async fn set_disappear(&self, days: u32) -> Result<DisappearStatus> {
        self.request(reqwest::Method::PUT, "/api/disappear", Some(&json!({ "days": days })))
            .await
    }

    /// Off: the switch and its messages go.
    pub async fn turn_off_disappear(&self) -> Result<DisappearStatus> {
        self.request(reqwest::Method::DELETE, "/api/disappear", None).await
    }

    /// "I'm here": sent when the app is opened.
    pub async fn disappear_alive(&self) -> Result<Alive> {
        self.post("/api/disappear/alive", json!({})).await
    }

    /// A message to leave, new or changed: `content` is encrypted for the
    /// chat, bound to `id` like any message.
    pub async fn save_left_message(&self, id: &str, chat_id: &str, content: &str, attachments: &[String]) -> Result<DisappearStatus> {
        let path = format!("/api/disappear/messages/{}", path_escape(id));
        let body = json!({ "chat_id": chat_id, "content": content, "attachments": attachments });
        self.request(reqwest::Method::PUT, &path, Some(&body)).await
    }

    /// The OstrichID typed, normalized, if it is this account's: it must
    /// open the account's private key (the one this device has).
    pub async fn checked_ostrich_id(&self, typed: &str, private_key: &[u8; 32]) -> Result<String> {
        let wrong = |text| ApiError::Crypto(crate::Error::Invalid(text));
        let id = crypto::normalize_ostrich_id(typed).ok_or(wrong("Type your OstrichID, 20 characters"))?;
        #[derive(Deserialize)]
        struct R {
            keys: AccountKeys,
        }
        let keys = self.get::<R>("/api/auth/keys").await?.keys;
        match crypto::open_private_key(&crypto::derive_from_ostrich_id(&id), &keys.encrypted_private_key) {
            Ok(opened) if crypto::public_key_of(&opened) == crypto::public_key_of(private_key) => Ok(id),
            _ => Err(wrong("This is not your OstrichID")),
        }
    }

    pub async fn delete_left_message(&self, id: &str) -> Result<DisappearStatus> {
        let path = format!("/api/disappear/messages/{}", path_escape(id));
        self.request(reqwest::Method::DELETE, &path, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_servers_answer() {
        let alive: Alive = serde_json::from_str(
            r#"{"switch":{"days":30,"last_active_at":"2026-12-30T10:00:00.000Z","due_at":"2027-01-29T10:00:00.000Z","warned":0,"triggered_at":null},
                "messages":[{"id":"m","chat_id":"c","content":"e2:x","attachments":null,"created_at":"2026-12-30T10:00:00.000Z","stale":false}],
                "was_warned":2}"#,
        )
        .unwrap();
        assert!(alive.status.on());
        assert_eq!(alive.was_warned, 2);
        assert!(alive.status.messages[0].attachments.is_empty());
        let off: DisappearStatus = serde_json::from_str(r#"{"switch":null,"messages":[]}"#).unwrap();
        assert!(!off.on());
        assert_eq!(days_problem(1).as_deref(), Some("From 2 to 3650 days"));
        assert_eq!(days_problem(30), None);
    }
}
