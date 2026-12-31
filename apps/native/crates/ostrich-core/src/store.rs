//! What the native clients keep on this device: one folder of small records,
//! each encrypted with a device key (XChaCha20-Poly1305, its name as AAD), and
//! named by a hash so the names say nothing either. The device key itself
//! lives in the system's keyring (Windows Credential Manager, Secret Service
//! on Linux), not next to the files.
//!
//! Wiping (the wipe PIN, too many wrong PINs, logging out) forgets the device
//! key first, which makes every record unreadable at once, then deletes the
//! folder: nothing of Ostrich stays here.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::Error;
use crate::crypto::{open, random_bytes, seal, sha256};
use crate::lock::LockStore;

const RECORD_AAD: &str = "ostrich/v1 local record";
const SUFFIX: &str = "rec";

pub type DeviceKey = Zeroizing<[u8; 32]>;

pub fn new_device_key() -> DeviceKey {
    Zeroizing::new(random_bytes())
}

pub struct LocalStore {
    dir: PathBuf,
    key: DeviceKey,
}

fn io(e: std::io::Error) -> Error {
    Error::Storage(e.to_string())
}

impl LocalStore {
    /// Opens (and makes, readable only by this user) the folder.
    pub fn open(dir: &Path, key: DeviceKey) -> Result<Self, Error> {
        fs::create_dir_all(dir).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(io)?;
        }
        Ok(Self { dir: dir.to_owned(), key })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_of(&self, name: &str) -> PathBuf {
        let mut input = self.key.to_vec();
        input.extend_from_slice(name.as_bytes());
        self.dir.join(format!("{}.{SUFFIX}", hex::encode(&sha256(&input)[..16])))
    }

    fn aad(name: &str) -> Vec<u8> {
        format!("{RECORD_AAD}\0{name}").into_bytes()
    }

    pub fn read(&self, name: &str) -> Option<Zeroizing<Vec<u8>>> {
        let data = fs::read(self.path_of(name)).ok()?;
        open(self.key.as_ref(), &Self::aad(name), &data).map(Zeroizing::new)
    }

    pub fn read_string(&self, name: &str) -> Option<String> {
        self.read(name).and_then(|bytes| String::from_utf8(bytes.to_vec()).ok())
    }

    /// Writes atomically: a crash leaves the old record or the new one.
    pub fn write(&self, name: &str, value: &[u8]) -> Result<(), Error> {
        let sealed = seal(self.key.as_ref(), &Self::aad(name), value);
        let path = self.path_of(name);
        let tmp = path.with_extension("tmp");
        {
            let mut file = fs::File::create(&tmp).map_err(io)?;
            file.write_all(&sealed).map_err(io)?;
            file.sync_all().map_err(io)?;
        }
        fs::rename(&tmp, &path).map_err(io)
    }

    pub fn remove(&self, name: &str) -> Result<(), Error> {
        match fs::remove_file(self.path_of(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
            _ => Ok(()),
        }
    }

    /// Deletes every record. The caller forgets the device key in the keyring
    /// first; then the records could not be read even if a copy survived.
    pub fn wipe(self) -> Result<(), Error> {
        let Self { dir, key } = self;
        drop(key);
        match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
            _ => Ok(()),
        }
    }
}

impl LockStore for LocalStore {
    fn get(&self, key: &str) -> Option<String> {
        self.read_string(key)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), Error> {
        self.write(key, value.as_bytes())
    }

    fn remove(&mut self, key: &str) -> Result<(), Error> {
        LocalStore::remove(self, key)
    }
}

impl LockStore for std::sync::Arc<LocalStore> {
    fn get(&self, key: &str) -> Option<String> {
        self.read_string(key)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), Error> {
        self.write(key, value.as_bytes())
    }

    fn remove(&mut self, key: &str) -> Result<(), Error> {
        LocalStore::remove(self, key)
    }
}

impl LockStore for &LocalStore {
    fn get(&self, key: &str) -> Option<String> {
        self.read_string(key)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), Error> {
        self.write(key, value.as_bytes())
    }

    fn remove(&mut self, key: &str) -> Result<(), Error> {
        LocalStore::remove(self, key)
    }
}
