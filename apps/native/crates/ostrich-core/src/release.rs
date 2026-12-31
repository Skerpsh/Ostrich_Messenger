//! Releases and updates: which release is newer, and whether a download is
//! one that Ostrich released. release.yml signs each release's SHA256SUMS
//! with Ostrich's release key (Ed25519); a file counts only when that list
//! is signed and names it with its hash, as `apps/cli/version.go` and
//! `apps/desktop/verify-update.js` check it.

use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use sha2::{Digest as _, Sha256};

/// The same key as `releasePublicKey` in apps/cli/version.go and
/// `RELEASE_PUBLIC_KEY` in apps/desktop/verify-update.js.
pub const RELEASE_PUBLIC_KEY: &str = "Zn7AoRPQh0TtFNiJOCnLELZeCeqp74kjK7pdEST9+Wk=";

pub const REPOSITORY: &str = "Skerpsh/Ostrich_Messenger";

/// "v1.2.3" or "1.2.3" ("1.2.3-beta" counts as 1.2.3); None for anything else.
pub fn version_parts(version: &str) -> Option<[u64; 3]> {
    let mut parts = [0; 3];
    let mut fields = version.strip_prefix('v').unwrap_or(version).split('.');
    for part in &mut parts {
        let field = fields.next()?;
        *part = field.split('-').next()?.parse().ok()?;
    }
    fields.next().is_none().then_some(parts)
}

/// Whether version `a` is newer than `b`; false when either is not a version.
pub fn newer(a: &str, b: &str) -> bool {
    matches!((version_parts(a), version_parts(b)), (Some(a), Some(b)) if a > b)
}

/// Whether `signature` is the release key's over `sums`.
pub fn signature_valid(sums: &[u8], signature: &[u8], public_key: &str) -> bool {
    let Some(key) = crate::crypto::unb64(public_key).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
        return false;
    };
    let (Ok(key), Ok(signature)) = (VerifyingKey::from_bytes(&key), Signature::from_slice(signature)) else {
        return false;
    };
    key.verify(sums, &signature).is_ok()
}

/// The hash SHA256SUMS lists for a file name.
pub fn listed_hash<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let (hash, file) = (fields.next()?, fields.next()?);
        (file.trim_start_matches('*') == name && fields.next().is_none()).then_some(hash)
    })
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// The download address of a release's file.
pub fn download_url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{name}")
}

#[cfg(feature = "net")]
pub use net::*;

#[cfg(feature = "net")]
mod net {
    use std::time::Duration;

    use super::*;

    #[derive(Debug, thiserror::Error)]
    pub enum UpdateError {
        #[error("no network ({0})")]
        Network(String),
        #[error("could not load {0} ({1})")]
        Status(String, u16),
        #[error("SHA256SUMS is not signed by Ostrich's release key")]
        Unsigned,
        #[error("the release has no {0}")]
        NotListed(String),
        #[error("the download does not match SHA256SUMS")]
        Mismatch,
    }

    /// The client for GitHub's releases; `proxy`: Tor's in Tor mode (see
    /// [`crate::tor`]). None if the proxy is not one reqwest can use, so
    /// that nothing goes around it.
    pub fn client(user_agent: &str, proxy: Option<&str>) -> Option<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(20));
        if let Some(proxy) = proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy).ok()?);
        }
        builder.build().ok()
    }

    /// The tag of the latest release ("v1.6.0").
    pub async fn latest_tag(client: &reqwest::Client) -> Result<String, UpdateError> {
        #[derive(serde::Deserialize)]
        struct Release {
            tag_name: String,
        }
        let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
        let response = client
            .get(&url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(UpdateError::Status("the latest release".into(), response.status().as_u16()));
        }
        let release: Release = response.json().await.map_err(|e| UpdateError::Network(e.to_string()))?;
        Ok(release.tag_name)
    }

    async fn small(client: &reqwest::Client, tag: &str, name: &str) -> Result<Vec<u8>, UpdateError> {
        let response = client
            .get(download_url(tag, name))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(UpdateError::Status(name.into(), response.status().as_u16()));
        }
        let body = response.bytes().await.map_err(|e| UpdateError::Network(e.to_string()))?;
        Ok(body.to_vec())
    }

    /// The hash that the release's signed SHA256SUMS gives for `name`.
    pub async fn signed_hash(client: &reqwest::Client, tag: &str, name: &str) -> Result<String, UpdateError> {
        let sums = small(client, tag, "SHA256SUMS").await?;
        let signature = small(client, tag, "SHA256SUMS.sig").await?;
        if !signature_valid(&sums, &signature, RELEASE_PUBLIC_KEY) {
            return Err(UpdateError::Unsigned);
        }
        listed_hash(&String::from_utf8_lossy(&sums), name)
            .map(str::to_owned)
            .ok_or_else(|| UpdateError::NotListed(name.into()))
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    #[test]
    fn versions() {
        assert!(newer("v1.6.0", "1.5.24"));
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("v1.5.24", "1.5.24"));
        assert!(!newer("1.5.23", "1.5.24"));
        assert!(newer("2.0.0-beta", "1.9.0"));
        assert!(!newer("dev", "1.0.0"));
        assert!(!newer("1.2", "1.0.0"));
        assert!(!newer("1.2.3.4", "1.0.0"));
    }

    #[test]
    fn signatures_and_lists() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = crate::crypto::b64(key.verifying_key().as_bytes());
        let sums = format!(
            "{}  Ostrich-Linux-1.6.0.deb\n{} *Ostrich-Windows-Setup-1.6.0.exe\n",
            sha256_hex(b"deb"),
            sha256_hex(b"exe")
        );
        let signature = key.sign(sums.as_bytes()).to_bytes();
        assert!(signature_valid(sums.as_bytes(), &signature, &public));
        assert!(!signature_valid(b"changed", &signature, &public));
        assert!(!signature_valid(sums.as_bytes(), &signature, RELEASE_PUBLIC_KEY));
        assert!(!signature_valid(sums.as_bytes(), &signature[..10], &public));
        assert_eq!(listed_hash(&sums, "Ostrich-Linux-1.6.0.deb"), Some(sha256_hex(b"deb").as_str()));
        assert_eq!(
            listed_hash(&sums, "Ostrich-Windows-Setup-1.6.0.exe"),
            Some(sha256_hex(b"exe").as_str())
        );
        assert_eq!(listed_hash(&sums, "Ostrich-Linux-1.5.0.deb"), None);
    }

    /// The key is the CLI's and the Electron app's.
    #[test]
    fn same_key_as_the_other_clients() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../");
        let go = std::fs::read_to_string(format!("{root}cli/version.go")).unwrap();
        let js = std::fs::read_to_string(format!("{root}desktop/verify-update.js")).unwrap();
        assert!(go.contains(RELEASE_PUBLIC_KEY));
        assert!(js.contains(RELEASE_PUBLIC_KEY));
    }
}
