//! What must not lie in plain files: the session (token and the account's
//! private key) and the key of the device's local records. They go to the
//! system's keyring (Windows Credential Manager, Secret Service on Linux);
//! where there is none (a desktop without a keyring daemon), to a file in the
//! app's folder readable only by this user, like the CLI does.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const SERVICE: &str = "ostrich-desktop";
const TRIAL_SERVICE: &str = "ostrich-desktop-trial";

#[derive(Serialize, Deserialize)]
pub struct StoredSession {
    pub server: String,
    pub token: String,
    pub user_id: String,
    pub username: String,
    /// Base64 of the account's private key.
    pub private_key: String,
}

pub struct Secrets {
    fallback_dir: PathBuf,
}

impl Secrets {
    pub fn new(fallback_dir: PathBuf) -> Self {
        Self { fallback_dir }
    }

    fn entry(name: &str) -> Option<keyring::Entry> {
        // A trial's profile is its own (app::trial).
        let service = if crate::app::trial() { TRIAL_SERVICE } else { SERVICE };
        keyring::Entry::new(service, name).ok()
    }

    /// The keyring's Secret Service client runs its own async runtime: it is
    /// called on a thread of its own, never from inside the app's.
    fn off_runtime<T: Send>(f: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|s| s.spawn(f).join().expect("the keyring call does not panic"))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.fallback_dir.join(format!("{name}.secret"))
    }

    pub fn get(&self, name: &str) -> Option<Zeroizing<String>> {
        if let Some(value) = Self::off_runtime(|| Self::entry(name).and_then(|e| e.get_password().ok())) {
            return Some(Zeroizing::new(value));
        }
        fs::read_to_string(self.file(name)).ok().map(Zeroizing::new)
    }

    pub fn set(&self, name: &str, value: &str) -> std::io::Result<()> {
        let stored = Self::off_runtime(|| {
            Self::entry(name).is_some_and(|e| e.set_password(value).is_ok())
                && Self::entry(name).and_then(|e| e.get_password().ok()).as_deref() == Some(value)
        });
        if stored {
            let _ = fs::remove_file(self.file(name));
            return Ok(());
        }
        fs::create_dir_all(&self.fallback_dir)?;
        let path = self.file(name);
        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(value.as_bytes())
        }
        #[cfg(not(unix))]
        {
            fs::write(&path, value)
        }
    }

    pub fn remove(&self, name: &str) {
        Self::off_runtime(|| {
            if let Some(e) = Self::entry(name) {
                let _ = e.delete_credential();
            }
        });
        let _ = fs::remove_file(self.file(name));
    }

    pub fn session(&self) -> Option<StoredSession> {
        serde_json::from_str(&self.get("session")?).ok()
    }

    pub fn save_session(&self, session: &StoredSession) -> std::io::Result<()> {
        self.set(
            "session",
            &Zeroizing::new(serde_json::to_string(session).expect("session serializes")),
        )
    }
}
