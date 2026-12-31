//! The system keyring, read and written as the Go CLI did (go-keyring), so
//! a session remembered by it carries over: Secret Service (GNOME Keyring,
//! KWallet) on Linux, the Keychain on macOS, the Credential Manager on
//! Windows. A locked keyring may wait for the user to unlock it in a
//! dialog: every call gives up after a while.

use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

pub const SERVICE: &str = "Ostrich CLI";

#[derive(Debug)]
pub struct Unavailable(pub String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

async fn bounded<T>(work: impl Future<Output = Result<T, Unavailable>>) -> Result<T, Unavailable> {
    tokio::time::timeout(TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err(Unavailable("the system keyring did not answer".into())))
}

pub async fn get(user: &str) -> Result<String, Unavailable> {
    bounded(imp::get(user)).await
}

pub async fn set(user: &str, secret: &str) -> Result<(), Unavailable> {
    bounded(imp::set(user, secret)).await
}

pub async fn delete(user: &str) -> Result<(), Unavailable> {
    bounded(imp::delete(user)).await
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;

    use secret_service::{EncryptionType, SecretService};

    use super::{SERVICE, Unavailable};

    fn fail(e: impl std::fmt::Display) -> Unavailable {
        Unavailable(e.to_string())
    }

    // go-keyring's item: these two attributes, its label, plain text.
    fn attributes(user: &str) -> HashMap<&str, &str> {
        HashMap::from([("username", user), ("service", SERVICE)])
    }

    pub async fn get(user: &str) -> Result<String, Unavailable> {
        let ss = SecretService::connect(EncryptionType::Dh).await.map_err(fail)?;
        let found = ss.search_items(attributes(user)).await.map_err(fail)?;
        let item = found
            .unlocked
            .into_iter()
            .chain(found.locked)
            .next()
            .ok_or_else(|| Unavailable("not in the keyring".into()))?;
        item.ensure_unlocked().await.map_err(fail)?;
        let secret = item.get_secret().await.map_err(fail)?;
        String::from_utf8(secret).map_err(fail)
    }

    pub async fn set(user: &str, secret: &str) -> Result<(), Unavailable> {
        let ss = SecretService::connect(EncryptionType::Dh).await.map_err(fail)?;
        let collection = ss.get_default_collection().await.map_err(fail)?;
        collection.ensure_unlocked().await.map_err(fail)?;
        let label = format!("Password for '{user}' on '{SERVICE}'");
        collection
            .create_item(&label, attributes(user), secret.as_bytes(), true, "text/plain")
            .await
            .map_err(fail)?;
        Ok(())
    }

    pub async fn delete(user: &str) -> Result<(), Unavailable> {
        let ss = SecretService::connect(EncryptionType::Dh).await.map_err(fail)?;
        let found = ss.search_items(attributes(user)).await.map_err(fail)?;
        for item in found.unlocked.iter().chain(&found.locked) {
            let _ = item.delete().await;
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", windows))]
mod imp {
    use super::{SERVICE, Unavailable};

    fn fail(e: impl std::fmt::Display) -> Unavailable {
        Unavailable(e.to_string())
    }

    // go-keyring names the Windows credential "service:user".
    fn entry(user: &str) -> Result<keyring::Entry, Unavailable> {
        #[cfg(windows)]
        return keyring::Entry::new_with_target(&format!("{SERVICE}:{user}"), SERVICE, user).map_err(fail);
        #[cfg(not(windows))]
        return keyring::Entry::new(SERVICE, user).map_err(fail);
    }

    // go-keyring keeps a macOS password as base64 behind this.
    #[cfg(target_os = "macos")]
    const BASE64: &str = "go-keyring-base64:";
    #[cfg(target_os = "macos")]
    const HEX: &str = "go-keyring-encoded:";

    async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Unavailable> + Send + 'static) -> Result<T, Unavailable> {
        tokio::task::spawn_blocking(work).await.map_err(fail)?
    }

    pub async fn get(user: &str) -> Result<String, Unavailable> {
        let user = user.to_owned();
        blocking(move || {
            let secret = entry(&user)?.get_secret().map_err(fail)?;
            let text = String::from_utf8(secret).map_err(fail)?;
            #[cfg(target_os = "macos")]
            {
                use base64::Engine as _;
                let text = text.trim();
                let bytes = if let Some(encoded) = text.strip_prefix(BASE64) {
                    Some(base64::engine::general_purpose::STANDARD.decode(encoded).map_err(fail)?)
                } else if let Some(encoded) = text.strip_prefix(HEX) {
                    Some(hex::decode(encoded).map_err(fail)?)
                } else {
                    None
                };
                if let Some(bytes) = bytes {
                    return String::from_utf8(bytes).map_err(fail);
                }
            }
            Ok(text)
        })
        .await
    }

    pub async fn set(user: &str, secret: &str) -> Result<(), Unavailable> {
        let (user, secret) = (user.to_owned(), secret.to_owned());
        blocking(move || {
            #[cfg(target_os = "macos")]
            let secret = {
                use base64::Engine as _;
                format!("{BASE64}{}", base64::engine::general_purpose::STANDARD.encode(secret))
            };
            entry(&user)?.set_secret(secret.as_bytes()).map_err(fail)
        })
        .await
    }

    pub async fn delete(user: &str) -> Result<(), Unavailable> {
        let user = user.to_owned();
        blocking(move || match entry(&user)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(fail(e)),
        })
        .await
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use super::Unavailable;

    pub async fn get(_: &str) -> Result<String, Unavailable> {
        Err(Unavailable("no system keyring".into()))
    }
    pub async fn set(_: &str, _: &str) -> Result<(), Unavailable> {
        Err(Unavailable("no system keyring".into()))
    }
    pub async fn delete(_: &str) -> Result<(), Unavailable> {
        Ok(())
    }
}
