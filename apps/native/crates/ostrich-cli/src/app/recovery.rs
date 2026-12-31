//! Recovery through friends, as in the apps and the Go CLI: the user's
//! OstrichID split here among friends ("guardians"), any threshold of whom
//! can give it back to a new device that knows the password, a day after it
//! asks (the user's devices can cancel it meanwhile). Settings shows the
//! guardians, a request going (cancel it if it is not the user) and the
//! friends the user guards (approve their request with the code they read).
//! Logging in with it: recoverlogin.rs.

use ostrich_core::api::ApiError;
use ostrich_core::recovery_api::{self, Guarding, MAX_GUARDIANS, MIN_GUARDIANS, RecoveryStatus};

use super::App;
use super::auth::clean_username;
use crate::text::sanitize;

/// The user's guardians and requests, and the friends they guard.
#[derive(Default)]
pub struct Recovery {
    pub status: Option<RecoveryStatus>,
    pub guarding: Vec<Guarding>,
    pub err: String,
    /// Requests already told about (a toast once each).
    seen: std::collections::HashSet<String>,
}

impl App {
    /// Fetches it; new requests are told in a toast.
    pub(super) fn load_recovery(&mut self) {
        self.with_client(
            |c| async move {
                let status = c.recovery_status().await?;
                let guarding = c.guarding().await?;
                Ok::<_, ApiError>((status, guarding))
            },
            |app, result| match result {
                Err(ApiError::SessionExpired) => app.sign_out("Your session has ended, please log in again"),
                Err(e) => app.recovery.err = super::error_text(&e),
                Ok((status, guarding)) => app.set_recovery(status, guarding),
            },
        );
    }

    pub(super) fn set_recovery(&mut self, status: RecoveryStatus, guarding: Vec<Guarding>) {
        let r = &mut self.recovery;
        r.err.clear();
        let mut toast = None;
        for request in &status.requests {
            if r.seen.insert(request.id.clone()) && toast.is_none() {
                toast = Some((
                    "⚠ Someone is recovering your account with your friends. Not you? Cancel it in Settings → Recovery through friends"
                        .to_owned(),
                    true,
                ));
            }
        }
        for friend in &guarding {
            if let Some(req) = &friend.request
                && !req.approved
                && r.seen.insert(req.id.clone())
                && toast.is_none()
            {
                toast = Some((
                    format!(
                        "@{} asks you to help recover their account: Settings → Recovery through friends",
                        sanitize(&friend.owner.username)
                    ),
                    false,
                ));
            }
        }
        r.status = Some(status);
        r.guarding = guarding;
        if let Some((text, error)) = toast {
            self.show_toast(text, error);
        }
    }

    /// The people typed, as friends with a direct chat: (id, public key).
    pub(super) fn guardians_from(&self, names: &str, needed: &str) -> Result<(Vec<(String, String)>, usize), String> {
        let own = self.own_id().to_owned();
        let mut guardians: Vec<(String, String)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for name in names.split([' ', ',']).map(clean_username).filter(|n| !n.is_empty()) {
            let name = name.to_lowercase();
            if !seen.insert(name.clone()) {
                continue;
            }
            let chat = self
                .chats
                .iter()
                .find(|c| c.kind == "direct" && c.username.eq_ignore_ascii_case(&name) && c.user_id != own)
                .ok_or_else(|| format!("@{}: guardians must be people you have a chat with", sanitize(&name)))?;
            if chat.public_key.is_empty() || chat.blocked {
                return Err(format!(
                    "@{} cannot be a guardian (blocked, or without encryption yet)",
                    sanitize(&name)
                ));
            }
            guardians.push((chat.user_id.clone(), chat.public_key.clone()));
        }
        if !(MIN_GUARDIANS..=MAX_GUARDIANS).contains(&guardians.len()) {
            return Err(format!("choose {MIN_GUARDIANS} to {MAX_GUARDIANS} guardians"));
        }
        let mut threshold = recovery_api::default_threshold(guardians.len());
        if !needed.trim().is_empty() {
            threshold = needed
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| (MIN_GUARDIANS..=guardians.len()).contains(n))
                .ok_or_else(|| format!("the number needed: from {MIN_GUARDIANS} to {}", guardians.len()))?;
        }
        Ok((guardians, threshold))
    }
}
