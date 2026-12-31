//! Where the CLI keeps what it remembers: the user's config directory
//! (~/.config/ostrich on Linux, ~/Library/Application Support/ostrich on
//! macOS, %AppData%\ostrich on Windows), the same files the Go CLI kept.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::server;

pub fn dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("ostrich"))
}

/// A user id from the server; it must never name another file.
pub fn is_user_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// "session-<server>.json" and the like: one per server, so a local backend
/// and the real one do not mix.
pub fn per_server(prefix: &str, suffix: &str) -> Option<PathBuf> {
    let hash = Sha256::digest(server::identity().as_bytes());
    Some(dir()?.join(format!("{prefix}-{}{suffix}", hex::encode(&hash[..6]))))
}

/// Writes next to the file and renames, so it is never half written;
/// readable only by the user.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    write_0600(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn write_0600(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_0600(path: &Path, data: &[u8]) -> io::Result<()> {
    std::fs::write(path, data)
}
