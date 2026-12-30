//! App lock, the same as `apps/mobile-web/src/features/lock/lock.ts`: a
//! 4-digit PIN asked at start and, as chosen, after time in the background.
//! Only on this device: the PIN is kept as a slow hash (scrypt), never sent
//! nor synced. A wipe PIN, and optionally 10 wrong PINs in a row, wipe the
//! device instead. "Head in the sand": a duress PIN opens the app showing
//! only the chats chosen, until it is locked and opened with the real PIN.
//!
//! The PIN locks the screens, it does not encrypt anything: 10 000 PINs are
//! tried in minutes on a computer. What protects is the waiting between
//! wrong PINs and the wipe.
//!
//! The stored records have the same JSON shape as the app's, under the same
//! names, so the rules and the data are one.

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::crypto::{b64, constant_time_eq, random_bytes, unb64};

pub const PIN_LENGTH: usize = 4;
pub const WIPE_AFTER: u32 = 10;

pub const CONFIG_KEY: &str = "ostrich-app-lock";
/// Kept apart, so that restarting the app does not reset the waiting.
pub const FAILURES_KEY: &str = "ostrich-app-lock-failures";

/// After the 5th wrong PIN in a row, the next waits; then longer.
const WAIT_MS: [u64; 5] = [30_000, 60_000, 5 * 60_000, 15 * 60_000, 60 * 60_000];

fn wait_after(count: u32) -> u64 {
    if count < 5 {
        0
    } else {
        WAIT_MS[((count - 5) as usize).min(WAIT_MS.len() - 1)]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockConfig {
    /// One salt for all the PINs, so a PIN typed is hashed once.
    pub salt: String,
    pub pin: String,
    pub wipe: Option<String>,
    /// "Head in the sand"; `None`: off.
    #[serde(default)]
    pub duress: Option<String>,
    pub wipe_after_tries: bool,
    /// Minutes in the background before it locks; `None`: only at start.
    pub background: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failures {
    pub count: u32,
    /// Unix time in milliseconds.
    pub until: u64,
}

/// Where the lock keeps its two records (a file, the system's store).
pub trait LockStore {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&mut self, key: &str, value: &str) -> Result<(), Error>;
    fn remove(&mut self, key: &str) -> Result<(), Error>;
}

/// What a PIN typed at the lock screen is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinResult {
    Unlock,
    Duress,
    /// The caller must wipe this device's data now.
    Wipe,
    Wrong {
        failures: u32,
        wait_until: u64,
    },
    Wait {
        wait_until: u64,
    },
}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == PIN_LENGTH && pin.bytes().all(|b| b.is_ascii_digit())
}

/// The hash of the PIN costs about 0.1 s on a computer.
pub fn hash_pin(pin: &str, salt: &str) -> Result<String, Error> {
    let params = scrypt::Params::new(13, 8, 1).expect("valid scrypt parameters");
    let mut out = [0u8; 32];
    scrypt::scrypt(pin.as_bytes(), &unb64(salt)?, &params, &mut out).map_err(|_| Error::Malformed)?;
    Ok(hex::encode(out))
}

fn same(a: &str, b: Option<&str>) -> bool {
    b.is_some_and(|b| constant_time_eq(a.as_bytes(), b.as_bytes()))
}

pub struct AppLock<S: LockStore> {
    store: S,
    config: Option<LockConfig>,
    failures: Failures,
    locked: bool,
    /// How it was last opened: with the duress PIN, only the safe chats show.
    duress: bool,
}

impl<S: LockStore> AppLock<S> {
    /// At start: locked if there is a PIN.
    pub fn load(store: S) -> Self {
        let config: Option<LockConfig> = store.get(CONFIG_KEY).and_then(|v| serde_json::from_str(&v).ok());
        let failures = store
            .get(FAILURES_KEY)
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        let locked = config.is_some();
        Self {
            store,
            config,
            failures,
            locked,
            duress: false,
        }
    }

