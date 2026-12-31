//! The Electron app's data on this device, read once when this app first
//! starts after the update that replaced it (docs/native-clients.md,
//! "Moving users from the Electron app"). Its profile is never changed
//! while it is read: the database is read from a copy. It is removed only
//! once the session it held has been checked with the server.
//!
//! What it keeps is in its Local Storage (a LevelDB database) for the origin
//! `app://ostrich`. Values written while the system offered a keyring are
//! sealed with Electron's `safeStorage` ("\u{1}sealed:" and base64):
//! - Windows: "v10", AES-256-GCM; the key is in `Local State`, protected
//!   with DPAPI for the same Windows user;
//! - Linux: "v11", AES-128-CBC; the key is derived from the password the
//!   keyring keeps as "Chromium Safe Storage" for the application "Ostrich".
//!
//! Without a keyring the values are plain text.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ostrich_core::crypto;

const ORIGIN: &[u8] = b"_app://ostrich\x00";
const SEALED: &str = "\u{1}sealed:";

/// The Electron app's profile folder.
pub struct OldApp {
    dir: PathBuf,
}

/// Where the Electron app keeps its profile: `%APPDATA%\Ostrich` on
/// Windows, `~/.config/Ostrich` on Linux.
fn profile_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Ostrich"))
    }
    #[cfg(not(windows))]
    {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(config.join("Ostrich"))
    }
}

/// The Electron app's Tor mode setting (main.js), in its profile.
pub fn tor_file() -> Option<PathBuf> {
    profile_dir().map(|d| d.join("tor.json"))
}

/// The Electron app's profile, if it left one with data.
pub fn find() -> Option<OldApp> {
    let dir = profile_dir()?;
    dir.join("Local Storage")
        .join("leveldb")
        .join("CURRENT")
        .is_file()
        .then_some(OldApp { dir })
}

impl OldApp {
    /// Its Local Storage for the app, as written (sealed values still
    /// sealed).
    pub fn storage(&self) -> Result<BTreeMap<String, String>, String> {
        let from = self.dir.join("Local Storage").join("leveldb");
        // A copy, so that opening it changes nothing in the profile.
        let copy = std::env::temp_dir().join(format!("ostrich-move-{}", crypto::new_message_id()));
        let result = copy_dir(&from, &copy).and_then(|()| read_leveldb(&copy));
        let _ = std::fs::remove_dir_all(&copy);
        result
    }

    /// What opens its sealed values, if the system still has the key.
    pub fn unsealer(&self) -> Unsealer {
        Unsealer { key: self.key() }
    }

    #[cfg(windows)]
    fn key(&self) -> Option<Key> {
        let state: serde_json::Value = serde_json::from_slice(&std::fs::read(self.dir.join("Local State")).ok()?).ok()?;
        let wrapped = crypto::unb64(state.pointer("/os_crypt/encrypted_key")?.as_str()?).ok()?;
        let key = dpapi::unprotect(wrapped.strip_prefix(b"DPAPI")?)?;
        Some(Key::V10(key.try_into().ok()?))
    }

    #[cfg(not(windows))]
    fn key(&self) -> Option<Key> {
        let password = keyring_password(false)?;
        let mut key = [0u8; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&password, b"saltysalt", 1, &mut key);
        Some(Key::V11(key))
    }

    /// Removes the profile, and on Linux the key the keyring kept for it.
    pub fn remove(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        #[cfg(not(windows))]
        keyring_password(true);
    }
}

pub enum Key {
    #[cfg_attr(not(windows), allow(dead_code))]
    V10([u8; 32]),
    #[cfg_attr(windows, allow(dead_code))]
    V11([u8; 16]),
}

pub struct Unsealer {
    key: Option<Key>,
}

impl Unsealer {
    /// A value as the app reads it: opened if sealed, `None` if it cannot
    /// be.
    pub fn open(&self, value: &str) -> Option<String> {
        let Some(sealed) = value.strip_prefix(SEALED) else {
            return Some(value.to_owned());
        };
        let blob = crypto::unb64(sealed).ok()?;
        String::from_utf8(unseal(self.key.as_ref()?, &blob)?).ok()
    }
}

