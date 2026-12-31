//! The vectors in shared/test-vectors/crypto-vectors.json, written by the app
//! (apps/mobile-web) and the CLI (apps/cli): checked here too, so the native
//! clients read what the others write and the other way round.

use ostrich_core::chain::{self, ChainMember, Role, SignedEvent};
use ostrich_core::crypto::{self, Decrypted};
use ostrich_core::group::{self, GroupInfo, GroupPhoto};
use ostrich_core::payload::{self, CallOutcome};
use ostrich_core::recovery;
use serde_json::Value;

fn vectors() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../shared/test-vectors/crypto-vectors.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("vectors")).unwrap()
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_else(|| panic!("{key} missing"))
}

fn key(v: &Value, name: &str) -> [u8; 32] {
    crypto::unb64(s(v, name)).unwrap().try_into().unwrap()
}

#[test]
fn account_keys() {
    let v = vectors();
    let typed = s(&v, "ostrich_id").to_lowercase().replace('-', " ");
    let id = crypto::normalize_ostrich_id(&typed).expect("OstrichID accepted");
    let derived = crypto::derive_from_ostrich_id(&id);
    assert_eq!(derived.auth_key, s(&v, "auth_key"));

    let private = crypto::open_private_key(&derived, s(&v, "encrypted_private_key_a")).unwrap();
    assert_eq!(*private, key(&v, "private_key_a"));
    assert_eq!(crypto::public_key_of(&private), s(&v, "public_key_a"));

    // Another ID cannot open it.
    let other = crypto::derive_from_ostrich_id(&crypto::generate_ostrich_id());
    assert_eq!(
        crypto::open_private_key(&other, s(&v, "encrypted_private_key_a")).unwrap_err(),
        ostrich_core::Error::WrongOstrichId
    );

    // A new wrapping opens with the same ID.
    let rewrapped = crypto::wrap_account_key(&derived, &private);
    assert_eq!(
        *crypto::open_private_key(&derived, &rewrapped.encrypted_private_key).unwrap(),
        *private
    );
}

#[test]
fn ostrich_ids() {
    for input in ["too-short", "0OIL-2222-2222-2222-2222"] {
        assert_eq!(crypto::normalize_ostrich_id(input), None, "{input} accepted");
    }
    let id = crypto::generate_ostrich_id();
    assert_eq!(
        crypto::normalize_ostrich_id(&crypto::format_ostrich_id(&id)).as_deref(),
        Some(id.as_str())
    );
    assert_eq!(crypto::format_ostrich_id("W3M324MDA8XXYR7PQYNM"), "W3M3-24MD-A8XX-YR7P-QYNM");
}

#[test]
fn direct_messages() {
    let v = vectors();
    let (private_a, private_b) = (key(&v, "private_key_a"), key(&v, "private_key_b"));
    let (chat, sender, message) = (s(&v, "chat_id"), s(&v, "sender_id"), s(&v, "message_id"));

    let read = |content: &str, message: &str, sender: &str, chat: &str| {
        crypto::decrypt_message(content, message, sender, Some(&private_b), s(&v, "public_key_a"), chat)
    };
    assert_eq!(
        read(s(&v, "message_e2"), message, sender, chat),
        Decrypted::Ok(s(&v, "text").into())
    );

    // Bound to its sender, id and chat.
    let other = crypto::new_message_id();
    assert_eq!(read(s(&v, "message_e2"), message, &other, chat), Decrypted::Failed);
    assert_eq!(read(s(&v, "message_e2"), &other, sender, chat), Decrypted::Failed);
    assert_eq!(read(s(&v, "message_e2"), message, sender, &other), Decrypted::Failed);

    // "e1" is bound to the chat only.
    assert_eq!(
        read(s(&v, "message_e1"), &other, &crypto::new_message_id(), chat),
        Decrypted::Ok(s(&v, "text_e1").into())
    );
    assert!(crypto::is_legacy_message(s(&v, "message_e1")));

    assert_eq!(read("hello", message, sender, chat), Decrypted::Plain("hello".into()));
    assert_eq!(read("e2:not base64!", message, sender, chat), Decrypted::Failed);

    // What this client writes, the other side reads.
    let sent = crypto::encrypt_message("Привет 🦤", message, sender, &private_a, s(&v, "public_key_b"), chat).unwrap();
    assert!(sent.starts_with("e2:"));
    assert_eq!(read(&sent, message, sender, chat), Decrypted::Ok("Привет 🦤".into()));
    assert_eq!(
        crypto::encrypt_message("x", message, sender, &private_a, "", chat).unwrap_err(),
        ostrich_core::Error::NoPeerKey
    );
    // Without a key it cannot be read.
    assert_eq!(
        crypto::decrypt_message(&sent, message, sender, None, s(&v, "public_key_a"), chat),
        Decrypted::Failed
    );
}

