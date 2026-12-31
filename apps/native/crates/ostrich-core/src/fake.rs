//! The made-up values Settings shows when the app was opened with the duress
//! PIN, the same record as `apps/mobile-web/src/features/lock/duress.ts`
//! ([`crate::lock::DURESS_FAKE_KEY`]): made once when the duress PIN is set,
//! kept on this device, so they look the same each time; changes made then
//! only change them. Times are kept as how long before now, so they stay
//! believable.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::api::DeviceSession;
use crate::crypto;
use crate::disappear::{DisappearStatus, LeftMessage, Switch};
use crate::lock::DURESS_FAKE_KEY;
use crate::lock::LockStore;
use crate::recovery_api::{RecoveryPerson, RecoverySetup, RecoveryStatus, default_threshold};

const MINUTE: u64 = 60;
const DAY: u64 = 24 * 60 * MINUTE;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeData {
    pub recovery: Option<FakeRecovery>,
    pub disappear: Option<FakeDisappear>,
    #[serde(default)]
    pub devices: Vec<FakeDevice>,
    /// App lock as it looks then: no wipe PIN, nothing about this.
    #[serde(default)]
    pub lock: FakeLock,
    /// Account: when the username "can be changed again".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username_change_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeRecovery {
    pub threshold: usize,
    pub guardians: Vec<FakePerson>,
    pub days_ago: u64,
}

