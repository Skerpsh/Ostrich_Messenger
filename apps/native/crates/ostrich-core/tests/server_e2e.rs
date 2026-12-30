//! Against a running local server (apps/server): set OSTRICH_E2E_SERVER, e.g.
//! `OSTRICH_E2E_SERVER=http://localhost:3000 cargo test --test server_e2e`.
//! Without it the test does nothing.

use ostrich_core::api::{Client, ClientConfig, NewMessage};
use ostrich_core::crypto::{self, Decrypted};
use ostrich_core::payload::{self, Attachment, Payload};
use ostrich_core::realtime::{Connection, Event};

fn server() -> Option<String> {
    std::env::var("OSTRICH_E2E_SERVER").ok().filter(|s| !s.is_empty())
}

fn name(prefix: &str) -> String {
    format!("{prefix}{}", &crypto::new_message_id()[..8])
}

#[tokio::test]
async fn two_accounts_talk_end_to_end() {
    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();

    // Two new accounts; the second logs in again with its OstrichID, as on a
    // new device.
    let alice = anon.register(&name("ann"), "correct horse battery").await.unwrap();
    let bob_new = anon.register(&name("bob"), "correct horse battery").await.unwrap();
    let bob = anon
        .login(
            &bob_new.user.username,
            "correct horse battery",
            bob_new.new_ostrich_id.as_deref().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(*bob.private_key, *bob_new.private_key, "the OstrichID opens the same key");
    assert!(
        anon.login(&bob_new.user.username, "correct horse battery", &crypto::generate_ostrich_id())
            .await
            .is_err()
    );

    let a = anon.clone().with_token(&alice.token);
    let b = anon.clone().with_token(&bob.token);
    a.set_signing_key(&alice.private_key).await.unwrap();
    b.set_signing_key(&bob.private_key).await.unwrap();
    assert_eq!(a.me().await.unwrap().id, alice.user.id);

    // Alice opens a chat with Bob; Bob listens on the websocket.
    a.create_chat(&bob.user.username).await.unwrap();
    let chat = a
        .chats()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.username == bob.user.username)
        .expect("the chat is listed");
    assert_eq!(chat.public_key, crypto::public_key_of(&bob.private_key));

    let mut ws = Connection::open(&b).await.unwrap();
    ws.join(&chat.id).await.unwrap();
    loop {
        if let Some(Event::Joined { chat_id }) = ws.next_event().await {
            assert_eq!(chat_id, chat.id);
            break;
        }
    }

    // A file and a text, encrypted here.
    let file = "Файл 📎".repeat(100).into_bytes();
    let (file_id, file_key) = a.upload_attachment(&file).await.unwrap();
    let body = payload::encode_payload(&Payload {
        text: "Привет, Bob! 🦤".into(),
        attachments: vec![Attachment {
            id: file_id.clone(),
            key: file_key,
            name: "note.txt".into(),
            mime: "text/plain".into(),
            size: file.len() as i64,
            ..Default::default()
        }],
        ..Default::default()
    });
    let id = crypto::new_message_id();
    let content = crypto::encrypt_message(&body, &id, &alice.user.id, &alice.private_key, &chat.public_key, &chat.id).unwrap();
    assert!(!content.contains("Bob"), "the server sees only ciphertext");
    let sent = a
        .send_message(
            &chat.id,
            &NewMessage {
                id: id.clone(),
                content,
                attachments: vec![file_id],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.id, id);

    // Bob gets it live and reads it with his key.
    let message = loop {
        match ws.next_event().await.expect("the websocket stays open") {
            Event::Message { message, .. } => break message,
            _ => continue,
        }
    };
    let bobs_chat = b.chats().await.unwrap().into_iter().find(|c| c.id == chat.id).unwrap();
    let Decrypted::Ok(plain) = crypto::decrypt_message(
        &message.content,
        &message.id,
        &message.sender_id,
        Some(&bob.private_key),
        &bobs_chat.public_key,
        &chat.id,
    ) else {
        panic!("Bob cannot read it");
    };
    let got = payload::decode_payload(&plain);
    assert_eq!(got.text, "Привет, Bob! 🦤");
    assert_eq!(
        b.download_attachment(&got.attachments[0].id, &got.attachments[0].key)
            .await
            .unwrap(),
        file
    );

    // The same from history, then edit, read and delete.
    let page = b.messages(&chat.id, None).await.unwrap();
    assert!(page.messages.iter().any(|m| m.id == id));
    let edited = crypto::encrypt_message("edited", &id, &alice.user.id, &alice.private_key, &chat.public_key, &chat.id).unwrap();
    a.edit_message(&chat.id, &id, &edited).await.unwrap();
    let updated = loop {
        if let Some(Event::MessageUpdated { message, .. }) = ws.next_event().await {
            break message;
        }
    };
    assert_eq!(
        crypto::decrypt_message(
            &updated.content,
            &id,
            &alice.user.id,
            Some(&bob.private_key),
            &bobs_chat.public_key,
            &chat.id
        ),
        Decrypted::Ok("edited".into())
    );
    b.mark_read(&chat.id, &id).await.unwrap();
    a.delete_message(&chat.id, &id).await.unwrap();
    loop {
        if let Some(Event::MessageDeleted { message_id, .. }) = ws.next_event().await {
            assert_eq!(message_id, id);
            break;
        }
    }
    ws.close().await;

    // Synced settings: only this account's devices can read them.
    a.save_synced_settings(r#"{"v":1,"look":{"theme":"dark"}}"#, &alice.private_key, &alice.user.id)
        .await
        .unwrap();
    assert_eq!(
        a.synced_settings(&alice.private_key, &alice.user.id).await.unwrap().as_deref(),
        Some(r#"{"v":1,"look":{"theme":"dark"}}"#)
    );

    // Logged out: the token no longer works.
    b.logout().await.unwrap();
    assert!(matches!(b.chats().await, Err(ostrich_core::api::ApiError::SessionExpired)));
}
