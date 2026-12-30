//! The app lock: the same rules as apps/mobile-web/src/features/lock/lock.test.ts.

use std::collections::HashMap;

use ostrich_core::lock::{self, AppLock, Failures, LockStore, PinResult};

#[derive(Default, Clone)]
struct Memory(HashMap<String, String>);

impl LockStore for Memory {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), ostrich_core::Error> {
        self.0.insert(key.into(), value.into());
        Ok(())
    }
    fn remove(&mut self, key: &str) -> Result<(), ostrich_core::Error> {
        self.0.remove(key);
        Ok(())
    }
}

const NOW: u64 = 1_800_000_000_000;

fn locked_with(pin: &str) -> AppLock<Memory> {
    let mut l = AppLock::load(Memory::default());
    l.turn_on(pin).unwrap();
    AppLock::load(l.into_store())
}

#[test]
fn pin_hash_is_the_apps_scrypt() {
    // scrypt(N=2^13, r=8, p=1, 32 bytes), hex: the same as @noble/hashes.
    assert_eq!(
        lock::hash_pin("1234", "AAECAwQFBgcICQoLDA0ODw==").unwrap(),
        "0387558ea6c21f78f210c74696e73205699581d1657169fce416e695400fd9ed"
    );
}

#[test]
fn reads_the_apps_record() {
    let mut store = Memory::default();
    store.0.insert(
        lock::CONFIG_KEY.into(),
        r#"{"salt":"AAECAwQFBgcICQoLDA0ODw==","pin":"0387558ea6c21f78f210c74696e73205699581d1657169fce416e695400fd9ed","wipe":null,"wipeAfterTries":false,"background":1,"duress":null}"#.into(),
    );
    let mut l = AppLock::load(store);
    assert!(l.is_locked());
    assert_eq!(l.enter_pin("1234", NOW).unwrap(), PinResult::Unlock);
    assert!(!l.is_locked());
}

#[test]
fn kept_as_a_hash_and_asked_at_start() {
    let l = locked_with("1234");
    assert!(l.is_locked());
    let store = l.into_store();
    let raw = store.get(lock::CONFIG_KEY).unwrap();
    assert!(!raw.contains("1234"));
    assert!(raw.contains("\"wipeAfterTries\":false"));
}

#[test]
fn wrong_pins_wait_longer_then_wipe_if_chosen() {
    let mut l = locked_with("1234");
    for i in 1..=4 {
        assert_eq!(
            l.enter_pin("0000", NOW).unwrap(),
            PinResult::Wrong {
                failures: i,
                wait_until: NOW
            }
        );
    }
    assert_eq!(
        l.enter_pin("0000", NOW).unwrap(),
        PinResult::Wrong {
            failures: 5,
            wait_until: NOW + 30_000
        }
    );
    // While waiting even the right PIN waits, and a wrong one does not count.
    assert_eq!(l.enter_pin("1234", NOW + 1).unwrap(), PinResult::Wait { wait_until: NOW + 30_000 });
    assert_eq!(l.failures().count, 5);
    // The waiting survives a restart.
    let mut l = AppLock::load(l.into_store());
    assert_eq!(l.enter_pin("1234", NOW + 2).unwrap(), PinResult::Wait { wait_until: NOW + 30_000 });
    assert_eq!(
        l.enter_pin("0000", NOW + 30_000).unwrap(),
        PinResult::Wrong {
            failures: 6,
            wait_until: NOW + 90_000
        }
    );
    assert_eq!(l.enter_pin("1234", NOW + 90_000).unwrap(), PinResult::Unlock);
    assert_eq!(l.failures(), Failures::default());

    l.set_wipe_after_tries(true).unwrap();
    let mut now = NOW;
    for _ in 0..9 {
        match l.enter_pin("0000", now).unwrap() {
            PinResult::Wrong { wait_until, .. } => now = wait_until,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(l.enter_pin("0000", now).unwrap(), PinResult::Wipe);
}

#[test]
fn wipe_pin_works_even_while_waiting() {
    let mut l = locked_with("1234");
    l.enter_pin("1234", NOW).unwrap();
    l.set_wipe_pin(Some("9999")).unwrap();
    l.lock_now();
    for _ in 0..5 {
        l.enter_pin("0000", NOW).unwrap();
    }
    assert_eq!(l.enter_pin("9999", NOW + 1).unwrap(), PinResult::Wipe);
}

#[test]
fn duress_pin_opens_in_duress_and_changes_only_itself() {
    let mut l = locked_with("1234");
    l.enter_pin("1234", NOW).unwrap();
    l.set_duress_pin(Some("5555")).unwrap();
    l.lock_now();
    assert_eq!(l.enter_pin("5555", NOW).unwrap(), PinResult::Duress);
    assert!(l.in_duress());
    // Opened with the duress PIN, it is "the PIN"; changing it keeps the real one.
    assert!(l.is_pin("5555").unwrap());
    assert!(!l.is_pin("1234").unwrap());
    l.change_pin("6666").unwrap();
    l.lock_now();
    assert_eq!(l.enter_pin("1234", NOW).unwrap(), PinResult::Unlock);
    assert!(!l.in_duress());
    l.lock_now();
    assert_eq!(l.enter_pin("6666", NOW).unwrap(), PinResult::Duress);
}

#[test]
fn pins_must_differ() {
    let mut l = locked_with("1234");
    l.enter_pin("1234", NOW).unwrap();
    assert!(l.set_wipe_pin(Some("1234")).is_err());
    l.set_wipe_pin(Some("9999")).unwrap();
    assert!(l.set_duress_pin(Some("9999")).is_err());
    assert!(l.change_pin("9999").is_err());
    assert!(l.turn_on("12a4").is_err());
}

#[test]
fn turning_off_forgets_everything() {
    let mut l = locked_with("1234");
    l.enter_pin("0000", NOW).unwrap();
    l.turn_off().unwrap();
    assert!(!l.is_locked());
    let store = l.into_store();
    for key in lock::LOCK_KEYS {
        assert!(store.get(key).is_none());
    }
}
