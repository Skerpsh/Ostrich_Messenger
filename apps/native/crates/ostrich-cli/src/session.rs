//! "Remember me": the session is kept between runs, like the web app keeps
//! it, so the CLI does not ask for username, password and OstrichID every
//! time.
//!
//! The secrets (the session token and the account's private key, which
//! reads every chat) go to the system keyring; where there is none (e.g. a
//! server over SSH) they go to the session file itself, readable only by
//! the user, like SSH keys. The session file (session-<server>.json in the
//! config directory) also keeps the account as last seen, for starting
//! offline. The same entries as the Go CLI's, so its users stay logged in.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ostrich_core::api::Account;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{files, keyring, server};

#[derive(Serialize, Deserialize)]
struct Secrets {
    token: String,
    private_key: String,
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    server: String,
    user: Account,
    /// The secrets are in the keyring; otherwise they are here.
    in_keyring: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secrets: Option<Secrets>,
}

/// A remembered session.
pub struct Saved {
    pub token: String,
    pub user: Account,
    pub private_key: Zeroizing<[u8; 32]>,
}

fn path() -> Option<std::path::PathBuf> {
    files::per_server("session", ".json")
}

fn read_file() -> Option<SessionFile> {
    let file: SessionFile = serde_json::from_slice(&std::fs::read(path()?).ok()?).ok()?;
    (file.server == server::identity()).then_some(file)
}

fn write_file(file: &SessionFile) -> Result<(), String> {
    let path = path().ok_or("no config directory to keep the session in")?;
    let data = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    files::write_private(&path, &data).map_err(|e| e.to_string())
}

/// Remembers the session; tells whether the secrets went to the keyring.
pub async fn save(token: &str, user: &Account, private_key: &[u8; 32]) -> Result<bool, String> {
    let secrets = Secrets {
        token: token.to_owned(),
        private_key: B64.encode(private_key),
    };
    let json = Zeroizing::new(serde_json::to_string(&secrets).map_err(|e| e.to_string())?);
    let in_keyring = keyring::set(server::identity(), &json).await.is_ok();
    write_file(&SessionFile {
        server: server::identity().to_owned(),
        user: user.clone(),
        in_keyring,
        secrets: (!in_keyring).then_some(secrets),
    })?;
    Ok(in_keyring)
}

/// The remembered session, if there is one.
pub async fn load() -> Option<Saved> {
    let file = read_file()?;
    let secrets = if file.in_keyring {
        let json = Zeroizing::new(keyring::get(server::identity()).await.ok()?);
        serde_json::from_str::<Secrets>(&json).ok()?
    } else {
        file.secrets?
    };
    if secrets.token.is_empty() {
        return None;
    }
    let bytes = Zeroizing::new(B64.decode(&secrets.private_key).ok()?);
    let private_key = Zeroizing::new(<[u8; 32]>::try_from(bytes.as_slice()).ok()?);
    Some(Saved {
        token: secrets.token,
        user: file.user,
        private_key,
    })
}

/// Keeps the remembered account up to date (e.g. a new username), leaving
/// the secrets as they are.
pub fn update_user(user: &Account) {
    if let Some(mut file) = read_file()
        && file.user.id == user.id
    {
        file.user = user.clone();
        let _ = write_file(&file);
    }
}

/// Forgets the remembered session, in the keyring too.
pub async fn forget() {
    if read_file().is_some_and(|f| f.in_keyring) {
        let _ = keyring::delete(server::identity()).await;
    }
    if let Some(path) = path() {
        let _ = std::fs::remove_file(path);
    }
}