    pub fn config(&self) -> Option<&LockConfig> {
        self.config.as_ref()
    }

    pub fn failures(&self) -> Failures {
        self.failures
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn in_duress(&self) -> bool {
        self.duress
    }

    pub fn into_store(self) -> S {
        self.store
    }

    fn save_config(&mut self, config: Option<LockConfig>) -> Result<(), Error> {
        match &config {
            Some(c) => self
                .store
                .set(CONFIG_KEY, &serde_json::to_string(c).expect("lock config serializes"))?,
            None => self.store.remove(CONFIG_KEY)?,
        }
        self.config = config;
        Ok(())
    }

    fn save_failures(&mut self, failures: Failures) -> Result<(), Error> {
        self.store
            .set(FAILURES_KEY, &serde_json::to_string(&failures).expect("failures serialize"))?;
        self.failures = failures;
        Ok(())
    }

    /// Checks a PIN typed at the lock screen; `now_ms` is Unix time in ms.
    pub fn enter_pin(&mut self, pin: &str, now_ms: u64) -> Result<PinResult, Error> {
        let Some(config) = self.config.clone() else {
            return Ok(PinResult::Unlock);
        };
        let hash = hash_pin(pin, &config.salt)?;

        // While waiting only the wipe PIN works (a wrong PIN does not count).
        if self.failures.until > now_ms {
            return Ok(if same(&hash, config.wipe.as_deref()) {
                PinResult::Wipe
            } else {
                PinResult::Wait {
                    wait_until: self.failures.until,
                }
            });
        }
        if same(&hash, Some(&config.pin)) {
            self.save_failures(Failures::default())?;
            (self.locked, self.duress) = (false, false);
            return Ok(PinResult::Unlock);
        }
        if same(&hash, config.duress.as_deref()) {
            self.save_failures(Failures::default())?;
            (self.locked, self.duress) = (false, true);
            return Ok(PinResult::Duress);
        }
        if same(&hash, config.wipe.as_deref()) {
            return Ok(PinResult::Wipe);
        }
        let count = self.failures.count + 1;
        if config.wipe_after_tries && count >= WIPE_AFTER {
            return Ok(PinResult::Wipe);
        }
        let wait_until = now_ms + wait_after(count);
        self.save_failures(Failures { count, until: wait_until })?;
        Ok(PinResult::Wrong {
            failures: count,
            wait_until,
        })
    }

    /// Whether a PIN is the lock's own one (for the settings). Opened with the
    /// duress PIN, that one is "the PIN".
    pub fn is_pin(&self, pin: &str) -> Result<bool, Error> {
        let Some(config) = &self.config else { return Ok(false) };
        let own = if self.duress {
            config.duress.as_deref()
        } else {
            Some(config.pin.as_str())
        };
        Ok(same(&hash_pin(pin, &config.salt)?, own))
    }

    /// The PINs must all differ; the error does not say which one it met.
    fn fresh_hash(&self, pin: &str, except: &[Option<&str>]) -> Result<String, Error> {
        let config = self.config.as_ref().ok_or(Error::Invalid("the app lock is off"))?;
        let hash = hash_pin(pin, &config.salt)?;
        if except.iter().any(|other| same(&hash, *other)) {
            return Err(Error::Invalid("Choose another PIN"));
        }
        Ok(hash)
    }

    pub fn turn_on(&mut self, pin: &str) -> Result<(), Error> {
        if !valid_pin(pin) {
            return Err(Error::Invalid("the PIN is 4 digits"));
        }
        let salt = b64(&random_bytes::<16>());
        self.save_failures(Failures::default())?;
        let pin = hash_pin(pin, &salt)?;
        self.save_config(Some(LockConfig {
            salt,
            pin,
            wipe: None,
            duress: None,
            wipe_after_tries: false,
            background: Some(1),
        }))
    }

    pub fn turn_off(&mut self) -> Result<(), Error> {
        self.save_config(None)?;
        self.store.remove(FAILURES_KEY)?;
        (self.locked, self.duress, self.failures) = (false, false, Failures::default());
        Ok(())
    }

    /// A new PIN, unlike the others. Opened with the duress PIN, it is that
    /// one that changes: the real PIN stays.
    pub fn change_pin(&mut self, pin: &str) -> Result<(), Error> {
        let mut config = self.config.clone().ok_or(Error::Invalid("the app lock is off"))?;
        if self.duress {
            config.duress = Some(self.fresh_hash(pin, &[Some(&config.pin), config.wipe.as_deref()])?);
        } else {
            config.pin = self.fresh_hash(pin, &[config.wipe.as_deref(), config.duress.as_deref()])?;
        }
        self.save_config(Some(config))
    }

    /// `None`: no wipe PIN.
    pub fn set_wipe_pin(&mut self, pin: Option<&str>) -> Result<(), Error> {
        let mut config = self.config.clone().ok_or(Error::Invalid("the app lock is off"))?;
        config.wipe = pin
            .map(|p| self.fresh_hash(p, &[Some(&config.pin), config.duress.as_deref()]))
            .transpose()?;
        self.save_config(Some(config))
    }

    /// `None`: "Head in the sand" off.
    pub fn set_duress_pin(&mut self, pin: Option<&str>) -> Result<(), Error> {
        let mut config = self.config.clone().ok_or(Error::Invalid("the app lock is off"))?;
        config.duress = pin
            .map(|p| self.fresh_hash(p, &[Some(&config.pin), config.wipe.as_deref()]))
            .transpose()?;
        self.save_config(Some(config))
    }

    pub fn set_wipe_after_tries(&mut self, on: bool) -> Result<(), Error> {
        let mut config = self.config.clone().ok_or(Error::Invalid("the app lock is off"))?;
        config.wipe_after_tries = on;
        self.save_config(Some(config))
    }

    pub fn set_background_lock(&mut self, minutes: Option<u32>) -> Result<(), Error> {
        let mut config = self.config.clone().ok_or(Error::Invalid("the app lock is off"))?;
        config.background = minutes;
        self.save_config(Some(config))
    }

    pub fn lock_now(&mut self) {
        if self.config.is_some() {
            self.locked = true;
        }
    }

    /// Logged out or wiped: no lock any more (the caller removes the data).
    pub fn forget(&mut self) {
        (self.config, self.locked, self.duress, self.failures) = (None, false, false, Failures::default());
    }
}

/// What the app lock keeps on the device (removed with the account's data).
pub const LOCK_KEYS: [&str; 2] = [CONFIG_KEY, FAILURES_KEY];

/// "Head in the sand", the same record as
/// `apps/mobile-web/src/features/lock/duress.ts`: opened with the duress PIN,
/// the app shows only the chats chosen as safe; optionally a message written
/// ahead goes to a chat of the user's choice (the silent alert).
pub const DURESS_KEY: &str = "ostrich-duress";
pub const DURESS_FAKE_KEY: &str = "ostrich-duress-fake";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuressConfig {
    /// The chats shown.
    pub safe: Vec<String>,
    /// Sent (encrypted, like any message) when the duress PIN opens the app.
    pub alert: Option<DuressAlert>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuressAlert {
    pub chat_id: String,
    pub text: String,
}

impl DuressConfig {
    pub fn load(store: &impl LockStore) -> Option<Self> {
        store.get(DURESS_KEY).and_then(|v| serde_json::from_str(&v).ok())
    }

    pub fn save(&self, store: &mut impl LockStore) -> Result<(), Error> {
        store.set(DURESS_KEY, &serde_json::to_string(self).expect("duress config serializes"))
    }

    /// Whether a chat is shown while opened with the duress PIN.
    pub fn shows(&self, chat_id: &str) -> bool {
        self.safe.iter().any(|id| id == chat_id)
    }
}