/// A guardian as the apps keep it (the server's shape).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakePerson {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub is_developer: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeDisappear {
    pub days: u32,
    #[serde(default)]
    pub messages: Vec<FakeLeftMessage>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeLeftMessage {
    pub id: String,
    pub chat_id: String,
    pub content: String,
    pub minutes_ago: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeDevice {
    pub id: String,
    pub client: String,
    pub days_ago: u64,
    pub minutes_ago: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeLock {
    pub wipe: bool,
    pub wipe_after_tries: bool,
}

fn random(below: u64) -> u64 {
    // As the apps do: one random byte, modulo.
    u64::from(crypto::random_bytes::<1>()[0]) % below
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A time as the server writes it ("2026-12-30T10:00:00.000Z").
pub fn iso(unix: u64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let days = (unix / DAY) as i64;
    let secs = unix % DAY;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn ago(secs: u64) -> String {
    iso(now().saturating_sub(secs))
}

impl FakeData {
    /// Made when the duress PIN is set, from the chats it shows: direct ones
    /// as (user id, username), the people who may look like guardians.
    pub fn make(friends: &[(String, String)]) -> FakeData {
        let mut people: Vec<FakePerson> = friends
            .iter()
            .map(|(id, username)| FakePerson {
                id: id.clone(),
                username: username.clone(),
                ..Default::default()
            })
            .collect();
        // Shuffled (Fisher–Yates), then the first few.
        for i in (1..people.len()).rev() {
            people.swap(i, random(i as u64 + 1) as usize);
        }
        people.truncate(people.len().min(2 + random(3) as usize));
        let recovery = (people.len() >= 2 && random(2) == 0).then(|| FakeRecovery {
            threshold: default_threshold(people.len()),
            guardians: people,
            days_ago: 7 + random(120),
        });
        let disappear = (random(5) < 2).then(|| FakeDisappear {
            days: [30, 90, 180, 365][random(4) as usize],
            messages: Vec::new(),
        });
        let devices = (0..random(3))
            .map(|_| FakeDevice {
                id: crypto::new_message_id(),
                // What the apps really send.
                client: ["web", "android", "ios", "cli"][random(4) as usize].to_owned(),
                days_ago: 3 + random(200),
                minutes_ago: 30 + random(10 * 24 * 60),
            })
            .collect();
        FakeData {
            recovery,
            disappear,
            devices,
            lock: FakeLock::default(),
            username_change_at: Some(iso(now() + (3 + random(24)) * DAY)),
        }
    }

    pub fn load(store: &impl LockStore) -> Option<FakeData> {
        store.get(DURESS_FAKE_KEY).and_then(|v| serde_json::from_str(&v).ok())
    }

    pub fn save(&self, store: &mut impl LockStore) -> Result<(), crate::Error> {
        store.set(DURESS_FAKE_KEY, &serde_json::to_string(self).expect("fake data serializes"))
    }

    /// Settings → Recovery through friends.
    pub fn recovery_status(&self) -> RecoveryStatus {
        RecoveryStatus {
            setup: self.recovery.as_ref().map(|r| {
                let mut guardians: Vec<RecoveryPerson> = r
                    .guardians
                    .iter()
                    .map(|g| RecoveryPerson {
                        id: g.id.clone(),
                        username: g.username.clone(),
                        ..Default::default()
                    })
                    .collect();
                guardians.sort_by(|a, b| a.username.cmp(&b.username));
                RecoverySetup {
                    id: "00000000-0000-4000-8000-000000000000".into(),
                    threshold: r.threshold,
                    created_at: ago(r.days_ago * DAY),
                    guardians,
                }
            }),
            requests: Vec::new(),
        }
    }

    /// Settings → If I disappear. Opened just now: the days start again.
    pub fn disappear_status(&self) -> DisappearStatus {
        let Some(d) = &self.disappear else {
            return DisappearStatus::default();
        };
        let now = now();
        DisappearStatus {
            switch: Some(Switch {
                days: d.days,
                last_active_at: iso(now),
                due_at: Some(iso(now + u64::from(d.days) * DAY)),
                warned: 0,
                triggered_at: None,
            }),
            messages: d
                .messages
                .iter()
                .map(|m| LeftMessage {
                    id: m.id.clone(),
                    chat_id: m.chat_id.clone(),
                    content: m.content.clone(),
                    attachments: Vec::new(),
                    created_at: ago(m.minutes_ago * MINUTE),
                    stale: false,
                })
                .collect(),
        }
    }

    /// Settings → Devices: this one as it is, the others made up.
    pub fn sessions(&self, real: &[DeviceSession]) -> Vec<DeviceSession> {
        real.iter()
            .filter(|s| s.current)
            .cloned()
            .chain(self.devices.iter().map(|d| DeviceSession {
                id: d.id.clone(),
                client: d.client.clone(),
                created_at: ago(d.days_ago * DAY),
                last_used_at: ago(d.minutes_ago * MINUTE),
                current: false,
            }))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_the_server_writes_them() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_798_673_460), "2026-12-30T23:31:00.000Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn reads_the_apps_record() {
        let fake: FakeData = serde_json::from_str(
            r#"{"recovery":{"threshold":2,"guardians":[{"id":"b","username":"zed","avatar_id":null,"is_developer":false},{"id":"a","username":"ann","avatar_id":null,"is_developer":false}],"daysAgo":9},
                "disappear":{"days":90,"messages":[{"id":"m","chatId":"c","content":"e2:x","minutesAgo":5}]},
                "devices":[{"id":"d","client":"android","daysAgo":4,"minutesAgo":40}],
                "lock":{"wipe":false,"wipeAfterTries":false},"usernameChangeAt":"2027-01-05T00:00:00.000Z"}"#,
        )
        .unwrap();
        let recovery = fake.recovery_status();
        let setup = recovery.setup.unwrap();
        assert_eq!((setup.threshold, setup.guardians[0].username.as_str()), (2, "ann"));
        let disappear = fake.disappear_status();
        assert!(disappear.on());
        assert_eq!(disappear.messages[0].chat_id, "c");
        let current = DeviceSession {
            id: "me".into(),
            current: true,
            ..Default::default()
        };
        let other = DeviceSession {
            id: "real-other".into(),
            ..Default::default()
        };
        let shown = fake.sessions(&[current, other]);
        assert_eq!(shown.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["me", "d"]);
        // Written back as the apps read it.
        let again: FakeData = serde_json::from_str(&serde_json::to_string(&fake).unwrap()).unwrap();
        assert_eq!(again, fake);
    }

    #[test]
    fn made_up_from_the_shown_chats() {
        let friends: Vec<(String, String)> = (0..6).map(|i| (format!("id{i}"), format!("user{i}"))).collect();
        for _ in 0..50 {
            let fake = FakeData::make(&friends);
            if let Some(r) = &fake.recovery {
                assert!((2..=4).contains(&r.guardians.len()));
                assert_eq!(r.threshold, default_threshold(r.guardians.len()));
            }
            assert!(fake.devices.len() < 3);
            assert!(fake.disappear.as_ref().is_none_or(|d| d.messages.is_empty()));
        }
        assert!(FakeData::make(&[]).recovery.is_none());
    }
}