#[test]
fn message_ids_are_uuid_v4() {
    let id = crypto::new_message_id();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    assert!("89ab".contains(&id[19..20]));
}

#[test]
fn safety_codes() {
    let v = vectors();
    let want: Vec<String> = serde_json::from_value(v["safety_code"].clone()).unwrap();
    assert_eq!(crypto::safety_code(s(&v, "public_key_a"), s(&v, "public_key_b")).unwrap(), want);
    assert_eq!(crypto::safety_code(s(&v, "public_key_b"), s(&v, "public_key_a")).unwrap(), want);

    let c = &v["group_chain"];
    let want: Vec<String> = serde_json::from_value(c["safety_code_v2"].clone()).unwrap();
    let a = (s(&v, "public_key_a"), s(c, "signing_key_a"));
    let b = (s(&v, "public_key_b"), s(c, "signing_key_b"));
    assert_eq!(crypto::safety_code_v2(a.0, a.1, b.0, b.1).unwrap(), want);
    assert_eq!(crypto::safety_code_v2(b.0, b.1, a.0, a.1).unwrap(), want);
}

#[test]
fn signing_keys() {
    let v = vectors();
    let c = &v["group_chain"];
    assert_eq!(crypto::signing_key_of(&key(&v, "private_key_a")), s(c, "signing_key_a"));
    assert_eq!(crypto::signing_key_of(&key(&v, "private_key_b")), s(c, "signing_key_b"));
    assert_eq!(crypto::signing_key_of(&key(c, "private_key_c")), s(c, "signing_key_c"));

    let private = key(&v, "private_key_a");
    let sig = crypto::sign_with(&private, b"data");
    assert!(crypto::signature_valid(s(c, "signing_key_a"), b"data", &sig));
    assert!(!crypto::signature_valid(s(c, "signing_key_a"), b"other", &sig));
    assert!(!crypto::signature_valid(s(c, "signing_key_b"), b"data", &sig));
    assert!(!crypto::signature_valid("", b"data", &sig));
}

#[test]
fn device_link() {
    let v = vectors();
    let l = &v["device_link"];
    let opened = crypto::open_link_seal(
        &key(l, "device_private_key"),
        s(l, "sealer_public_key"),
        s(l, "sealed_key"),
        s(l, "link_id"),
    )
    .unwrap();
    assert_eq!(*opened, key(l, "account_private_key"));
    assert_eq!(crypto::public_key_of(&opened), s(l, "account_public_key"));
    // Bound to its link.
    assert!(
        crypto::open_link_seal(
            &key(l, "device_private_key"),
            s(l, "sealer_public_key"),
            s(l, "sealed_key"),
            "other"
        )
        .is_err()
    );

    // Sealing for another device the same way.
    let (device_private, device_public) = crypto::new_link_keys();
    let (sealed, sealer) = crypto::seal_for_link(&opened, &device_public, "link-2").unwrap();
    assert_eq!(
        *crypto::open_link_seal(&device_private, &sealer, &sealed, "link-2").unwrap(),
        *opened
    );
}

#[test]
fn attachments() {
    let v = vectors();
    let sealed = crypto::unb64(s(&v, "attachment_sealed")).unwrap();
    let plain = crypto::unb64(s(&v, "attachment_plain")).unwrap();
    assert_eq!(crypto::decrypt_attachment(&sealed, s(&v, "attachment_key")).unwrap(), plain);

    let (k, sealed2) = crypto::encrypt_attachment(&plain);
    assert_eq!(crypto::decrypt_attachment(&sealed2, &k).unwrap(), plain);
    assert!(crypto::decrypt_attachment(&sealed, &k).is_err());

    // The hash the message carries: checked before decrypting, none in older messages.
    let hash = crypto::attachment_hash(&sealed2);
    assert!(crypto::is_attachment_hash(&hash));
    assert_eq!(crypto::open_attachment(&sealed2, &k, &hash).unwrap(), plain);
    assert_eq!(crypto::open_attachment(&sealed2, &k, "").unwrap(), plain);
    let mut swapped = sealed2.clone();
    swapped[30] ^= 1;
    assert_eq!(crypto::open_attachment(&swapped, &k, &hash), Err(ostrich_core::Error::ChangedFile));
    let wire = payload::encode_payload(&payload::Payload {
        text: String::new(),
        attachments: vec![payload::Attachment {
            id: "0b9d2a3e-6f1c-4c55-9a51-2d7e0c1b9f00".into(),
            key: k.clone(),
            hash: hash.clone(),
            name: "a".into(),
            mime: "text/plain".into(),
            size: 1,
            ..Default::default()
        }],
        ..Default::default()
    });
    assert!(wire.contains(&format!("\"x\":\"{hash}\"")));
    assert_eq!(payload::decode_payload(&wire).attachments[0].hash, hash);
}

