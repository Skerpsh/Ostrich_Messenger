//! Self-update, as the Go CLI does it: at start, the latest release of the
//! repository is looked up; if it is newer, this system's program is
//! downloaded, checked against the release's SHA256SUMS signed with
//! Ostrich's release key, and put in place of this one, to run from the
//! next start. Where the program's folder is not the user's (a package
//! manager installed it), it only tells. Builds without a release version
//! never update. OSTRICH_NO_UPDATE_CHECK=1 turns the check off,
//! OSTRICH_NO_SELF_UPDATE=1 only tells.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ostrich_core::release;
use sha2::{Digest as _, Sha256};

/// This build's version: the release tag's, set by the release build
/// (OSTRICH_VERSION=v1.6.0); "dev" otherwise.
pub fn version() -> &'static str {
    option_env!("OSTRICH_VERSION").unwrap_or("dev")
}

const RELEASES: &str = "https://github.com/Skerpsh/Ostrich_Messenger/releases/latest";
/// The largest program accepted.
const MAX_BYTES: usize = 200 << 20;

/// This system's file in the release of `tag`, with the Go CLI's names
/// (v1.6.0 → ostrich-linux-amd64-1.6.0).
pub fn release_file(tag: &str) -> Option<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let ext = if os == "windows" { ".exe" } else { "" };
    Some(format!("ostrich-{os}-{arch}-{}{ext}", tag.strip_prefix('v').unwrap_or(tag)))
}

pub enum Outcome {
    Updated(String),
    /// Out, but to be updated by the package manager.
    ByPackageManager(String),
    /// Out, and not put in place here: where to get it.
    Out(String),
}

/// What happened, if there is a newer release.
pub async fn check() -> Option<Outcome> {
    let exe = std::env::current_exe().ok().and_then(|e| e.canonicalize().ok())?;
    if cfg!(windows) {
        let _ = std::fs::remove_file(old_of(&exe));
    }
    if version() == "dev" || std::env::var_os("OSTRICH_NO_UPDATE_CHECK").is_some() {
        return None;
    }
    let client = release::client(&format!("Ostrich-CLI/{}", version()), crate::server::proxy())?;
    let tag = release::latest_tag(&client).await.ok()?;
    if !release::newer(&tag, version()) {
        return None;
    }
    if std::env::var_os("OSTRICH_NO_SELF_UPDATE").is_some() {
        return Some(Outcome::Out(tag));
    }
    Some(match replace(&client, &exe, &tag).await {
        Ok(()) => Outcome::Updated(tag),
        Err(None) => Outcome::ByPackageManager(tag),
        Err(Some(_)) => Outcome::Out(tag),
    })
}

pub fn told(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Updated(tag) => format!("Updated to Ostrich {tag}: it runs from the next start"),
        Outcome::ByPackageManager(tag) => format!("Ostrich {tag} is out: update it with your package manager"),
        Outcome::Out(tag) => format!("Ostrich {tag} is out: {RELEASES}"),
    }
}

fn old_of(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// Puts the release's program at `exe`; `Err(None)` where its folder is
/// not writable.
async fn replace(client: &reqwest::Client, exe: &Path, tag: &str) -> Result<(), Option<String>> {
    let dir = exe.parent().ok_or(None)?;
    // Whether the folder is the user's to write.
    let probe = dir.join(format!(".ostrich-update-{}", std::process::id()));
    std::fs::File::create(&probe).map_err(|_| None)?;
    let _ = std::fs::remove_file(&probe);

    let name = release_file(tag).ok_or_else(|| Some("no release for this system".to_owned()))?;
    let want = release::signed_hash(client, tag, &name).await.map_err(|e| Some(e.to_string()))?;
    let mut response = client
        .get(release::download_url(tag, &name))
        .send()
        .await
        .map_err(|e| Some(e.to_string()))?;
    if !response.status().is_success() {
        return Err(Some(format!("could not load {name} ({})", response.status().as_u16())));
    }
    let mut data = Vec::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), response.chunk())
        .await
        .map_err(|_| Some("the download stalled".to_owned()))?
        .map_err(|e| Some(e.to_string()))?
    {
        data.extend_from_slice(&chunk);
        if data.len() > MAX_BYTES {
            return Err(Some("the download is too large".into()));
        }
    }
    if hex::encode(Sha256::digest(&data)) != want {
        return Err(Some(release::UpdateError::Mismatch.to_string()));
    }
    put_in_place(exe, &data).map_err(|e| Some(e.to_string()))
}

/// Next to it first, then renamed, so it is never half written. Windows
/// cannot write over a running program, but can rename it.
fn put_in_place(exe: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut next = exe.as_os_str().to_owned();
    next.push(".new");
    let next = PathBuf::from(next);
    std::fs::write(&next, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o755))?;
    }
    if cfg!(windows) {
        let old = old_of(exe);
        let _ = std::fs::remove_file(&old);
        if let Err(e) = std::fs::rename(exe, &old) {
            let _ = std::fs::remove_file(&next);
            return Err(e);
        }
    }
    std::fs::rename(&next, exe).inspect_err(|_| {
        let _ = std::fs::remove_file(&next);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_the_go_cli() {
        let name = release_file("v1.6.0").unwrap();
        assert!(name.starts_with("ostrich-") && name.contains("-1.6.0"), "{name}");
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(name, "ostrich-linux-amd64-1.6.0");
        assert_eq!(version(), "dev");
    }

    #[test]
    fn replaces_a_file() {
        let dir = std::env::temp_dir().join(format!("ostrich-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("ostrich");
        std::fs::write(&exe, b"old").unwrap();
        put_in_place(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
