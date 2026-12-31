//! The session's websocket, the same protocol as
//! `apps/mobile-web/src/api/realtime.ts` and `apps/cli/websocket.go`: the
//! server greets with "connected", the client joins the open chat, and events
//! about messages, presence and the chats list come in as JSON. While it is
//! open the user is shown as online to their contacts.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message as WsMessage};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::api::{ApiError, Client, Message, Reaction, Result};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The server pings every 30 seconds; without a ping (or any other message)
/// for this long the connection is dead and must be opened again.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const READ_LIMIT: usize = 1 << 20;

/// What the server tells the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Joined {
        chat_id: String,
    },
    Message {
        chat_id: String,
        message: Box<Message>,
    },
    MessageUpdated {
        chat_id: String,
        message: Box<Message>,
    },
    MessageDeleted {
        chat_id: String,
        message_id: String,
    },
    Reactions {
        chat_id: String,
        message_id: String,
        reactions: Vec<Reaction>,
    },
    Typing {
        chat_id: String,
        user_id: String,
    },
    Read {
        chat_id: String,
        user_id: String,
        last_read_at: Option<String>,
    },
    Presence {
        user_id: String,
        online: bool,
        last_seen_at: Option<String>,
    },
    /// The message pinned at the top of the chat changed (`None`: unpinned).
    PinnedMessage {
        chat_id: String,
        message: Option<crate::api::LastMessage>,
    },
    ChatsChanged,
    ChatDeleted {
        chat_id: String,
    },
    /// Another device saved the synced settings: their new version.
    SettingsChanged {
        version: String,
    },
    /// "If I disappear" changed on another device, or a warning was sent.
    Disappear,
    /// Recovery through friends changed: the account's guardians or
    /// requests, or a friend's request to help.
    Recovery,
    /// A contact's username or profile picture changed.
    Profile {
        user_id: String,
        username: String,
        avatar_id: Option<String>,
    },
    /// "call_incoming", the call signals and the events this client does not
    /// know yet: the raw JSON, so nothing is lost.
    Other {
        kind: String,
        raw: Value,
    },
    Error {
        error: String,
    },
    /// About a call (calls.rs).
    Call(crate::calls::CallEvent),
}

#[derive(Deserialize)]
struct Raw {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "chatId", default)]
    chat_id: String,
    /// A message, or the pinned message's summary: read by the event's kind.
    #[serde(default)]
    message: Option<Value>,
    #[serde(rename = "messageId", default)]
    message_id: String,
    #[serde(default)]
    reactions: Vec<Reaction>,
    #[serde(rename = "userId", default)]
    user_id: String,
    #[serde(default)]
    online: bool,
    #[serde(rename = "lastSeenAt", default)]
    last_seen_at: Option<String>,
    #[serde(rename = "lastReadAt", default)]
    last_read_at: Option<String>,
    #[serde(default)]
    error: String,
    #[serde(default)]
    username: String,
    #[serde(rename = "avatarId", default)]
    avatar_id: Option<String>,
}

/// Reads one event; `None` for text that is not an event.
pub fn parse_event(text: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(text).ok()?;
    if let Some(call) = crate::calls::CallEvent::read(&value) {
        return Some(Event::Call(call));
    }
    let raw: Raw = serde_json::from_value(value.clone()).ok()?;
    Some(match raw.kind.as_str() {
        "joined" => Event::Joined { chat_id: raw.chat_id },
        "message" | "message_updated" => {
            let Some(message) = raw.message.and_then(|m| serde_json::from_value::<Message>(m).ok()) else {
                return Some(Event::Other {
                    kind: raw.kind,
                    raw: value,
                });
            };
            let chat_id = if raw.chat_id.is_empty() {
                message.chat_id.clone()
            } else {
                raw.chat_id
            };
            if raw.kind == "message" {
                Event::Message {
                    chat_id,
                    message: Box::new(message),
                }
            } else {
                Event::MessageUpdated {
                    chat_id,
                    message: Box::new(message),
                }
            }
        }
        "message_deleted" => Event::MessageDeleted {
            chat_id: raw.chat_id,
            message_id: raw.message_id,
        },
        "reactions" => Event::Reactions {
            chat_id: raw.chat_id,
            message_id: raw.message_id,
            reactions: raw.reactions,
        },
        "typing" => Event::Typing {
            chat_id: raw.chat_id,
            user_id: raw.user_id,
        },
        "read" => Event::Read {
            chat_id: raw.chat_id,
            user_id: raw.user_id,
            last_read_at: raw.last_read_at,
        },
        "presence" => Event::Presence {
            user_id: raw.user_id,
            online: raw.online,
            last_seen_at: raw.last_seen_at,
        },
        "pinned_message" => Event::PinnedMessage {
            chat_id: raw.chat_id,
            message: raw.message.and_then(|m| serde_json::from_value(m).ok()),
        },
        "chats_changed" => Event::ChatsChanged,
        "chat_deleted" => Event::ChatDeleted { chat_id: raw.chat_id },
        "settings_changed" => Event::SettingsChanged {
            version: crate::api::version_of(&value["updatedAt"]),
        },
        "disappear" => Event::Disappear,
        "recovery" => Event::Recovery,
        "profile" => Event::Profile {
            user_id: raw.user_id,
            username: raw.username,
            avatar_id: raw.avatar_id,
        },
        "error" => Event::Error { error: raw.error },
        _ => Event::Other {
            kind: raw.kind,
            raw: value,
        },
    })
}

