//! Recovery through friends ("guardians"), as the apps do it (backend
//! recovery.ts): the OstrichID, typed by the user, is split on this device
//! into shares sealed for each guardian; a logged-out device asks with a
//! one-time key, the guardians seal their shares again for it after
//! comparing a code, and after a day the shares give the OstrichID back.
//! Logging in with it then changes the OstrichID (the old one was shared).

use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::{AccountKeys, ApiError, Client, Result, Session, null_default, path_escape};
use crate::crypto::{self, KeyMaterial};
use crate::recovery;

pub const MIN_GUARDIANS: usize = 2;
pub const MAX_GUARDIANS: usize = 10;

/// The default for `total` guardians: more than half of them (3 of 5).
pub fn default_threshold(total: usize) -> usize {
    MIN_GUARDIANS.max(total / 2 + 1)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RecoveryPerson {
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub username: String,
    #[serde(default, deserialize_with = "null_default")]
    pub avatar_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RecoverySetup {
    pub id: String,
    pub threshold: usize,
    #[serde(default)]
    pub created_at: String,
    #[serde(default, deserialize_with = "null_default")]
    pub guardians: Vec<RecoveryPerson>,
}

/// Someone asking to recover this account from a new device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RecoveryRequest {
    pub id: String,
    /// The new device's one-time key; its code is compared with the guardians.
    pub public_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub client: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub ready_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub approvals: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RecoveryStatus {
    #[serde(default)]
    pub setup: Option<RecoverySetup>,
    #[serde(default, deserialize_with = "null_default")]
    pub requests: Vec<RecoveryRequest>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct GuardedRequest {
    pub id: String,
    pub public_key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub client: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub ready_at: String,
    #[serde(default)]
    pub approved: bool,
}

/// A friend whose share this account keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Guarding {
    pub setup_id: String,
    pub threshold: usize,
    pub total: usize,
    pub sealed: String,
    pub sealer_public: String,
    pub owner: RecoveryPerson,
    #[serde(default)]
    pub request: Option<GuardedRequest>,
}

/// A request made from a logged-out device.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct NewRecoveryRequest {
    pub id: String,
    pub secret: String,
    pub user_id: String,
    pub username: String,
    pub ready_at: String,
    pub expires_at: String,
    pub threshold: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SealedShare {
    pub guardian_id: String,
    pub sealed: String,
    pub sealer_public: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RecoveryProgress {
    /// "waiting", "ready", "cancelled", "completed" or "expired".
    pub state: String,
    #[serde(default)]
    pub ready_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub approvals: usize,
    #[serde(default)]
    pub threshold: Option<usize>,
    #[serde(default)]
    pub total: Option<usize>,
    #[serde(default, deserialize_with = "null_default")]
    pub shares: Vec<SealedShare>,
    #[serde(default, deserialize_with = "null_default")]
    pub encrypted_private_key: String,
}

/// Whether a code read aloud is the request key's.
pub fn same_code(typed: &str, public_key: &str) -> bool {
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    recovery::recovery_code(public_key).is_ok_and(|code| digits(typed) == digits(&code))
}

/// The OstrichID from the shares in a ready request, opened with the
/// request's one-time key.
pub fn recovered_id(progress: &RecoveryProgress, request_id: &str, one_time_private: &[u8; 32], threshold: usize) -> Option<String> {
    let context = recovery::request_context(request_id);
    let shares: Vec<Vec<u8>> = progress
        .shares
        .iter()
        .filter_map(|s| recovery::open_for_recovery(one_time_private, &s.sealer_public, &s.sealed, &context).ok())
        .map(|s| s.to_vec())
        .collect();
    let threshold = progress.threshold.unwrap_or(threshold);
    if threshold == 0 || shares.len() < threshold {
        return None;
    }
    recovery::recover_ostrich_id(&shares, threshold, &progress.encrypted_private_key)
}

impl Client {
    pub async fn recovery_status(&self) -> Result<RecoveryStatus> {
        self.get("/api/recovery").await
    }

    /// Splits the OstrichID among the guardians (id and public key each),
    /// replacing any before.
    pub async fn choose_guardians(&self, ostrich_id: &str, guardians: &[(String, String)], threshold: usize) -> Result<RecoveryStatus> {
        let id = crypto::normalize_ostrich_id(ostrich_id).ok_or(ApiError::Crypto(crate::Error::Invalid(
            "An OstrichID has 20 letters and digits, like XXXX-XXXX-XXXX-XXXX-XXXX",
        )))?;
        if !(MIN_GUARDIANS..=MAX_GUARDIANS).contains(&guardians.len()) || !(MIN_GUARDIANS..=guardians.len()).contains(&threshold) {
            return Err(ApiError::Invalid(format!(
                "choose {MIN_GUARDIANS} to {MAX_GUARDIANS} guardians, and how many of them are needed (at least {MIN_GUARDIANS})"
            )));
        }
        let setup_id = crypto::new_message_id();
        let shares = recovery::split_secret_random(id.as_bytes(), guardians.len(), threshold)?;
        let mut sealed = Vec::new();
        for ((guardian, public), share) in guardians.iter().zip(&shares) {
            let (s, p) = recovery::seal_for_recovery(public, share, &recovery::share_context(&setup_id, guardian))?;
            sealed.push(json!({ "guardian_id": guardian, "sealed": s, "sealer_public": p }));
        }
        let body = json!({
            "id": setup_id,
            "threshold": threshold,
            "auth_key": crypto::derive_from_ostrich_id(&id).auth_key,
            "shares": sealed,
        });
        self.request(reqwest::Method::PUT, "/api/recovery", Some(&body)).await
    }

    pub async fn remove_recovery(&self) -> Result<RecoveryStatus> {
        self.request(reqwest::Method::DELETE, "/api/recovery", None).await
    }

    /// "It's not me."
    pub async fn cancel_recovery_request(&self, request_id: &str) -> Result<RecoveryStatus> {
        let path = format!("/api/recovery/requests/{}", path_escape(request_id));
        self.request(reqwest::Method::DELETE, &path, None).await
    }

    pub async fn guarding(&self) -> Result<Vec<Guarding>> {
        #[derive(Deserialize)]
        struct R {
            #[serde(default, deserialize_with = "null_default")]
            guarding: Vec<Guarding>,
        }
        Ok(self.get::<R>("/api/recovery/guarding").await?.guarding)
    }

    /// Helps a friend: once the code they read is their request's, this
    /// account's share is sealed again for the request's key.
    pub async fn approve_recovery(&self, friend: &Guarding, typed_code: &str, own_private: &[u8; 32], own_id: &str) -> Result<()> {
        let Some(request) = &friend.request else {
            return Err(ApiError::Invalid("there is no request to approve".into()));
        };
        if !same_code(typed_code, &request.public_key) {
            return Err(ApiError::Crypto(crate::Error::Invalid(
                "The code does not match. Do not approve: whoever asks may not be your friend, or the request was tampered with.",
            )));
        }
        let share = recovery::open_for_recovery(
            own_private,
            &friend.sealer_public,
            &friend.sealed,
            &recovery::share_context(&friend.setup_id, own_id),
        )?;
        let (sealed, public) = recovery::seal_for_recovery(&request.public_key, &share, &recovery::request_context(&request.id))?;
        let path = format!("/api/recovery/requests/{}/approve", path_escape(&request.id));
        self.post::<Value>(&path, json!({ "sealed": sealed, "sealer_public": public }))
            .await
            .map(drop)
    }

    /// Logged out: asks the guardians, with a one-time public key.
    pub async fn request_recovery(&self, username: &str, password: &str, public_key: &str) -> Result<NewRecoveryRequest> {
        self.post(
            "/api/recovery/requests",
            json!({ "username": username, "password": password, "public_key": public_key }),
        )
        .await
    }

    pub async fn recovery_progress(&self, request_id: &str, secret: &str) -> Result<RecoveryProgress> {
        let path = format!("/api/recovery/requests/{}/status", path_escape(request_id));
        self.post(&path, json!({ "secret": secret })).await
    }

    /// Logs in after a recovery: with the recovered OstrichID, then moves
    /// the account to `new_id` (chosen and kept by the caller before, so a
    /// lost answer does not lose it). If the change already happened, logs
    /// in with `new_id`. The session carries the new OstrichID to show.
    pub async fn login_recovered(&self, username: &str, password: &str, recovered: Option<&str>, new_id: &str) -> Result<Session> {
        let old = match recovered {
            Some(id) => match self.login(username, password, id).await {
                Ok(s) => Some(s),
                // Wrong for this account now: changed by a try whose answer was lost.
                Err(ApiError::Crypto(_) | ApiError::Server { status: 401, .. }) => None,
                Err(e) => return Err(e),
            },
            None => None,
        };
        let Some(old) = old else {
            let mut session = self.login(username, password, new_id).await?;
            session.new_ostrich_id = Some(crypto::format_ostrich_id(new_id));
            return Ok(session);
        };
        let recovered = recovered.unwrap_or_default();
        let old_auth = crypto::derive_from_ostrich_id(recovered).auth_key;
        let material: KeyMaterial = crypto::wrap_account_key(&crypto::derive_from_ostrich_id(new_id), &old.private_key);
        #[derive(Deserialize)]
        struct R {
            #[allow(dead_code)]
            keys: AccountKeys,
        }
        let signed_in = self.clone().with_token(&old.token);
        signed_in
            .post::<R>(
                "/api/auth/ostrich-id",
                json!({ "password": password, "auth_key": old_auth, "keys": material }),
            )
            .await?;
        Ok(Session {
            new_ostrich_id: Some(crypto::format_ostrich_id(new_id)),
            ..old
        })
    }
}
