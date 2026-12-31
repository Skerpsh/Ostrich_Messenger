//! A second account for trying a client by hand against a local server:
//! `cargo run --example peer -- http://localhost:3000 <their username> <text>...`
//! registers a new account, opens a chat with them and sends each text,
//! end-to-end encrypted, then prints what they answer for a minute. A text
//! `file:<path>` sends that file instead, `voice:<path>` as a voice message,
//! `link:<url>|<title>|<description>|<picture path>` the address with a
//! preview as the phones make it.

use ostrich_core::api::{Client, ClientConfig, NewMessage};
use ostrich_core::crypto::{self, Decrypted};
use ostrich_core::payload::{self, Attachment, Payload};
use ostrich_core::realtime::{Connection, Event};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [server, peer, texts @ ..] = args.as_slice() else {
        eprintln!("usage: peer <server> <username> <text>...");
        std::process::exit(2);
    };
    let anon = Client::new(ClientConfig::new(server, "cli")).unwrap();
    let name = format!("peer{}", &crypto::new_message_id()[..6]);
    let me = anon.register(&name, "correct horse battery").await.unwrap();
    let client = anon.with_token(&me.token);
    client.set_signing_key(&me.private_key).await.unwrap();
    client.create_chat(peer).await.unwrap();
    let chat = client.chats().await.unwrap().into_iter().find(|c| &c.username == peer).unwrap();
    println!("@{name} → @{peer}");
    // To sign in to this account in another app too.
    if let Some(id) = &me.new_ostrich_id {
        println!("OstrichID {id}");
    }
    let mut ws = Connection::open(&client).await.unwrap();
    ws.join(&chat.id).await.unwrap();
    for text in texts {
        let id = crypto::new_message_id();
        let mut attachments = Vec::new();
        let mut plain = text.clone();
        let voice = text.starts_with("voice:");
        if let Some(spec) = text.strip_prefix("link:") {
            let mut parts = spec.split('|');
            let (url, title, description, picture) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next(),
            );
            let image = match picture {
                Some(path) => {
                    let bytes = std::fs::read(path).unwrap();
                    let up = client.upload_attachment(&bytes).await.unwrap();
                    attachments.push(up.id.clone());
                    Some(Attachment {
                        id: up.id,
                        key: up.key,
                        hash: up.hash,
                        name: "preview.jpg".into(),
                        mime: "image/jpeg".into(),
                        size: bytes.len() as i64,
                        ..Default::default()
                    })
                }
                None => None,
            };
            plain = payload::encode_payload(&Payload {
                text: format!("Look at this: {url}"),
                link: Some(payload::LinkPreview {
                    url: url.into(),
                    title: title.into(),
                    description: description.into(),
                    site: String::new(),
                    image,
                }),
                ..Default::default()
            });
        }
        if let Some(path) = text.strip_prefix("file:").or_else(|| text.strip_prefix("voice:")) {
            let bytes = std::fs::read(path).unwrap();
            let up = client.upload_attachment(&bytes).await.unwrap();
            let name = std::path::Path::new(path).file_name().unwrap().to_string_lossy().into_owned();
            let mime = match name.rsplit('.').next() {
                Some("jpg" | "jpeg") => "image/jpeg",
                Some("png") => "image/png",
                Some("m4a") => "audio/mp4",
                Some("webm") => "audio/webm",
                Some("ogg") => "audio/ogg",
                _ => "application/octet-stream",
            };
            attachments.push(up.id.clone());
            plain = payload::encode_payload(&Payload {
                attachments: vec![Attachment {
                    id: up.id,
                    key: up.key,
                    hash: up.hash,
                    name,
                    mime: mime.into(),
                    size: bytes.len() as i64,
                    duration: voice.then_some(3000),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        let content = crypto::encrypt_message(&plain, &id, &me.user.id, &me.private_key, &chat.public_key, &chat.id).unwrap();
        client
            .send_message(
                &chat.id,
                &NewMessage {
                    id,
                    content,
                    attachments,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    while let Ok(Some(event)) = tokio::time::timeout_at(until, ws.next_event()).await {
        if let Event::Message { message, .. } = event
            && message.sender_id != me.user.id
            && let Decrypted::Ok(text) = crypto::decrypt_message(
                &message.content,
                &message.id,
                &message.sender_id,
                Some(&me.private_key),
                &chat.public_key,
                &chat.id,
            )
        {
            println!("received: {text}");
        }
    }
}
