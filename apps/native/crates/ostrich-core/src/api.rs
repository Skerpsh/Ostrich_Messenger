//! The server's HTTP API, the same calls as `apps/mobile-web/src/api/api.ts`
//! and `apps/cli/api.go`. Everything the server sees here is encrypted on this
//! device first (see [`crate::crypto`]); the OstrichID itself is never sent.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::crypto::{self, KeyMaterial, PrivateKey};

/// Ostrich's own server: its API, as the apps and the CLI have it.
pub const DEFAULT_SERVER: &str = "https://api.ostrich-messenger.online";
/// Ostrich's web app, where invite and profile links of the default server
/// point.
pub const DEFAULT_WEB: &str = "https://ostrich-messenger.online";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Message history (up to 500 messages, encrypted) fits easily.
const MAX_RESPONSE: usize = 16 << 20;
const ATTACHMENT_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("session expired, please log in again")]
    SessionExpired,
    /// The server's own answer: its message and, for some, a code.
    #[error("{message}")]
    Server { status: u16, code: String, message: String },
    #[error("server connection failed: {0}")]
    Network(String),
    #[error("invalid server response: {0}")]
    Invalid(String),
    #[error(transparent)]
    Crypto(#[from] crate::Error),
}

pub type Result<T> = std::result::Result<T, ApiError>;

/// A file uploaded for a message: what its payload carries besides the name.
#[derive(Debug, Clone)]
pub struct Uploaded {
    pub id: String,
    pub key: String,
    pub hash: String,
}

/// How this client reaches the server.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// e.g. "https://ostrich-messenger.online", without a trailing slash.
    pub server: String,
    /// Shown in the list of devices: "desktop" or "cli".
    pub client_name: String,
    /// A proxy for every request, such as Tor's "socks5h://127.0.0.1:9050"
    /// (the "h" resolves names through the proxy too).
    pub proxy: Option<String>,
}

impl ClientConfig {
    pub fn new(server: &str, client_name: &str) -> Self {
        Self {
            server: server.trim_end_matches('/').to_owned(),
            client_name: client_name.to_owned(),
            proxy: None,
        }
    }
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    config: ClientConfig,
    token: Option<String>,
}

/// The logged-in user as the server returns it to its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub next_username_change_at: Option<String>,
    #[serde(default)]
    pub is_developer: bool,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub show_presence: bool,
    #[serde(default)]
    pub read_receipts: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AccountKeys {
    pub public_key: String,
    pub encrypted_private_key: String,
}

#[derive(Debug, Deserialize)]
struct AuthResponse {
    #[serde(default)]
    token: String,
    user: Account,
    #[serde(default)]
    keys: Option<AccountKeys>,
}

/// A code another device scans to log this one in (see [`Client::create_device_link`]).
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceLink {
    pub id: String,
    pub secret: String,
    #[serde(default)]
    pub expires_at: String,
}

/// What the device that shows a login code hears back.
pub enum LinkAnswer {
    Pending,
    Approved(Session),
}

/// One of the account's sessions (devices).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct DeviceSession {
    pub id: String,
    /// "web", "ios", "android", "cli", "desktop", ...
    #[serde(default, deserialize_with = "null_default")]
    pub client: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_used_at: String,
    #[serde(default)]
    pub current: bool,
}

const LOGIN_PREFIX: &str = "ostrich-login:";

/// The text of a login QR code: the link and this device's public key.
pub fn login_qr(link_id: &str, public_key: &str) -> String {
    format!("{LOGIN_PREFIX}{link_id}:{public_key}")
}

/// A login QR code's link id and public key.
pub fn parse_login_qr(text: &str) -> Option<(String, String)> {
    let rest = text.trim().strip_prefix(LOGIN_PREFIX)?;
    let (id, key) = rest.split_once(':')?;
    let id_ok = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    let key_ok = key.len() == 44 && key.ends_with('=') && key[..43].chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/');
    (id_ok && key_ok).then(|| (id.to_owned(), key.to_owned()))
}

