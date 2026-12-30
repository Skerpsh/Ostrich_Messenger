//! A second account for trying a client by hand against a local server:
//! `cargo run --example peer -- http://localhost:3000 <their username> <text>...`
//! registers a new account, opens a chat with them and sends each text,
//! end-to-end encrypted, then prints what they answer for a minute.

use ostrich_core::api::{Client, ClientConfig, NewMessage};
use ostrich_core::crypto::{self, Decrypted};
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
    let mut ws = Connection::open(&client).await.unwrap();
    ws.join(&chat.id).await.unwrap();
    for text in texts {
        let id = crypto::new_message_id();
        let content = crypto::encrypt_message(text, &id, &me.user.id, &me.private_key, &chat.public_key, &chat.id).unwrap();
        client
            .send_message(
                &chat.id,
                &NewMessage {
                    id,
                    content,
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