fn unseal(key: &Key, blob: &[u8]) -> Option<Vec<u8>> {
    match (key, blob.get(..3)?) {
        (Key::V11(key), b"v11") => {
            use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
            cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
                .decrypt_padded_vec_mut::<Pkcs7>(&blob[3..])
                .ok()
        }
        (Key::V10(key), b"v10") => {
            use aes_gcm::aead::{Aead, KeyInit};
            let nonce = aes_gcm::Nonce::from_slice(blob.get(3..15)?);
            aes_gcm::Aes256Gcm::new(key.into()).decrypt(nonce, &blob[15..]).ok()
        }
        _ => None,
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        // The lock file is the running app's; the copy needs none.
        if entry.file_name() == "LOCK" || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        std::fs::copy(entry.path(), to.join(entry.file_name())).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn read_leveldb(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    use rusty_leveldb::{DB, LdbIterator, Options};
    let options = Options {
        create_if_missing: false,
        ..Options::default()
    };
    let mut db = DB::open(dir, options).map_err(|e| e.to_string())?;
    let mut iter = db.new_iter().map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    while let Some((key, value)) = iter.next() {
        if let (Some(key), Some(value)) = (key.strip_prefix(ORIGIN).and_then(decode), decode(&value)) {
            out.insert(key, value);
        }
    }
    Ok(out)
}

/// Chromium's Local Storage strings: a first byte 1 for Latin-1, 0 for
/// UTF-16 (little-endian).
fn decode(bytes: &[u8]) -> Option<String> {
    match bytes.split_first()? {
        (1, rest) => Some(rest.iter().map(|&b| char::from(b)).collect()),
        (0, rest) if rest.len() % 2 == 0 => {
            String::from_utf16(&rest.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect::<Vec<_>>()).ok()
        }
        _ => None,
    }
}

/// The password the keyring keeps for the Electron app's sealed values;
/// with `delete`, the entry is removed instead. The Secret Service client
/// runs on its own thread and runtime (as the keyring calls in secrets.rs).
#[cfg(not(windows))]
fn keyring_password(delete: bool) -> Option<Vec<u8>> {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        rt.block_on(async {
            use secret_service::{EncryptionType, SecretService};
            let ss = SecretService::connect(EncryptionType::Dh).await.ok()?;
            let attributes =
                std::collections::HashMap::from([("xdg:schema", "chrome_libsecret_os_crypt_password_v2"), ("application", "Ostrich")]);
            let found = ss.search_items(attributes).await.ok()?;
            let mut password = None;
            for item in found.unlocked.iter().chain(&found.locked) {
                if delete {
                    let _ = item.delete().await;
                } else if password.is_none() {
                    let _ = item.unlock().await;
                    password = item.get_secret().await.ok();
                }
            }
            password
        })
    })
    .join()
    .ok()
    .flatten()
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    /// Data protected for this Windows user.
    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len()).ok()?,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: the input blob points at `data` for the call; the output
        // is allocated by Windows, copied, then freed with LocalFree.
        unsafe {
            if CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut output,
            ) == 0
            {
                return None;
            }
            let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Some(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_as_chromium_keeps_them() {
        assert_eq!(decode(b"\x01ostrich-token").as_deref(), Some("ostrich-token"));
        assert_eq!(decode(b"\x00h\x00i\x00").as_deref(), Some("hi"));
        assert_eq!(decode(b"\x02x"), None);
    }

    #[test]
    fn linux_sealed_values_open() {
        // Sealed by Electron 44 with the keyring password below.
        let mut key = [0u8; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(b"Omvrf58H0p7rtUlPlNXAHQ==", b"saltysalt", 1, &mut key);
        let opener = Unsealer { key: Some(Key::V11(key)) };
        assert_eq!(
            opener
                .open("\u{1}sealed:djExJz1SWCkxrrnkWmAh4AzSG75wwcUZguOUu0f6Xr4C8xU=")
                .as_deref(),
            Some(r#"{"count":0,"until":0}"#)
        );
        assert_eq!(opener.open("plain").as_deref(), Some("plain"));
        assert_eq!(opener.open("\u{1}sealed:bm90IHNlYWxlZA=="), None);
    }

    #[test]
    fn windows_sealed_values_open() {
        use aes_gcm::aead::{Aead, KeyInit};
        let key = [7u8; 32];
        let nonce = [9u8; 12];
        let mut blob = b"v10".to_vec();
        blob.extend_from_slice(&nonce);
        blob.extend(
            aes_gcm::Aes256Gcm::new(&key.into())
                .encrypt(aes_gcm::Nonce::from_slice(&nonce), b"secret".as_ref())
                .unwrap(),
        );
        let sealed = format!("{SEALED}{}", crypto::b64(&blob));
        assert_eq!(Unsealer { key: Some(Key::V10(key)) }.open(&sealed).as_deref(), Some("secret"));
    }
}