#[test]
fn payloads() {
    let v = vectors();
    let p = payload::decode_payload(s(&v, "payload_with_attachments"));
    assert_eq!(p.text, "caption");
    assert_eq!(p.forwarded_from, "carol");
    assert_eq!(p.attachments.len(), 1);
    let a = &p.attachments[0];
    assert_eq!(
        (a.name.as_str(), a.mime.as_str(), a.size, a.width, a.height),
        ("photo.jpg", "image/jpeg", 110, 640, 480)
    );
    assert_eq!(a.key, s(&v, "attachment_key"));
    // Written back the same as the app wrote it.
    assert_eq!(payload::encode_payload(&p), s(&v, "payload_with_attachments"));

    let call = payload::decode_payload(s(&v, "payload_call"));
    let entry = call.call.as_ref().unwrap();
    assert_eq!(entry.outcome, CallOutcome::Answered(252_000));
    assert!(!entry.video);
    assert_eq!(payload::encode_payload(&call), s(&v, "payload_call"));
    let video = payload::decode_payload(s(&v, "payload_video_call"));
    assert!(video.call.unwrap().video);

    let look = payload::decode_payload(s(&v, "payload_look"));
    let entry = look.look.as_ref().unwrap();
    assert_eq!(entry.accent, "teal");
    assert_eq!(entry.wallpaper, Some(("heads".into(), 3)));
    assert_eq!(payload::encode_payload(&look), s(&v, "payload_look"));

    // Something else than a payload is text, the marker included.
    assert_eq!(payload::decode_payload("plain").text, "plain");
    let broken = format!("{}{{oops", payload::MARKER);
    assert_eq!(payload::decode_payload(&broken).text, broken);
    assert_eq!(
        payload::encode_payload(&payload::Payload {
            text: "just text".into(),
            ..Default::default()
        }),
        "just text"
    );
}