/// A connection to the server: straight, or through Tor's SOCKS port.
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub struct Connection {
    ws: WebSocketStream<MaybeTlsStream<Box<dyn Io>>>,
    /// The server's clock minus this device's, in ms, from its greeting:
    /// what both sides of a call compare must not depend on their clocks.
    server_offset_ms: i64,
}

/// A TCP connection to HOST:PORT: straight, or through the SOCKS proxy (Tor
/// in Tor mode), which is given the name to look up, never an address
/// looked up here.
async fn connect_stream(proxy: Option<&str>, host: &str, port: u16) -> Result<Box<dyn Io>> {
    let failed = |e: &dyn std::fmt::Display| ApiError::Network(format!("websocket connection failed: {e}"));
    match proxy {
        Some(proxy) => {
            let (proxy_host, proxy_port) =
                crate::tor::socks_address(proxy).ok_or_else(|| ApiError::Invalid(format!("not a SOCKS proxy: {proxy}")))?;
            let socks = TcpStream::connect((proxy_host.as_str(), proxy_port))
                .await
                .map_err(|e| ApiError::Network(format!("Tor is not running ({proxy_host}:{proxy_port}: {e})")))?;
            let _ = socks.set_nodelay(true);
            let stream = tokio_socks::tcp::Socks5Stream::connect_with_socket(socks, (host, port))
                .await
                .map_err(|e| failed(&e))?;
            Ok(Box::new(stream))
        }
        None => {
            let stream = TcpStream::connect((host, port)).await.map_err(|e| failed(&e))?;
            let _ = stream.set_nodelay(true);
            Ok(Box::new(stream))
        }
    }
}

impl Connection {
    /// Opens the session's websocket and waits for the server's greeting.
    /// The token goes in a header, not the URL, so it stays out of proxy logs.
    pub async fn open(client: &Client) -> Result<Self> {
        let token = client.token().ok_or(ApiError::SessionExpired)?;
        let mut request = client
            .websocket_url()?
            .into_client_request()
            .map_err(|e| ApiError::Invalid(e.to_string()))?;
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {token}").parse().map_err(|_| ApiError::SessionExpired)?,
        );
        request.headers_mut().insert(
            "X-Ostrich-Client",
            client
                .config()
                .client_name
                .parse()
                .map_err(|_| ApiError::Invalid("client name".into()))?,
        );
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(READ_LIMIT))
            .max_frame_size(Some(READ_LIMIT));

        let (host, port) = {
            let uri = request.uri();
            let host = uri
                .host()
                .ok_or_else(|| ApiError::Invalid("the server's address has no host".into()))?;
            let tls = uri.scheme_str() == Some("wss");
            let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
            (host, uri.port_u16().unwrap_or(if tls { 443 } else { 80 }))
        };
        let proxy = client.config().proxy.clone();
        let (ws, _) = tokio::time::timeout(HANDSHAKE_TIMEOUT, async move {
            let stream = connect_stream(proxy.as_deref(), &host, port).await?;
            tokio_tungstenite::client_async_tls_with_config(request, stream, Some(config), None)
                .await
                .map_err(|e| match e {
                    tungstenite::Error::Http(resp) if resp.status() == 401 => ApiError::SessionExpired,
                    e => ApiError::Network(format!("websocket connection failed: {e}")),
                })
        })
        .await
        .map_err(|_| ApiError::Network("the websocket did not answer".into()))??;
        let mut conn = Self { ws, server_offset_ms: 0 };

        match tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.next_text()).await {
            Ok(Some(text))
                if serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("type").cloned()) == Some(json!("connected")) =>
            {
                let time = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("time").and_then(Value::as_f64));
                if let Some(time) = time {
                    conn.server_offset_ms = time as i64 - now_ms();
                }
                Ok(conn)
            }
            Ok(Some(text)) => Err(ApiError::Invalid(format!("unexpected websocket response: {text}"))),
            _ => Err(ApiError::Network("the websocket closed before its greeting".into())),
        }
    }

    /// The server's clock minus this device's, in ms.
    pub fn server_offset_ms(&self) -> i64 {
        self.server_offset_ms
    }

    async fn next_text(&mut self) -> Option<String> {
        while let Some(frame) = self.ws.next().await {
            match frame.ok()? {
                WsMessage::Text(text) => return Some(text.to_string()),
                WsMessage::Close(_) => return None,
                // Pings are answered by the library.
                _ => {}
            }
        }
        None
    }

    /// The next event; `None` when the connection is closed or went silent
    /// for [`IDLE_TIMEOUT`] (then open a new one).
    pub async fn next_event(&mut self) -> Option<Event> {
        loop {
            let text = tokio::time::timeout(IDLE_TIMEOUT, self.next_text()).await.ok()??;
            if let Some(event) = parse_event(&text) {
                return Some(event);
            }
        }
    }

    pub async fn send(&mut self, value: &Value) -> Result<()> {
        self.ws
            .send(WsMessage::Text(value.to_string().into()))
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// Subscribes to a chat's messages; the server answers "joined", then the
    /// presence of the other members.
    pub async fn join(&mut self, chat_id: &str) -> Result<()> {
        self.send(&json!({ "type": "join", "chatId": chat_id })).await
    }

    pub async fn leave(&mut self, chat_id: &str) -> Result<()> {
        self.send(&json!({ "type": "leave", "chatId": chat_id })).await
    }

    pub async fn typing(&mut self, chat_id: &str) -> Result<()> {
        self.send(&json!({ "type": "typing", "chatId": chat_id })).await
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// This device's clock, in ms since 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
