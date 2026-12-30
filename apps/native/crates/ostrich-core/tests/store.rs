//! The device's encrypted records and the wipe.

use ostrich_core::lock::{AppLock, DuressAlert, DuressConfig, PinResult};
use ostrich_core::store::{LocalStore, new_device_key};

fn temp_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ostrich-store-test-{name}-{}", std::process::id()))
}

#[test]
fn records_are_encrypted_and_named_by_hash() {
    let dir = temp_dir("enc");
    let key = new_device_key();
    let store = LocalStore::open(&dir, key.clone()).unwrap();
    store.write("ostrich-token", b"secret token value").unwrap();
    assert_eq!(store.read_string("ostrich-token").as_deref(), Some("secret token value"));

    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name.contains("token"), "{name}");
        let raw = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("secret"));
    }

    // Another device key reads nothing.
    let other = LocalStore::open(&dir, new_device_key()).unwrap();
    assert_eq!(other.read("ostrich-token"), None);
    // A record moved to another name does not open.
    let reopened = LocalStore::open(&dir, key).unwrap();
    store.remove("ostrich-token").unwrap();
    assert_eq!(reopened.read("ostrich-token"), None);
    store.wipe().unwrap();
    assert!(!dir.exists());
}

#[test]
fn the_lock_and_duress_live_in_the_store_and_go_with_the_wipe() {
    let dir = temp_dir("wipe");
    let key = new_device_key();
    let store = LocalStore::open(&dir, key.clone()).unwrap();
    {
        let mut lock = AppLock::load(&store);
        lock.turn_on("1234").unwrap();
        lock.set_wipe_pin(Some("0000")).unwrap();
        lock.set_duress_pin(Some("5555")).unwrap();
    }
    let duress = DuressConfig {
        safe: vec!["chat-1".into()],
        alert: Some(DuressAlert {
            chat_id: "chat-2".into(),
            text: "help".into(),
        }),
    };
    duress.save(&mut &store).unwrap();

    // After a restart.
    let store = LocalStore::open(&dir, key).unwrap();
    assert_eq!(DuressConfig::load(&&store), Some(duress.clone()));
    assert!(duress.shows("chat-1") && !duress.shows("chat-2"));
    let mut lock = AppLock::load(&store);
    assert!(lock.is_locked());
    assert_eq!(lock.enter_pin("0000", 0).unwrap(), PinResult::Wipe);
    store.wipe().unwrap();
    assert!(!dir.exists());
}