/// A session on this device: the token and the account's private key.
pub struct Session {
    pub token: String,
    pub user: Account,
    pub private_key: PrivateKey,
    /// Only right after registering: the new OstrichID (formatted), shown once.
    pub new_ostrich_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastMessage {
    pub id: String,
    pub sender_id: String,
    #[serde(default)]
    pub sender_username: String,
    #[serde(default)]
    pub kind: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub user_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub username: String,
    #[serde(default)]
    pub is_developer: bool,
    /// The other member's public key; "" until they set up encryption.
    #[serde(default, deserialize_with = "null_default")]
    pub public_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub signing_key: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub blocked_by_me: bool,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub last_message: Option<LastMessage>,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub peer_last_read_at: Option<String>,
    #[serde(default)]
    pub pinned_message: Option<LastMessage>,
    // Groups.
    #[serde(default, deserialize_with = "null_default")]
    pub encrypted_info: String,
    #[serde(default)]
    pub key_epoch: u32,
    #[serde(default)]
    pub rotation_needed: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub role: String,
    #[serde(default)]
    pub member_count: u32,
    #[serde(default)]
    pub unread_mentions: u32,
    #[serde(default)]
    pub join_requests: u32,
    /// The other member's (or the group's) profile picture, if any.
    #[serde(default)]
    pub avatar_id: Option<String>,
    // Anonymous rooms: their number ("room_03"), their key (kept by the
    // server, so not end-to-end), and the persona the user is there: its id
    // and name (its messages are the user's).
    #[serde(default)]
    pub room_number: Option<u32>,
    #[serde(default, deserialize_with = "null_default")]
    pub room_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub self_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub self_username: String,
}

impl Chat {
    /// Messages here use a shared key: a group's, or a room's.
    pub fn keyed(&self) -> bool {
        self.kind == "group" || self.kind == "room"
    }

    /// Who the user is here: their persona in a room, themselves elsewhere.
    pub fn own_id<'a>(&'a self, user_id: &'a str) -> &'a str {
        if self.kind == "room" && !self.self_id.is_empty() {
            &self.self_id
        } else {
            user_id
        }
    }