#[test]
fn payload_rejects_misleading_parts() {
    let m = payload::MARKER;
    // A preview of a link that is not in the text is dropped.
    let p = payload::decode_payload(&format!(
        r#"{m}{{"t":"see https://a.example","l":{{"u":"https://b.example","t":"B"}}}}"#
    ));
    assert!(p.link.is_none());
    let p = payload::decode_payload(&format!(
        r#"{m}{{"t":"see https://a.example","l":{{"u":"https://a.example","t":"A"}}}}"#
    ));
    assert_eq!(p.link.unwrap().title, "A");
    // An attachment with a bad id is left out, the rest stays.
    let p = payload::decode_payload(&format!(r#"{m}{{"t":"x","a":[{{"i":"../../etc","k":"k"}}],"h":"not an id"}}"#));
    assert!(p.attachments.is_empty());
    assert!(p.heir.is_empty());
    // A sealed letter must be an age file.
    let p = payload::decode_payload(&format!(r#"{m}{{"t":"x","z":{{"r":5,"b":"nope"}}}}"#));
    assert!(p.sealed.is_none());
}

#[test]
fn sealed_letter_payload_shape() {
    let v = vectors();
    let z = &v["sealed_letter"];
    for name in ["box_go", "box_js"] {
        let wire = format!(
            r#"{}{{"t":"A sealed letter","z":{{"r":{},"b":{}}}}}"#,
            payload::MARKER,
            z["round"],
            z[name]
        );
        let p = payload::decode_payload(&wire);
        assert_eq!(p.sealed.as_ref().map(|l| l.round), z["round"].as_u64(), "{name}");
    }
}

#[test]
fn groups() {
    let v = vectors();
    let (private_a, private_b) = (key(&v, "private_key_a"), key(&v, "private_key_b"));
    let (gid, member_b) = (s(&v, "group_id"), s(&v, "member_id_b"));
    let epoch = v["group_epoch"].as_u64().unwrap() as u32;

    let k = group::unwrap_group_key(
        s(&v, "group_key_wrapped_for_b"),
        epoch,
        gid,
        &private_b,
        member_b,
        s(&v, "public_key_a"),
    )
    .unwrap();
    assert_eq!(crypto::b64(k.as_ref()), s(&v, "group_key"));

    let key_of = |e: u32| (e == epoch).then_some(k.clone());
    assert_eq!(
        group::decrypt_group_message(s(&v, "group_message"), s(&v, "message_id"), s(&v, "sender_id"), key_of, gid),
        Decrypted::Ok(s(&v, "group_text").into())
    );
    assert_eq!(group::group_message_epoch(s(&v, "group_message")), Some(epoch));
    assert_eq!(
        group::decrypt_group_info(s(&v, "group_info"), key_of, gid).unwrap().name,
        "Ostrich team 🦤"
    );

    // Bound to sender, chat, member and epoch.
    assert_eq!(
        group::decrypt_group_message(s(&v, "group_message"), s(&v, "message_id"), member_b, key_of, gid),
        Decrypted::Failed
    );
    let wrapped = group::wrap_group_key(&k, 1, gid, &private_a, member_b, s(&v, "public_key_b")).unwrap();
    assert!(group::unwrap_group_key(&wrapped, 2, gid, &private_b, member_b, s(&v, "public_key_a")).is_err());
    assert!(group::unwrap_group_key(&wrapped, 1, gid, &private_b, s(&v, "sender_id"), s(&v, "public_key_a")).is_err());
    assert_eq!(
        *group::unwrap_group_key(&wrapped, 1, gid, &private_b, member_b, s(&v, "public_key_a")).unwrap(),
        *k
    );

    // Round trips.
    let one = |_| Some(k.clone());
    let sent = group::encrypt_group_message("hi", "m1", "u1", &k, 4, gid);
    assert_eq!(
        group::decrypt_group_message(&sent, "m1", "u1", one, gid),
        Decrypted::Ok("hi".into())
    );
    let info = GroupInfo {
        name: "x".into(),
        photo: Some(GroupPhoto {
            id: "i".into(),
            key: "k".into(),
            mime: "image/png".into(),
        }),
    };
    assert_eq!(
        group::decrypt_group_info(&group::encrypt_group_info(&info, &k, 1, gid), one, gid),
        Some(info)
    );
    assert_eq!(
        group::decrypt_group_info::<group::GroupKey>(s(&v, "group_info"), |_| None, gid),
        None
    );
}

#[test]
fn group_chain() {
    let v = vectors();
    let c = &v["group_chain"];
    let gid = s(&v, "group_id");
    let events: Vec<SignedEvent> = serde_json::from_value(c["events"].clone()).unwrap();
    let result = chain::verify_chain(gid, &events);
    assert!(result.ok, "{}", result.reason);
    let state = result.state.unwrap();
    assert_eq!(state.head, s(c, "head"));
    let want: Vec<ChainMember> = serde_json::from_value(c["final_members"].clone()).unwrap();
    assert_eq!(state.members, want);
    assert_eq!(state.seq, events.len() as u32);

    // A changed event breaks it where it is changed.
    let mut forged = events.clone();
    forged[2].body = forged[2].body.replace(",admin", ",member");
    let bad = chain::verify_chain(gid, &forged);
    assert!(!bad.ok);
    assert_eq!(bad.seq, 2);
    assert_eq!(bad.state.unwrap().seq, 2);

    // The server cannot add a member: an unsigned add is refused.
    let mut added = events[..1].to_vec();
    let state1 = chain::verify_chain(gid, &added).state.unwrap();
    let mut event = chain::make_event(
        Some(&state1),
        gid,
        "add",
        s(&v, "sender_id"),
        &chain::add_payload(s(c, "member_id_c"), s(&v, "public_key_b"), ""),
        &key(c, "private_key_c"),
    );
    event.sig = String::new();
    added.push(event);
    assert_eq!(chain::verify_chain(gid, &added).reason, "bad signature");

    // Made here, read here: start, add, role, remove.
    let (a, b) = (key(&v, "private_key_a"), key(&v, "private_key_b"));
    let (ida, idb, idc) = (s(&v, "sender_id"), s(&v, "member_id_b"), s(c, "member_id_c"));
    let member = |id: &str, role, private: &[u8; 32]| ChainMember {
        id: id.into(),
        role,
        public_key: crypto::public_key_of(private),
        signing_key: crypto::signing_key_of(private),
    };
    let start = chain::make_event(
        None,
        gid,
        "start",
        ida,
        &chain::start_payload(&[member(ida, Role::Owner, &a), member(idb, Role::Member, &b)]),
        &a,
    );
    let s1 = chain::apply_event(None, gid, &start).unwrap();
    let pc = key(c, "private_key_c");
    let add = chain::make_event(
        Some(&s1),
        gid,
        "add",
        ida,
        &chain::add_payload(idc, &crypto::public_key_of(&pc), &crypto::signing_key_of(&pc)),
        &a,
    );
    let s2 = chain::apply_event(Some(&s1), gid, &add).unwrap();
    // A member cannot remove.
    let remove_by_b = chain::make_event(Some(&s2), gid, "remove", idb, idc, &b);
    assert_eq!(chain::apply_event(Some(&s2), gid, &remove_by_b).unwrap_err(), "remove not allowed");
    let role = chain::make_event(Some(&s2), gid, "role", ida, &chain::role_payload(idb, Role::Admin), &a);
    let s3 = chain::apply_event(Some(&s2), gid, &role).unwrap();
    let remove = chain::make_event(Some(&s3), gid, "remove", idb, idc, &b);
    let s4 = chain::apply_event(Some(&s3), gid, &remove).unwrap();
    assert_eq!(s4.members.len(), 2);
    let gone = chain::gone_event(&s4, gid, ida);
    let s5 = chain::apply_event(Some(&s4), gid, &gone).unwrap();
    assert_eq!(
        s5.members,
        vec![ChainMember {
            role: Role::Owner,
            ..member(idb, Role::Admin, &b)
        }]
    );
}

#[test]
fn recovery_through_friends() {
    let v = vectors();
    let r = &v["recovery"];
    let secret = hex::decode(s(r, "secret_hex")).unwrap();
    let coefficients = hex::decode(s(r, "coefficients_hex")).unwrap();
    let want: Vec<Vec<u8>> = r["shares_hex"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| hex::decode(h.as_str().unwrap()).unwrap())
        .collect();

    let shares = recovery::split_secret(&secret, 5, 3, &coefficients).unwrap();
    assert_eq!(shares, want);
    assert_eq!(*recovery::combine_shares(&shares[1..4]).unwrap(), secret);
    assert_eq!(
        *recovery::combine_shares(&[shares[4].clone(), shares[0].clone(), shares[2].clone()]).unwrap(),
        secret
    );
    assert!(recovery::combine_shares(&[shares[0].clone(), shares[0].clone()]).is_err());

    // One wrong share among four: the right three are found.
    let mut given = shares[..4].to_vec();
    given[1][3] ^= 1;
    let id = recovery::recover_ostrich_id(&given, 3, s(&v, "encrypted_private_key_a")).unwrap();
    assert_eq!(crypto::format_ostrich_id(&id), s(&v, "ostrich_id"));
    assert_eq!(recovery::recover_ostrich_id(&given[..3], 3, s(&v, "encrypted_private_key_a")), None);

    // Share 2 as sealed for B.
    let private_b = key(&v, "private_key_b");
    let context = recovery::share_context(s(r, "setup_id"), s(&v, "member_id_b"));
    let opened = recovery::open_for_recovery(&private_b, s(r, "sealer_public_key"), s(r, "sealed_share"), &context).unwrap();
    assert_eq!(*opened, shares[1]);
    let wrong = recovery::share_context(s(r, "setup_id"), s(&v, "sender_id"));
    assert!(recovery::open_for_recovery(&private_b, s(r, "sealer_public_key"), s(r, "sealed_share"), &wrong).is_err());

    let (sealed, sealer) = recovery::seal_for_recovery(s(&v, "public_key_a"), &opened, &recovery::request_context("r1")).unwrap();
    let back = recovery::open_for_recovery(&key(&v, "private_key_a"), &sealer, &sealed, &recovery::request_context("r1")).unwrap();
    assert_eq!(*back, *opened);

    assert_eq!(recovery::recovery_code(s(&v, "public_key_a")).unwrap(), s(r, "recovery_code"));

    let random = recovery::split_secret_random(&secret, 4, 2).unwrap();
    assert_eq!(*recovery::combine_shares(&random[2..]).unwrap(), secret);
}

#[test]
fn synced_settings() {
    let v = vectors();
    let st = &v["settings"];
    let private = key(&v, "private_key_a");
    assert_eq!(
        crypto::decrypt_settings(s(st, "encrypted"), &private, s(st, "user_id")).unwrap(),
        s(st, "json")
    );
    assert!(crypto::decrypt_settings(s(st, "encrypted"), &private, "another-user").is_err());
    let again = crypto::encrypt_settings("{}", &private, "u");
    assert_eq!(crypto::decrypt_settings(&again, &private, "u").unwrap(), "{}");
}

#[cfg(feature = "sealed")]
#[test]
fn sealed_letters_open_both_ways() {
    use ostrich_core::sealed;
    let v = vectors();
    let z = &v["sealed_letter"];
    let round = z["round"].as_u64().unwrap();
    // Sealed by the CLI (Go) and by the app (JS): both open here.
    for name in ["box_go", "box_js"] {
        assert_eq!(sealed::locked_round(s(z, name)), Some(round), "{name}");
        assert_eq!(
            sealed::open_letter(s(z, name), round, s(z, "signature")).unwrap(),
            s(z, "inner"),
            "{name}"
        );
    }
    // A wrong signature, or a round other than the box's, does not open it.
    let mut wrong = s(z, "signature").to_owned();
    wrong.replace_range(10..12, if &wrong[10..12] == "00" { "01" } else { "00" });
    assert!(sealed::open_letter(s(z, "box_go"), round, &wrong).is_err());
    assert!(sealed::open_letter(s(z, "box_go"), round + 1, s(z, "signature")).is_err());

    // Sealed here, it opens with the same round's signature (what the others do).
    let mine = sealed::seal_letter(s(z, "inner"), round).unwrap();
    assert!(mine.starts_with("-----BEGIN AGE ENCRYPTED FILE-----"));
    assert_eq!(sealed::open_letter(&mine, round, s(z, "signature")).unwrap(), s(z, "inner"));

    // Rounds and times.
    assert_eq!(sealed::round_at(sealed::opening_time(round)), round);
}

#[test]
fn calls() {
    use ostrich_core::calls::{self, HandshakeInput, Signal};
    let v = vectors();
    let c = &v["calls"];
    // A signal the app sent from A to B, opened by B.
    let opened = crypto::decrypt_call_signal(
        s(c, "signal_a_to_b"),
        s(c, "chat_id"),
        s(c, "call_id"),
        s(c, "sender_id"),
        &key(&v, "private_key_b"),
        s(&v, "public_key_a"),
    );
    assert_eq!(opened.as_deref(), Some(s(c, "signal_plain")));
    assert_eq!(
        Signal::open(
            s(c, "signal_a_to_b"),
            s(c, "chat_id"),
            s(c, "call_id"),
            s(c, "sender_id"),
            &key(&v, "private_key_b"),
            s(&v, "public_key_a"),
        ),
        Some(Signal::Mute(true))
    );
    // Not for another call.
    assert!(
        crypto::decrypt_call_signal(
            s(c, "signal_a_to_b"),
            s(c, "chat_id"),
            s(&v, "message_id"),
            s(c, "sender_id"),
            &key(&v, "private_key_b"),
            s(&v, "public_key_a"),
        )
        .is_none()
    );
    // And one sealed here opens with the other key the same way.
    let sealed = Signal::Heard(false)
        .seal(
            s(c, "chat_id"),
            s(c, "call_id"),
            s(c, "sender_id"),
            &key(&v, "private_key_a"),
            s(&v, "public_key_b"),
        )
        .unwrap();
    assert_eq!(
        Signal::open(
            &sealed,
            s(c, "chat_id"),
            s(c, "call_id"),
            s(c, "sender_id"),
            &key(&v, "private_key_b"),
            s(&v, "public_key_a")
        ),
        Some(Signal::Heard(false))
    );

    let (caller, callee) = calls::handshake_phrases(&HandshakeInput {
        call_id: s(c, "call_id"),
        caller_fingerprint: s(c, "caller_fingerprint"),
        callee_fingerprint: s(c, "callee_fingerprint"),
        caller_nonce: s(c, "caller_nonce"),
        callee_nonce: s(c, "callee_nonce"),
    });
    let words = |k: &str| -> Vec<u8> { c[k].as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u8).collect() };
    assert_eq!(caller.to_vec(), words("caller_phrase"));
    assert_eq!(callee.to_vec(), words("callee_phrase"));
    assert_eq!(calls::phrase_text(caller), s(c, "caller_text"));
    assert_eq!(calls::commitment(s(c, "caller_nonce")), s(c, "commitment_of_caller_nonce"));
}
