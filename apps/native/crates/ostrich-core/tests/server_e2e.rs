//! Against a running local server (apps/server): set OSTRICH_E2E_SERVER, e.g.
//! `OSTRICH_E2E_SERVER=http://localhost:3000 cargo test --test server_e2e`.
//! Without it the test does nothing.

use ostrich_core::api::{Client, ClientConfig, LinkAnswer, NewMessage};
use ostrich_core::crypto::{self, Decrypted};
use ostrich_core::payload::{self, Attachment, Payload};
use ostrich_core::realtime::{Connection, Event};

fn server() -> Option<String> {
    std::env::var("OSTRICH_E2E_SERVER").ok().filter(|s| !s.is_empty())
}

fn name(prefix: &str) -> String {
    format!("{prefix}{}", &crypto::new_message_id()[..8])
}

/// A new account, waiting out the server's limit on sign-ups from one
/// address (the tests together make more than it lets through a minute).
async fn register(anon: &Client, prefix: &str, password: &str) -> ostrich_core::api::Session {
    for _ in 0..3 {
        match anon.register(&name(prefix), password).await {
            Err(ostrich_core::api::ApiError::Server { status: 429, .. }) => {
                tokio::time::sleep(std::time::Duration::from_secs(61)).await;
            }
            other => return other.unwrap(),
        }
    }
    panic!("signing up was refused too often");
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
    let alice = register(&anon, "ann", "correct horse battery").await;
    let bob_new = register(&anon, "bob", "correct horse battery").await;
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

    // A new device logs in with a QR code that Alice's device approves.
    let (link_private, link_public) = crypto::new_link_keys();
    let link = anon.create_device_link().await.unwrap();
    let qr = ostrich_core::api::login_qr(&link.id, &link_public);
    assert_eq!(ostrich_core::api::parse_login_qr(&qr), Some((link.id.clone(), link_public.clone())));
    assert!(matches!(
        anon.device_link_session(&link, &link_private).await.unwrap(),
        LinkAnswer::Pending
    ));
    assert_eq!(a.device_link_client(&link.id).await.unwrap(), "desktop");
    a.approve_device_link(&link.id, &link_public, &alice.private_key).await.unwrap();
    let LinkAnswer::Approved(linked) = anon.device_link_session(&link, &link_private).await.unwrap() else {
        panic!("approved");
    };
    assert_eq!(*linked.private_key, *alice.private_key);
    assert_eq!(linked.user.id, alice.user.id);
    // Alice sees it among her devices and logs it out.
    let l = anon.clone().with_token(&linked.token);
    let sessions = a.sessions().await.unwrap();
    assert_eq!(sessions.iter().filter(|s| s.current).count(), 1);
    let other = sessions.iter().find(|s| !s.current && s.client == "desktop").expect("listed");
    assert!(l.me().await.is_ok());
    let theirs = l.sessions().await.unwrap().into_iter().find(|s| s.current).unwrap();
    assert!(sessions.iter().any(|s| s.id == theirs.id) && !other.id.is_empty());
    a.end_session(&theirs.id).await.unwrap();
    assert!(matches!(l.me().await, Err(ostrich_core::api::ApiError::SessionExpired)));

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
    let up = a.upload_attachment(&file).await.unwrap();
    let body = payload::encode_payload(&Payload {
        text: "Привет, Bob! 🦤".into(),
        attachments: vec![Attachment {
            id: up.id.clone(),
            key: up.key.clone(),
            hash: up.hash.clone(),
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
                attachments: vec![up.id.clone()],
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
        b.download_attachment(&got.attachments[0].id, &got.attachments[0].key, &got.attachments[0].hash)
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

    // A reaction, changed, then taken back; the sender sees it live.
    let r = b.set_reaction(&chat.id, &id, Some("👍")).await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].emoji.as_str(), r[0].user_id.as_str()), ("👍", bob.user.id.as_str()));
    let r = b.set_reaction(&chat.id, &id, Some("🔥")).await.unwrap();
    assert_eq!(r.iter().map(|x| x.emoji.as_str()).collect::<Vec<_>>(), ["🔥"]);
    assert!(b.set_reaction(&chat.id, &id, None).await.unwrap().is_empty());
    loop {
        if let Some(Event::Reactions { message_id, .. }) = ws.next_event().await {
            assert_eq!(message_id, id);
            break;
        }
    }
    // Pinned for both, then unpinned.
    let pinned = b.set_pinned_message(&chat.id, Some(&id)).await.unwrap().unwrap();
    assert_eq!(pinned.id, id);
    let listed = a.chats().await.unwrap().into_iter().find(|c| c.id == chat.id).unwrap();
    assert_eq!(listed.pinned_message.map(|m| m.id), Some(id.clone()));
    loop {
        if let Some(Event::PinnedMessage { message, .. }) = ws.next_event().await {
            assert_eq!(message.map(|m| m.id), Some(id.clone()));
            break;
        }
    }
    assert!(b.set_pinned_message(&chat.id, None).await.unwrap().is_none());
    loop {
        if let Some(Event::PinnedMessage { message, .. }) = ws.next_event().await {
            assert!(message.is_none());
            break;
        }
    }
    a.delete_message(&chat.id, &id).await.unwrap();
    loop {
        if let Some(Event::MessageDeleted { message_id, .. }) = ws.next_event().await {
            assert_eq!(message_id, id);
            break;
        }
    }
    ws.close().await;

    // Synced settings: only this account's devices can read them.
    let version = a
        .save_synced_settings(r#"{"v":1,"look":{"theme":"dark"}}"#, &alice.private_key, &alice.user.id)
        .await
        .unwrap();
    assert!(!version.is_empty());
    let synced = a.synced_settings(&alice.private_key, &alice.user.id).await.unwrap().unwrap();
    assert_eq!(synced.plain, r#"{"v":1,"look":{"theme":"dark"}}"#);
    assert_eq!(synced.version, version);

    // Logged out: the token no longer works.
    b.logout().await.unwrap();
    assert!(matches!(b.chats().await, Err(ostrich_core::api::ApiError::SessionExpired)));
}

/// A group as the apps make it: signed members, a key per epoch wrapped for
/// each of them, messages, adding, a role, renaming, removing with the next
/// key, and leaving.
#[tokio::test]
async fn a_group_end_to_end() {
    use ostrich_core::chain::Role;
    use ostrich_core::group;
    use ostrich_core::groups::{ChainStatus, Me};
    use ostrich_core::known::KnownKeys;

    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();
    let mut people = Vec::new();
    for prefix in ["own", "mem", "new"] {
        let s = register(&anon, prefix, "correct horse battery").await;
        let c = anon.clone().with_token(&s.token);
        c.set_signing_key(&s.private_key).await.unwrap();
        people.push((s, c));
    }
    let [(own, o), (mem, m), (new, n)] = people.try_into().ok().unwrap();
    let me_o = Me {
        id: &own.user.id,
        private_key: &own.private_key,
    };
    let me_m = Me {
        id: &mem.user.id,
        private_key: &mem.private_key,
    };
    let me_n = Me {
        id: &new.user.id,
        private_key: &new.private_key,
    };
    let known = KnownKeys::default();

    let member = o.find_user(&mem.user.username).await.unwrap();
    assert_eq!(member.public_key, crypto::public_key_of(&mem.private_key));
    let (id, key1) = o.create_group(me_o, "Birds", std::slice::from_ref(&member)).await.unwrap();

    // The member reads the key from the owner, and the name with it.
    let chat_m = m
        .chats()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.id == id)
        .expect("listed for the member");
    assert_eq!((chat_m.kind.as_str(), chat_m.key_epoch), ("group", 1));
    let mut known_m = KnownKeys::default();
    let got = ostrich_core::groups::unwrap_keys(&id, &m.group_keys(&id).await.unwrap(), me_m, &mut known_m, |_| false);
    assert!(!got.distrusted && got.known_changed);
    assert_eq!(*got.keys[&1], *key1);
    let info = group::decrypt_group_info(&chat_m.encrypted_info, |e| got.keys.get(&e).map(|k| &**k), &id).unwrap();
    assert_eq!(info.name, "Birds");

    // A message in the group, read by the member.
    let mid = crypto::new_message_id();
    let content = group::encrypt_group_message("hello group", &mid, &own.user.id, &key1, 1, &id);
    o.send_message(
        &id,
        &NewMessage {
            id: mid.clone(),
            content,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let page = m.messages(&id, None).await.unwrap();
    let sent = page.messages.iter().find(|x| x.id == mid).unwrap();
    assert_eq!(
        group::decrypt_group_message(&sent.content, &sent.id, &sent.sender_id, |e| got.keys.get(&e).map(|k| &**k), &id),
        Decrypted::Ok("hello group".into())
    );

    // The signed members check out for both.
    let (signed, ok) = m.signed_members(me_m, &id, &known_m).await;
    ok.unwrap();
    assert_eq!(signed.status, ChainStatus::Ok);
    assert_eq!(signed.members.len(), 2);
    assert_eq!(signed.trouble().0, "");

    // The owner adds a third member, makes the second an admin, renames.
    let chat_o = o.chats().await.unwrap().into_iter().find(|c| c.id == id).unwrap();
    let newcomer = o.find_user(&new.user.username).await.unwrap();
    o.add_member(me_o, &chat_o, &key1, &newcomer, &known).await.unwrap();
    o.set_member_role(me_o, &id, &mem.user.id, Role::Admin, &known).await.unwrap();
    o.rename_group(&chat_o, &key1, &info, "Ostriches").await.unwrap();
    let mut known_n = KnownKeys::default();
    let got_n = ostrich_core::groups::unwrap_keys(&id, &n.group_keys(&id).await.unwrap(), me_n, &mut known_n, |_| false);
    assert_eq!(*got_n.keys[&1], *key1);
    let chat_n = n.chats().await.unwrap().into_iter().find(|c| c.id == id).unwrap();
    assert_eq!(
        group::decrypt_group_info(&chat_n.encrypted_info, |e| got_n.keys.get(&e).map(|k| &**k), &id)
            .unwrap()
            .name,
        "Ostriches"
    );

    // The admin removes the newcomer: the owner gets key 2, the newcomer not.
    let chat_m = m.chats().await.unwrap().into_iter().find(|c| c.id == id).unwrap();
    let info = group::decrypt_group_info(&chat_m.encrypted_info, |e| got.keys.get(&e).map(|k| &**k), &id).unwrap();
    let (epoch, key2) = m.remove_member(me_m, &chat_m, &info, &new.user.id, &known_m).await.unwrap();
    assert_eq!(epoch, 2);
    let mut known_o = KnownKeys::default();
    let got_o = ostrich_core::groups::unwrap_keys(&id, &o.group_keys(&id).await.unwrap(), me_o, &mut known_o, |_| false);
    assert_eq!(*got_o.keys[&2], *key2);
    assert!(n.group_keys(&id).await.is_err() || n.chats().await.unwrap().iter().all(|c| c.id != id));

    // A key changed since: a key it wrapped is not taken.
    let mut wrong = KnownKeys::default();
    wrong.accept(&mem.user.id, &crypto::public_key_of(&new.private_key), "");
    let got_w = ostrich_core::groups::unwrap_keys(&id, &o.group_keys(&id).await.unwrap(), me_o, &mut wrong, |_| false);
    assert!(got_w.distrusted && !got_w.keys.contains_key(&2));

    // The owner rotates again, then the admin leaves.
    let chat_o = o.chats().await.unwrap().into_iter().find(|c| c.id == id).unwrap();
    let (epoch, _) = o.rotate_key(me_o, &chat_o, &info, &known_o).await.unwrap();
    assert_eq!(epoch, 3);
    m.leave_group(me_m, &id).await.unwrap();
    assert!(m.chats().await.unwrap().iter().all(|c| c.id != id));
}

/// Recovery through two friends. The day's wait is skipped only when the
/// test may change the database (OSTRICH_E2E_DATABASE_URL, used with psql);
/// otherwise it stops once the guardians have approved.
#[tokio::test]
async fn recovery_through_friends() {
    use ostrich_core::recovery_api;
    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();
    let password = "correct horse battery";
    let owner = register(&anon, "own", password).await;
    let o = anon.clone().with_token(&owner.token);
    let mut guardians = Vec::new();
    for _ in 0..2 {
        let g = register(&anon, "grd", password).await;
        o.create_chat(&g.user.username).await.unwrap();
        guardians.push(g);
    }
    let chosen: Vec<(String, String)> = guardians
        .iter()
        .map(|g| (g.user.id.clone(), crypto::public_key_of(&g.private_key)))
        .collect();
    let old_id = owner.new_ostrich_id.clone().unwrap();
    assert!(
        o.choose_guardians(&crypto::generate_ostrich_id(), &chosen, 2).await.is_err(),
        "another OstrichID"
    );
    let status = o.choose_guardians(&old_id, &chosen, 2).await.unwrap();
    assert_eq!(status.setup.as_ref().map(|s| (s.threshold, s.guardians.len())), Some((2, 2)));

    // A new device asks.
    let (one_time, one_time_public) = crypto::new_link_keys();
    let asked = anon
        .request_recovery(&owner.user.username, password, &one_time_public)
        .await
        .unwrap();
    assert_eq!((asked.threshold, asked.total), (2, 2));
    let code = ostrich_core::recovery::recovery_code(&one_time_public).unwrap();
    assert_eq!(o.recovery_status().await.unwrap().requests.len(), 1, "the owner sees it");

    for g in &guardians {
        let c = anon.clone().with_token(&g.token);
        let friend = c.guarding().await.unwrap().into_iter().next().expect("guarding the owner");
        if code != "000 000" {
            assert!(c.approve_recovery(&friend, "000 000", &g.private_key, &g.user.id).await.is_err());
        }
        c.approve_recovery(&friend, &code, &g.private_key, &g.user.id).await.unwrap();
    }
    let progress = anon.recovery_progress(&asked.id, &asked.secret).await.unwrap();
    assert_eq!((progress.state.as_str(), progress.approvals), ("waiting", 2));

    let Ok(db) = std::env::var("OSTRICH_E2E_DATABASE_URL") else {
        eprintln!("OSTRICH_E2E_DATABASE_URL not set: the day's wait is not skipped");
        return;
    };
    let sql = format!(
        "UPDATE recovery_requests SET ready_at = now() - interval '1 second' WHERE id = '{}'",
        asked.id
    );
    assert!(
        std::process::Command::new("psql")
            .arg(&db)
            .arg("-c")
            .arg(&sql)
            .status()
            .unwrap()
            .success()
    );
    let progress = anon.recovery_progress(&asked.id, &asked.secret).await.unwrap();
    assert_eq!(progress.state, "ready");
    let id = recovery_api::recovered_id(&progress, &asked.id, &one_time, asked.threshold).expect("the shares give it");
    assert_eq!(id, crypto::normalize_ostrich_id(&old_id).unwrap());

    let new_id = crypto::generate_ostrich_id();
    let session = anon
        .login_recovered(&owner.user.username, password, Some(&id), &new_id)
        .await
        .unwrap();
    assert_eq!(*session.private_key, *owner.private_key);
    assert_eq!(session.new_ostrich_id, Some(crypto::format_ostrich_id(&new_id)));
    // Again, as after a lost answer: the new OstrichID already works.
    let again = anon
        .login_recovered(&owner.user.username, password, Some(&id), &new_id)
        .await
        .unwrap();
    assert_eq!(*again.private_key, *owner.private_key);
    assert!(anon.login(&owner.user.username, password, &old_id).await.is_err());
}

/// "If I disappear": on, a message left, "I'm here", and (with the database)
/// the server sending the message once the days have passed.
#[tokio::test]
async fn if_i_disappear() {
    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();
    let password = "correct horse battery";
    let owner = register(&anon, "gone", password).await;
    let friend = register(&anon, "heir", password).await;
    let o = anon.clone().with_token(&owner.token);
    let f = anon.clone().with_token(&friend.token);
    o.create_chat(&friend.user.username).await.unwrap();
    let chat = o
        .chats()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.username == friend.user.username)
        .expect("the chat is listed");

    assert!(!o.disappear().await.unwrap().on());
    assert!(o.set_disappear(1).await.is_err(), "fewer than the minimum");
    let status = o.set_disappear(2).await.unwrap();
    assert_eq!(status.switch.as_ref().map(|s| s.days), Some(2));

    let ostrich_id = owner.new_ostrich_id.clone().unwrap();
    assert!(
        o.checked_ostrich_id(&crypto::generate_ostrich_id(), &owner.private_key)
            .await
            .is_err()
    );
    let heir = o.checked_ostrich_id(&ostrich_id, &owner.private_key).await.unwrap();
    let id = crypto::new_message_id();
    let body = ostrich_core::payload::encode_payload(&ostrich_core::payload::Payload {
        text: "If you read this, I am gone".into(),
        heir: heir.clone(),
        ..Default::default()
    });
    let content = crypto::encrypt_message(&body, &id, &owner.user.id, &owner.private_key, &chat.public_key, &chat.id).unwrap();
    let status = o.save_left_message(&id, &chat.id, &content, &[]).await.unwrap();
    assert_eq!(status.messages.len(), 1);
    assert!(!status.messages[0].stale);
    let alive = o.disappear_alive().await.unwrap();
    assert_eq!(alive.was_warned, 0);
    assert!(alive.status.on());

    let Ok(db) = std::env::var("OSTRICH_E2E_DATABASE_URL") else {
        eprintln!("OSTRICH_E2E_DATABASE_URL not set: the days are not skipped");
        assert!(o.turn_off_disappear().await.unwrap().switch.is_none());
        return;
    };
    let sql = format!(
        "UPDATE disappear_switches SET last_active_at = now() - interval '3 days', warned = 3 WHERE user_id = '{}'",
        owner.user.id
    );
    assert!(
        std::process::Command::new("psql")
            .arg(&db)
            .arg("-c")
            .arg(&sql)
            .status()
            .unwrap()
            .success()
    );
    // The server looks once a minute.
    let mut sent = None;
    for _ in 0..40 {
        let page = f.messages(&chat.id, None).await.unwrap();
        if let Some(m) = page.messages.into_iter().find(|m| m.id == id) {
            sent = Some(m);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    let sent = sent.expect("sent by the server");
    assert_eq!(sent.sent_after_days, Some(2));
    let peer = crypto::public_key_of(&owner.private_key);
    let crypto::Decrypted::Ok(opened) =
        crypto::decrypt_message(&sent.content, &sent.id, &sent.sender_id, Some(&friend.private_key), &peer, &chat.id)
    else {
        panic!("the friend reads it");
    };
    assert_eq!(ostrich_core::payload::decode_payload(&opened).heir, heir);
    let after = o.disappear().await.unwrap();
    assert!(after.switch.as_ref().is_some_and(|s| s.triggered_at.is_some()) && !after.on());
}

/// Anonymous rooms: two people enter under names, one writes as their
/// persona with the room's key, the other reads it and reports it.
#[tokio::test]
async fn anonymous_rooms() {
    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();
    let password = "correct horse battery";
    let ann = register(&anon, "rma", password).await;
    let bob = register(&anon, "rmb", password).await;
    let a = anon.clone().with_token(&ann.token);
    let b = anon.clone().with_token(&bob.token);

    let list = a.rooms().await.unwrap();
    let room = list.rooms.iter().find(|r| !r.full()).expect("a room with space").clone();
    assert!(!list.random_nickname.is_empty());
    let nick_a = format!("ann{}", &ann.user.id[..4]);
    let joined = a.join_room(&room.id, &nick_a).await.unwrap();
    assert_eq!(joined.chat_id, room.id);
    assert!(b.join_room(&room.id, &nick_a).await.is_err(), "the name is taken");
    b.join_room(&room.id, &format!("bob{}", &bob.user.id[..4])).await.unwrap();

    let chat = a
        .chats()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.id == room.id)
        .expect("the room is listed");
    assert!(chat.keyed() && chat.kind == "room");
    assert_eq!(chat.own_id(&ann.user.id), joined.persona_id);
    assert_eq!(chat.self_username, nick_a);
    let key: [u8; 32] = crypto::unb64(&chat.room_key).unwrap().try_into().unwrap();

    let id = crypto::new_message_id();
    let content = ostrich_core::group::encrypt_group_message("hi, room", &id, &joined.persona_id, &key, chat.key_epoch, &chat.id);
    a.send_message(
        &chat.id,
        &ostrich_core::api::NewMessage {
            id: id.clone(),
            content,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let theirs = b.chats().await.unwrap().into_iter().find(|c| c.id == room.id).unwrap();
    let their_key: [u8; 32] = crypto::unb64(&theirs.room_key).unwrap().try_into().unwrap();
    let page = b.messages(&chat.id, None).await.unwrap();
    let m = page.messages.iter().find(|m| m.id == id).expect("Bob sees it");
    assert_eq!(m.sender_id, joined.persona_id, "from the persona, not the account");
    assert_eq!(m.sender_username, nick_a);
    let crypto::Decrypted::Ok(text) =
        ostrich_core::group::decrypt_group_message(&m.content, &m.id, &m.sender_id, |_| Some(&their_key), &chat.id)
    else {
        panic!("Bob reads it");
    };
    assert_eq!(text, "hi, room");
    assert!(a.report_room_message(&room.id, &id).await.is_err(), "not one's own");
    assert!(
        !b.report_room_message(&room.id, &id).await.unwrap(),
        "one report does not remove it"
    );

    a.leave_room(&room.id).await.unwrap();
    b.leave_room(&room.id).await.unwrap();
    assert!(!a.chats().await.unwrap().iter().any(|c| c.id == room.id));
}

/// Profile pictures: set (the server makes a WebP of it), fetched by id,
/// seen by a contact's chats list, removed.
#[tokio::test]
async fn profile_pictures() {
    let Some(server) = server() else {
        eprintln!("OSTRICH_E2E_SERVER not set: skipped");
        return;
    };
    let anon = Client::new(ClientConfig::new(&server, "desktop")).unwrap();
    let password = "correct horse battery";
    let ann = register(&anon, "ava", password).await;
    let bob = register(&anon, "avb", password).await;
    let a = anon.clone().with_token(&ann.token);
    let b = anon.clone().with_token(&bob.token);
    b.create_chat(&ann.user.username).await.unwrap();

    // An 8x8 PNG.
    let png: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 8, 8, 2, 0, 0, 0, 75, 109, 41, 220, 0, 0, 0, 20,
        73, 68, 65, 84, 120, 156, 99, 60, 97, 100, 196, 128, 13, 48, 97, 21, 29, 180, 18, 0, 239, 166, 1, 60, 107, 202, 24, 245, 0, 0, 0,
        0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let me = a.set_avatar(&png, "image/png").await.unwrap();
    let id = me.avatar_id.expect("it has one");
    let webp = anon.avatar(&id).await.unwrap();
    assert_eq!(&webp[8..12], b"WEBP");
    let chat = b
        .chats()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.username == ann.user.username)
        .unwrap();
    assert_eq!(chat.avatar_id.as_deref(), Some(id.as_str()));
    assert!(a.set_avatar(b"not a picture", "image/png").await.is_err());
    assert!(a.remove_avatar().await.unwrap().avatar_id.is_none());
    assert!(anon.avatar(&id).await.is_err());
}