    /// "room_03", as the server names it.
    pub fn room_name(&self) -> String {
        format!("room_{:02}", self.room_number.unwrap_or(0))
    }
}

pub(crate) fn null_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> std::result::Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// The reactions the apps offer, in their order.
pub const REACTIONS: [&str; 8] = ["👍", "❤️", "😂", "😮", "😢", "🔥", "🙏", "👎"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyPreview {
    pub id: String,
    pub sender_id: String,
    #[serde(default)]
    pub sender_username: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub chat_id: String,
    pub sender_id: String,
    #[serde(default)]
    pub sender_username: String,
    /// "system": written by the server about a group (content plain JSON).
    #[serde(default)]
    pub kind: String,
    pub content: String,
    pub created_at: String,
    #[serde(default)]
    pub reply_to: Option<ReplyPreview>,
    #[serde(default)]
    pub edited_at: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub reactions: Vec<Reaction>,
    #[serde(default, deserialize_with = "null_default")]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub deliver_at: Option<String>,
    #[serde(default)]
    pub sent_after_days: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessagesPage {
    pub messages: Vec<Message>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub last_read_at: Option<String>,
    #[serde(default)]
    pub peer_last_read_at: Option<String>,
}

/// A message to send. `id` is chosen here: the encryption is bound to it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct NewMessage {
    pub id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// A sealed letter sent as a surprise (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deliver_at: Option<String>,
}

pub(crate) fn path_escape(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

impl Client {
    pub fn new(config: ClientConfig) -> Result<Self> {
        let mut builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("Ostrich/", env!("CARGO_PKG_VERSION")));
        if let Some(proxy) = &config.proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| ApiError::Network(e.to_string()))?);
        }
        let http = builder.build().map_err(|e| ApiError::Network(e.to_string()))?;
        Ok(Self { http, config, token: None })
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    pub fn with_token(mut self, token: &str) -> Self {
        self.token = Some(token.to_owned());
        self
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub(crate) async fn request<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>) -> Result<T> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.config.server))
            .header("X-Ostrich-Client", &self.config.client_name);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = req.send().await.map_err(|e| ApiError::Network(e.to_string()))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| ApiError::Network(e.to_string()))?;
        if bytes.len() > MAX_RESPONSE {
            return Err(ApiError::Invalid("the response is too large".into()));
        }
        if status == StatusCode::UNAUTHORIZED && self.token.is_some() {
            return Err(ApiError::SessionExpired);
        }
        if !status.is_success() {
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let text = |k: &str| parsed.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            let message = Some(text("message")).filter(|m| !m.is_empty()).unwrap_or_else(|| text("error"));
            return Err(ApiError::Server {
                status: status.as_u16(),
                code: text("code"),
                message: if message.is_empty() {
                    format!("request failed: HTTP {}", status.as_u16())
                } else {
                    message
                },
            });
        }
        let bytes = if bytes.is_empty() { &b"null"[..] } else { &bytes[..] };
        serde_json::from_slice(bytes).map_err(|e| ApiError::Invalid(e.to_string()))
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(Method::GET, path, None).await
    }

    pub(crate) async fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        self.request(Method::POST, path, Some(&body)).await
    }

    // --- accounts ---

    /// Creates an account. Its OstrichID is made here and never sent: only
    /// what it derives. The session carries it to show once.
    pub async fn register(&self, username: &str, password: &str) -> Result<Session> {
        let id = crypto::generate_ostrich_id();
        let derived = crypto::derive_from_ostrich_id(&id);
        let (material, private_key) = crypto::create_account_keys(&derived);
        let res: AuthResponse = self
            .post(
                "/api/auth/register",
                json!({ "username": username, "password": password, "keys": material }),
            )
            .await?;
        if res.token.is_empty() {
            return Err(ApiError::Invalid("no session token".into()));
        }
        Ok(Session {
            token: res.token,
            user: res.user,
            private_key,
            new_ostrich_id: Some(crypto::format_ostrich_id(&id)),
        })
    }

    /// Logs in with username, password and OstrichID. Accounts from before
    /// end-to-end encryption are set up on the way.
    pub async fn login(&self, username: &str, password: &str, ostrich_id: &str) -> Result<Session> {
        let id = crypto::normalize_ostrich_id(ostrich_id).ok_or(ApiError::Crypto(crate::Error::Invalid(
            "an OstrichID has 20 letters and digits, like XXXX-XXXX-XXXX-XXXX-XXXX",
        )))?;
        let derived = crypto::derive_from_ostrich_id(&id);
        let mut body = json!({ "username": username, "password": password, "auth_key": derived.auth_key });
        let res: AuthResponse = match self.post("/api/auth/login", body.clone()).await {
            Err(ApiError::Server { code, .. }) if code == "upgrade_required" => {
                let (material, _) = crypto::create_account_keys(&derived);
                body["ostrich_id"] = json!(id);
                body["keys"] = serde_json::to_value::<KeyMaterial>(material).expect("key material serializes");
                self.post("/api/auth/login", body).await?
            }
            other => other?,
        };
        if res.token.is_empty() {
            return Err(ApiError::Invalid("no session token".into()));
        }
        let keys = res
            .keys
            .ok_or_else(|| ApiError::Invalid("the server did not return the account keys".into()))?;
        let private_key = crypto::open_private_key(&derived, &keys.encrypted_private_key)
            .map_err(|_| ApiError::Crypto(crate::Error::Invalid("Invalid username, password or OstrichID")))?;
        Ok(Session {
            token: res.token,
            user: res.user,
            private_key,
            new_ostrich_id: None,
        })
    }

    /// A new login code for this device (no account yet): shown as
    /// [`login_qr`] with the public key of [`crypto::new_link_keys`].
    pub async fn create_device_link(&self) -> Result<DeviceLink> {
        self.post("/api/device-links", json!({})).await
    }

    /// Asks whether a device of the account has approved the code; once it
    /// has, the session and the account's key, opened with `link_private`
    /// and checked against the account's public key.
    pub async fn device_link_session(&self, link: &DeviceLink, link_private: &[u8; 32]) -> Result<LinkAnswer> {
        #[derive(Deserialize)]
        struct R {
            status: String,
            #[serde(default)]
            token: String,
            #[serde(default)]
            user: Option<Account>,
            #[serde(default)]
            keys: Option<AccountKeys>,
            #[serde(default)]
            sealed_key: String,
            #[serde(default)]
            sealer_public_key: String,
        }
        let path = format!("/api/device-links/{}/session", path_escape(&link.id));
        let r: R = self.post(&path, json!({ "secret": link.secret })).await?;
        if r.status != "approved" {
            return Ok(LinkAnswer::Pending);
        }
        let (Some(user), Some(keys)) = (r.user, r.keys) else {
            return Err(ApiError::Invalid("the server did not return the account".into()));
        };
        let private_key = crypto::open_link_seal(link_private, &r.sealer_public_key, &r.sealed_key, &link.id)?;
        if crypto::public_key_of(&private_key) != keys.public_key {
            return Err(ApiError::Crypto(crate::Error::Invalid(
                "The device that scanned the code sent a wrong key",
            )));
        }
        if r.token.is_empty() {
            return Err(ApiError::Invalid("no session token".into()));
        }
        Ok(LinkAnswer::Approved(Session {
            token: r.token,
            user,
            private_key,
            new_ostrich_id: None,
        }))
    }

    /// What kind of device shows the code, for the one approving it.
    pub async fn device_link_client(&self, link_id: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct R {
            #[serde(default, deserialize_with = "null_default")]
            client: String,
        }
        let r: R = self.get(&format!("/api/device-links/{}", path_escape(link_id))).await?;
        Ok(r.client)
    }

    /// Logs the device that shows the code in: the account's key goes to
    /// it, sealed for its key alone.
    pub async fn approve_device_link(&self, link_id: &str, link_public: &str, account_private: &[u8; 32]) -> Result<()> {
        let (sealed, public) = crypto::seal_for_link(account_private, link_public, link_id)?;
        self.post::<Value>(
            &format!("/api/device-links/{}/approve", path_escape(link_id)),
            json!({ "sealed_key": sealed, "public_key": public }),
        )
        .await
        .map(drop)
    }

    /// The account's sessions, this one marked current.
    pub async fn sessions(&self) -> Result<Vec<DeviceSession>> {
        #[derive(Deserialize)]
        struct R {
            sessions: Vec<DeviceSession>,
        }
        Ok(self.get::<R>("/api/auth/sessions").await?.sessions)
    }

    /// Logs another of the account's devices out.
    pub async fn end_session(&self, session_id: &str) -> Result<()> {
        self.request::<Value>(Method::DELETE, &format!("/api/auth/sessions/{}", path_escape(session_id)), None)
            .await
            .map(drop)
    }

    pub async fn me(&self) -> Result<Account> {
        #[derive(Deserialize)]
        struct R {
            user: Account,
        }
        Ok(self.get::<R>("/api/auth/me").await?.user)
    }

    /// Other devices are logged out.
    pub async fn change_password(&self, current: &str, new: &str) -> Result<()> {
        self.post::<Value>("/api/auth/password", json!({ "current_password": current, "new_password": new }))
            .await
            .map(drop)
    }

    /// Allowed right after registration, then once per 28 days.
    pub async fn change_username(&self, username: &str, password: &str) -> Result<Account> {
        #[derive(Deserialize)]
        struct R {
            user: Account,
        }
        let r: R = self
            .post("/api/auth/username", json!({ "username": username, "password": password }))
            .await?;
        Ok(r.user)
    }

    /// Deletes the account for good: needs the password and the OstrichID
    /// (normalized, see `crypto::normalize_ostrich_id`).
    pub async fn delete_account(&self, password: &str, ostrich_id: &str) -> Result<()> {
        let auth_key = crate::crypto::derive_from_ostrich_id(ostrich_id).auth_key;
        self.post::<Value>("/api/auth/delete-account", json!({ "password": password, "auth_key": auth_key }))
            .await
            .map(drop)
    }

    pub async fn logout(&self) -> Result<()> {
        self.request::<Value>(Method::POST, "/api/auth/logout", None).await.map(drop)
    }

    pub async fn logout_all(&self) -> Result<()> {
        self.post::<Value>("/api/auth/logout-all", json!({})).await.map(drop)
    }

    /// Sets the account's signing key (made from its private key) on the
    /// server, for contacts' safety codes and signed groups.
    pub async fn set_signing_key(&self, private: &[u8; 32]) -> Result<()> {
        let body = json!({ "signing_key": crypto::signing_key_of(private) });
        self.request::<Value>(Method::PUT, "/api/auth/signing-key", Some(&body))
            .await
            .map(drop)
    }

    /// Whether others see the user online and last seen, and whether read
    /// receipts are exchanged.
    pub async fn set_privacy(&self, show_presence: bool, read_receipts: bool) -> Result<()> {
        let body = json!({ "show_presence": show_presence, "read_receipts": read_receipts });
        self.request::<Value>(Method::PUT, "/api/auth/privacy", Some(&body)).await.map(drop)
    }

    // --- chats and messages ---

    pub async fn chats(&self) -> Result<Vec<Chat>> {
        #[derive(Deserialize)]
        struct R {
            chats: Vec<Chat>,
        }
        Ok(self.get::<R>("/api/chats").await?.chats)
    }

    /// Opens (or returns the existing) direct chat with this username.
    pub async fn create_chat(&self, username: &str) -> Result<Value> {
        self.post("/api/chats", json!({ "username": username })).await
    }

    /// Pins the chat to the top of the list or mutes it, for this account
    /// only; `None` leaves a setting as it is.
    pub async fn set_chat_settings(&self, chat_id: &str, pinned: Option<bool>, muted: Option<bool>) -> Result<()> {
        let mut body = serde_json::Map::new();
        if let Some(pinned) = pinned {
            body.insert("pinned".into(), json!(pinned));
        }
        if let Some(muted) = muted {
            body.insert("muted".into(), json!(muted));
        }
        let path = format!("/api/chats/{}/settings", path_escape(chat_id));
        self.request::<Value>(Method::PUT, &path, Some(&Value::Object(body)))
            .await
            .map(drop)
    }

    /// Deletes a chat for both members (`everyone`), or clears its history
    /// for this account only.
    pub async fn delete_chat(&self, chat_id: &str, everyone: bool) -> Result<()> {
        let scope = if everyone { "everyone" } else { "me" };
        let path = format!("/api/chats/{}?for={scope}", path_escape(chat_id));
        self.request::<Value>(Method::DELETE, &path, None).await.map(drop)
    }

    /// Blocks a user (they can no longer write to this account), or
    /// unblocks them.
    pub async fn set_blocked(&self, user_id: &str, blocked: bool) -> Result<()> {
        let method = if blocked { Method::PUT } else { Method::DELETE };
        let path = format!("/api/users/{}/block", path_escape(user_id));
        self.request::<Value>(method, &path, None).await.map(drop)
    }

    /// The account's Saved messages chat (made the first time); its id.
    pub async fn open_saved_chat(&self) -> Result<String> {
        let v: Value = self.post("/api/chats/saved", json!({})).await?;
        v.pointer("/chat/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Invalid("no chat id".into()))
    }

    /// The newest messages of a chat, or those before `before`.
    pub async fn messages(&self, chat_id: &str, before: Option<&str>) -> Result<MessagesPage> {
        let mut path = format!("/api/chats/{}/messages", path_escape(chat_id));
        if let Some(before) = before {
            path.push_str(&format!("?before={}", path_escape(before)));
        }
        self.get(&path).await
    }

    pub async fn send_message(&self, chat_id: &str, message: &NewMessage) -> Result<Message> {
        #[derive(Deserialize)]
        struct R {
            message: Message,
        }
        let body = serde_json::to_value(message).expect("message serializes");
        Ok(self
            .post::<R>(&format!("/api/chats/{}/messages", path_escape(chat_id)), body)
            .await?
            .message)
    }

    pub async fn edit_message(&self, chat_id: &str, message_id: &str, content: &str) -> Result<Message> {
        #[derive(Deserialize)]
        struct R {
            message: Message,
        }
        let path = format!("/api/chats/{}/messages/{}", path_escape(chat_id), path_escape(message_id));
        Ok(self
            .request::<R>(Method::PATCH, &path, Some(&json!({ "content": content })))
            .await?
            .message)
    }

    /// "What the server sees": the rows the server keeps of a chat, as it
    /// sends them.
    pub async fn chat_server_view(&self, chat_id: &str) -> Result<Value> {
        self.get(&format!("/api/chats/{}/server-view", path_escape(chat_id))).await
    }

    /// The same of one message (its ciphertext, files, reactions, mentions).
    pub async fn message_server_view(&self, chat_id: &str, message_id: &str) -> Result<Value> {
        self.get(&format!(
            "/api/chats/{}/messages/{}/server-view",
            path_escape(chat_id),
            path_escape(message_id)
        ))
        .await
    }

    pub async fn delete_message(&self, chat_id: &str, message_id: &str) -> Result<()> {
        let path = format!("/api/chats/{}/messages/{}", path_escape(chat_id), path_escape(message_id));
        self.request::<Value>(Method::DELETE, &path, None).await.map(drop)
    }

    /// Sets this account's reaction to a message (None removes it): the
    /// message's reactions after the change.
    pub async fn set_reaction(&self, chat_id: &str, message_id: &str, emoji: Option<&str>) -> Result<Vec<Reaction>> {
        #[derive(Deserialize)]
        struct R {
            #[serde(default, deserialize_with = "null_default")]
            reactions: Vec<Reaction>,
        }
        let path = format!("/api/chats/{}/messages/{}/reaction", path_escape(chat_id), path_escape(message_id));
        let r: R = self.request(Method::PUT, &path, Some(&json!({ "emoji": emoji }))).await?;
        Ok(r.reactions)
    }

    /// Pins a message at the top of the chat for its members (`None` unpins);
    /// the pinned message, as the chat list gives it.
    pub async fn set_pinned_message(&self, chat_id: &str, message_id: Option<&str>) -> Result<Option<LastMessage>> {
        #[derive(Deserialize)]
        struct R {
            #[serde(default)]
            message: Option<LastMessage>,
        }
        let path = format!("/api/chats/{}/pinned-message", path_escape(chat_id));
        let r: R = self.request(Method::PUT, &path, Some(&json!({ "message_id": message_id }))).await?;
        Ok(r.message)
    }

    /// Marks the chat read up to and including the message.
    pub async fn mark_read(&self, chat_id: &str, message_id: &str) -> Result<()> {
        self.post::<Value>(
            &format!("/api/chats/{}/read", path_escape(chat_id)),
            json!({ "message_id": message_id }),
        )
        .await
        .map(drop)
    }

    /// The signature of a drand quicknet round, once it is published (the
    /// server refuses rounds that have not come): hex, for opening a sealed
    /// letter.
    pub async fn drand_signature(&self, round: u64) -> Result<String> {
        #[derive(Deserialize)]
        struct Beacon {
            round: u64,
            signature: String,
        }
        let beacon: Beacon = self.get(&format!("/api/drand/rounds/{round}")).await?;
        if beacon.round != round {
            return Err(ApiError::Invalid("the server sent another round".into()));
        }
        Ok(beacon.signature)
    }

    // --- synced settings ---

    /// The account's synced settings, decrypted, with the server's version
    /// of them (when they were saved); `None` if none were saved.
    pub async fn synced_settings(&self, private: &[u8; 32], user_id: &str) -> Result<Option<SyncedSettings>> {
        let res: Value = self.get("/api/settings").await?;
        let Some(data) = res.pointer("/settings/data").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok(Some(SyncedSettings {
            plain: crypto::decrypt_settings(data, private, user_id)?,
            version: version_of(&res["settings"]["updated_at"]),
        }))
    }

    /// Saves the synced settings, encrypted for the account's devices only;
    /// returns their new version.
    pub async fn save_synced_settings(&self, plain: &str, private: &[u8; 32], user_id: &str) -> Result<String> {
        let body = json!({ "data": crypto::encrypt_settings(plain, private, user_id) });
        let res: Value = self.request(Method::PUT, "/api/settings", Some(&body)).await?;
        Ok(version_of(&res["updated_at"]))
    }

    // --- files ---

    fn attachment_request(&self, method: Method, id: &str) -> reqwest::RequestBuilder {
        let mut req = self
            .http
            .request(method, format!("{}/api/attachments/{}", self.config.server, path_escape(id)))
            .timeout(ATTACHMENT_TIMEOUT)
            .header("X-Ostrich-Client", &self.config.client_name);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        req
    }

    async fn attachment_response(resp: reqwest::Response) -> Result<Vec<u8>> {
        let status = resp.status();
        let body = resp.bytes().await.map_err(|e| ApiError::Network(e.to_string()))?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(ApiError::SessionExpired);
        }
        if !status.is_success() {
            let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let message = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("the file could not be transferred")
                .to_owned();
            return Err(ApiError::Server {
                status: status.as_u16(),
                code: String::new(),
                message,
            });
        }
        Ok(body.to_vec())
    }

    /// Encrypts and uploads a file under a new id.
    pub async fn upload_attachment(&self, data: &[u8]) -> Result<Uploaded> {
        let id = crypto::new_message_id();
        let (key, sealed) = crypto::encrypt_attachment(data);
        let hash = crypto::attachment_hash(&sealed);
        let resp = self
            .attachment_request(Method::PUT, &id)
            .header("Content-Type", "application/octet-stream")
            // The server refuses a file that arrives otherwise (older servers ignore it).
            .header("X-Content-SHA256", &hash)
            .body(sealed)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        match Self::attachment_response(resp).await {
            // Uploaded before, the answer got lost.
            Err(ApiError::Server { status: 409, .. }) | Ok(_) => Ok(Uploaded { id, key, hash }),
            Err(e) => Err(e),
        }
    }

    /// A profile picture (a square WebP; anyone may fetch it by its id).
    pub async fn avatar(&self, avatar_id: &str) -> Result<Vec<u8>> {
        let resp = self
            .http
            .get(format!("{}/api/avatars/{}", self.config.server, path_escape(avatar_id)))
            .timeout(ATTACHMENT_TIMEOUT)
            .header("X-Ostrich-Client", &self.config.client_name)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        Self::attachment_response(resp).await
    }

    /// Sets the account's profile picture (JPEG, PNG or WebP; the server
    /// makes it a square WebP without metadata).
    pub async fn set_avatar(&self, image: &[u8], mime: &str) -> Result<Account> {
        #[derive(Deserialize)]
        struct R {
            user: Account,
        }
        let mut req = self
            .http
            .put(format!("{}/api/users/me/avatar", self.config.server))
            .timeout(ATTACHMENT_TIMEOUT)
            .header("X-Ostrich-Client", &self.config.client_name)
            .header("Content-Type", mime)
            .body(image.to_vec());
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|e| ApiError::Network(e.to_string()))?;
        let body = Self::attachment_response(resp).await?;
        Ok(serde_json::from_slice::<R>(&body)
            .map_err(|e| ApiError::Network(e.to_string()))?
            .user)
    }

    pub async fn remove_avatar(&self) -> Result<Account> {
        #[derive(Deserialize)]
        struct R {
            user: Account,
        }
        Ok(self.request::<R>(Method::DELETE, "/api/users/me/avatar", None).await?.user)
    }

    /// Copies a file this account can read under a new id (forwarding): same
    /// key and hash.
    pub async fn copy_attachment(&self, id: &str) -> Result<String> {
        let new_id = crypto::new_message_id();
        let path = format!("/api/attachments/{}/copy", path_escape(id));
        self.post::<Value>(&path, json!({ "id": new_id })).await?;
        Ok(new_id)
    }

    /// Downloads a file of a message, checks it against the message's hash
    /// (empty for older messages) and decrypts it.
    pub async fn download_attachment(&self, id: &str, key: &str, hash: &str) -> Result<Vec<u8>> {
        let sealed = self.download_sealed(id).await?;
        Ok(crypto::open_attachment(&sealed, key, hash)?)
    }

    /// Through a short-lived link that carries no user id, where the server
    /// gives one; otherwise, or when the link fails, with the session.
    async fn download_sealed(&self, id: &str) -> Result<Vec<u8>> {
        let path = format!("/api/attachments/{}/link", path_escape(id));
        match self.get::<Value>(&path).await {
            Ok(link) => {
                if let Some(url) = link.get("url").and_then(Value::as_str).filter(|u| u.starts_with("/api/blobs/")) {
                    let sent = self
                        .http
                        .get(format!("{}{url}", self.config.server))
                        .timeout(ATTACHMENT_TIMEOUT)
                        .header("X-Ostrich-Client", &self.config.client_name)
                        .send()
                        .await;
                    if let Ok(resp) = sent
                        && let Ok(bytes) = Self::attachment_response(resp).await
                    {
                        return Ok(bytes);
                    }
                }
            }
            Err(e @ ApiError::SessionExpired) => return Err(e),
            Err(ApiError::Server { status: 404, message, .. }) if message == "Attachment not found" => {
                return Err(ApiError::Server {
                    status: 404,
                    code: String::new(),
                    message,
                });
            }
            // An older server has no links.
            Err(_) => {}
        }
        let resp = self
            .attachment_request(Method::GET, id)
            .send()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))?;
        Self::attachment_response(resp).await
    }

    /// The websocket address of this server.
    pub fn websocket_url(&self) -> Result<String> {
        let mut u = url::Url::parse(&self.config.server).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let scheme = match u.scheme() {
            "https" => "wss",
            "http" => "ws",
            other => return Err(ApiError::Invalid(format!("invalid server URL scheme: {other}"))),
        };
        u.set_scheme(scheme).map_err(|_| ApiError::Invalid("bad scheme".into()))?;
        let path = format!("{}/ws", u.path().trim_end_matches('/'));
        u.set_path(&path);
        Ok(u.to_string())
    }
}

/// The account's synced settings and the server's version of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedSettings {
    pub plain: String,
    pub version: String,
}

/// A version as the server sends it (a time, as text or a number).
pub(crate) fn version_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod default_server_tests {
    /// The default addresses are the ones the other apps use: a build with
    /// no OSTRICH_SERVER must talk to the API, not to the web app.
    #[test]
    fn same_addresses_as_the_other_apps() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../..");
        let config = std::fs::read_to_string(format!("{root}/apps/mobile-web/src/api/config.ts")).unwrap();
        assert!(
            config.contains(&format!("\"{}\"", super::DEFAULT_SERVER)),
            "apps/mobile-web/src/api/config.ts has another default API address"
        );
        let cli = std::fs::read_to_string(format!("{root}/apps/cli/api.go")).unwrap();
        assert!(
            cli.contains(&format!("\"{}\"", super::DEFAULT_SERVER)),
            "the Go CLI has another default server"
        );
        assert_ne!(super::DEFAULT_SERVER, super::DEFAULT_WEB);
    }
}
