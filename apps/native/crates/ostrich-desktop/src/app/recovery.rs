//! Recovery through friends in the app: choosing guardians and answering
//! requests (Settings), helping friends who ask, and, logged out, asking
//! the guardians and logging in with what they give back (recovery_api in
//! the core does the cryptography).

use ostrich_core::fake::{FakePerson, FakeRecovery};
use std::time::Duration;

use ostrich_core::api::{ApiError, Client};
use ostrich_core::crypto;
use ostrich_core::recovery::recovery_code;
use ostrich_core::recovery_api::{self, Guarding, NewRecoveryRequest, RecoveryStatus};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::{Controller, client_config, error_text};
use crate::{ChatChoice, FriendItem, Recovery, RequestItem, view};

const POLL: Duration = Duration::from_secs(5);
/// What a logged-out device keeps while it waits (a day): not the password.
const SAVED_KEY: &str = "recovery-request";

#[derive(Serialize, Deserialize)]
struct SavedRecovery {
    request: NewRecoveryRequest,
    /// The one-time key the guardians seal their shares for (base64).
    private_key: String,
    public_key: String,
    /// The new OstrichID, made before it is sent, so a lost answer does
    /// not lose it.
    new_id: Option<String>,
}

/// Set once the account was recovered on this device, until guardians are
/// chosen again (features/recovery/saved.ts).
pub(super) const RECOVERED_KEY: &str = "ostrich-recovered";

fn when(iso: &str) -> String {
    ostrich_core::show::full_date_time(iso)
}

impl Controller {
    pub(super) fn wire_recovery(&self, w: &crate::AppWindow) {
        let r = w.global::<Recovery>();
        let c = self.clone();
        r.on_toggle(move |id| c.toggle_guardian(id.to_string()));
        let c = self.clone();
        r.on_save(move |id, threshold| c.save_guardians(id.to_string(), threshold.max(0) as usize));
        let c = self.clone();
        r.on_remove(move || {
            // Opened with the duress PIN: only the made-up guardians go.
            if let Some(fake) = c.change_fake(|fake| fake.recovery = None) {
                return c.show_recovery(fake.recovery_status());
            }
            c.recovery_call(|acc| async move { acc.client.remove_recovery().await })
        });
        let c = self.clone();
        r.on_not_me(move |id| {
            let id = id.to_string();
            c.recovery_call(move |acc| async move { acc.client.cancel_recovery_request(&id).await })
        });
        let c = self.clone();
        r.on_approve(move |setup, code| c.approve_friend(setup.to_string(), code.to_string()));
        let c = self.clone();
        r.on_ask(move |user, password| c.ask_guardians(user.to_string(), password.to_string()));
        let c = self.clone();
        r.on_finish(move |password| c.finish_recovery(password.to_string()));
        let c = self.clone();
        r.on_forget(move || c.forget_recovery());
        let c = self.clone();
        r.on_show(move |screen| {
            c.ui(move |w| {
                w.set_error("".into());
                w.set_screen(screen);
            })
        });
    }

    // --- Settings: this account's guardians ---

    pub(super) fn load_recovery(&self) {
        // Opened with the duress PIN: made-up guardians, no requests, no
        // friends to help.
        if let Some(fake) = self.fake() {
            self.recovery_notice(String::new());
            self.show_recovery(fake.recovery_status());
            return self.show_friends(Vec::new());
        }
        let Some(acc) = self.client() else { return };
        self.recovery_notice(String::new());
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.recovery_status().await {
                Ok(status) => c.show_recovery(status),
                Err(e) => c.recovery_notice(error_text(&e)),
            }
            if let Ok(friends) = acc.client.guarding().await {
                c.show_friends(friends);
            }
        });
    }

    /// Over the chats list (RecoveryBanner): someone is recovering the
    /// account, a friend asks for help, or the guardians are to be chosen
    /// again.
    fn render_recovery_banner(&self) {
        let recovered = self.store.read_string(RECOVERED_KEY).is_some();
        let shown = {
            let s = self.state.lock().unwrap();
            let status = s.recovery_status.as_ref();
            let asking = s.guarding.iter().find(|f| f.request.as_ref().is_some_and(|r| !r.approved));
            if let Some(r) = status.and_then(|st| st.requests.first()) {
                Some((
                    format!("request:{}", r.id),
                    true,
                    format!(
                        "Someone is recovering your account with your friends: they get in after {}. Not you? Tap to cancel it.",
                        when(&r.ready_at)
                    ),
                ))
            } else if let Some(f) = asking {
                Some((
                    format!("asking:{}", f.request.as_ref().map(|r| r.id.as_str()).unwrap_or_default()),
                    false,
                    format!(
                        "@{} asks you to help recover their account. Tap to check their code.",
                        f.owner.username
                    ),
                ))
            } else if recovered && status.is_some_and(|st| st.setup.is_none()) {
                Some((
                    "again".to_owned(),
                    false,
                    "You have a new OstrichID, so your guardians were reset. Tap to choose them again.".to_owned(),
                ))
            } else {
                None
            }
        };
        self.ui(move |w| {
            let r = w.global::<Recovery>();
            let (key, danger, text) = shown.unwrap_or_default();
            r.set_banner_key(key.into());
            r.set_banner_danger(danger);
            r.set_banner(text.into());
        });
    }

    fn recovery_notice(&self, text: String) {
        self.ui(move |w| w.global::<Recovery>().set_notice(text.into()));
    }

    fn show_recovery(&self, status: RecoveryStatus) {
        if status.setup.is_some() {
            let _ = self.store.remove(RECOVERED_KEY);
        }
        self.state.lock().unwrap().recovery_status = Some(status.clone());
        self.render_recovery_banner();
        let summary = match &status.setup {
            Some(setup) => format!(
                "On: any {} of your {} guardians can help you back in.",
                setup.threshold,
                setup.guardians.len()
            ),
            None => "Off: without your OstrichID, only a device that is logged in can let you in again.".to_owned(),
        };
        let needed = status.setup.as_ref().map(|s| s.threshold.to_string()).unwrap_or_else(|| "?".into());
        let requests: Vec<RequestItem> = status
            .requests
            .iter()
            .map(|r| RequestItem {
                id: r.id.clone().into(),
                text: format!(
                    "Asked on {} from {}, with your password. {} of {needed} guardians have approved; they can get in after {}. If it is not you, cancel it and change your password.",
                    when(&r.created_at),
                    if r.client == "cli" { "the CLI" } else { r.client.as_str() },
                    r.approvals,
                    when(&r.ready_at),
                )
                .into(),
            })
            .collect();
        let person = |id: &str, username: &str, avatar_id: &str, picked: bool| ChatChoice {
            id: id.into(),
            title: format!("@{username}").into(),
            initial: view::initial_of(username).into(),
            avatar_id: avatar_id.into(),
            picked,
            ..Default::default()
        };
        let guardians: Vec<ChatChoice> = status
            .setup
            .as_ref()
            .map(|s| s.guardians.iter().map(|g| person(&g.id, &g.username, &g.avatar_id, true)).collect())
            .unwrap_or_default();
        let threshold = status.setup.as_ref().map(|s| s.threshold).unwrap_or(0);
        // People with a direct chat and a key: who can be guardians.
        let shown = self.shown_filter();
        let mut candidates: Vec<ChatChoice> = {
            let s = self.state.lock().unwrap();
            s.chats
                .iter()
                .filter(|c| c.kind == "direct" && !c.public_key.is_empty() && !c.user_id.is_empty())
                .filter(|c| shown.as_ref().is_none_or(|d| d.shows(&c.id)))
                .map(|c| {
                    let picked = guardians.iter().any(|g| g.id == c.user_id.as_str());
                    person(&c.user_id, &c.username, c.avatar_id.as_deref().unwrap_or_default(), picked)
                })
                .collect()
        };
        candidates.sort_by_key(|c| c.title.to_lowercase());
        let picked = candidates.iter().filter(|c| c.picked).count();
        let on = status.setup.is_some();
        self.ui(move |w| {
            let r = w.global::<Recovery>();
            r.set_loaded(true);
            r.set_on(on);
            r.set_summary(summary.into());
            r.set_requests(ModelRc::new(VecModel::from(requests)));
            r.set_guardians(ModelRc::new(VecModel::from(guardians)));
            r.set_needed(threshold as i32);
            r.set_candidates(ModelRc::new(VecModel::from(candidates)));
            r.set_picked(picked as i32);
            r.set_threshold(if on { threshold } else { recovery_api::default_threshold(picked) }.min(picked) as i32);
        });
    }

    fn show_friends(&self, friends: Vec<Guarding>) {
        let items: Vec<FriendItem> = friends
            .iter()
            .map(|f| FriendItem {
                setup_id: f.setup_id.clone().into(),
                title: format!("@{}", f.owner.username).into(),
                initial: view::initial_of(&f.owner.username).into(),
                avatar_id: f.owner.avatar_id.clone().into(),
                detail: format!("One of {} guardians; {} are needed", f.total, f.threshold).into(),
                text: match &f.request {
                    None => String::new(),
                    Some(r) if r.approved => format!(
                        "You approved their request of {}. They can get in after {}, once enough guardians have approved.",
                        when(&r.created_at),
                        when(&r.ready_at)
                    ),
                    Some(r) => format!(
                        "Asked on {} to recover their account. Call or meet @{} and ask them to read you the 6-digit code on their new device.",
                        when(&r.created_at),
                        f.owner.username
                    ),
                }
                .into(),
                asking: f.request.as_ref().is_some_and(|r| !r.approved),
                approved: f.request.as_ref().is_some_and(|r| r.approved),
            })
            .collect();
        let asked = friends.iter().any(|f| f.request.is_some());
        self.state.lock().unwrap().guarding = friends;
        self.render_recovery_banner();
        self.ui(move |w| {
            let r = w.global::<Recovery>();
            r.set_friends(ModelRc::new(VecModel::from(items)));
            r.set_friends_first(asked);
        });
    }

    fn toggle_guardian(&self, user_id: String) {
        self.ui(move |w| {
            let r = w.global::<Recovery>();
            let list: Vec<ChatChoice> = r.get_candidates().iter().collect();
            let count = list.iter().filter(|c| c.picked).count();
            let list: Vec<ChatChoice> = list
                .into_iter()
                .map(|mut c| {
                    if c.id == user_id.as_str() && (c.picked || count < recovery_api::MAX_GUARDIANS) {
                        c.picked = !c.picked;
                    }
                    c
                })
                .collect();
            let picked = list.iter().filter(|c| c.picked).count();
            r.set_picked(picked as i32);
            r.set_threshold(recovery_api::default_threshold(picked) as i32);
            r.set_candidates(ModelRc::new(VecModel::from(list)));
        });
    }

    fn save_guardians(&self, ostrich_id: String, threshold: usize) {
        let Some(w) = self.window.upgrade() else { return };
        let picked: Vec<String> = w
            .global::<Recovery>()
            .get_candidates()
            .iter()
            .filter(|c| c.picked)
            .map(|c| c.id.to_string())
            .collect();
        let chosen: Vec<(String, String)> = {
            let s = self.state.lock().unwrap();
            picked
                .iter()
                .filter_map(|id| {
                    s.chats
                        .iter()
                        .find(|c| &c.user_id == id)
                        .map(|c| (id.clone(), c.public_key.clone()))
                })
                .collect()
        };
        w.global::<Recovery>().set_ostrich_id("".into());
        if self.shown_filter().is_some() {
            // Opened with the duress PIN: only the made-up guardians change.
            if ostrich_core::crypto::normalize_ostrich_id(&ostrich_id).is_none() {
                return self.recovery_notice("An OstrichID has 20 letters and digits, like XXXX-XXXX-XXXX-XXXX-XXXX".into());
            }
            let guardians: Vec<FakePerson> = {
                let s = self.state.lock().unwrap();
                picked
                    .iter()
                    .filter_map(|id| s.chats.iter().find(|c| &c.user_id == id))
                    .map(|c| FakePerson {
                        id: c.user_id.clone(),
                        username: c.username.clone(),
                        ..Default::default()
                    })
                    .collect()
            };
            if let Some(fake) = self.change_fake(|fake| {
                fake.recovery = Some(FakeRecovery {
                    threshold,
                    guardians,
                    days_ago: 0,
                })
            }) {
                self.recovery_notice(String::new());
                self.ui(|w| w.global::<Recovery>().set_editing(false));
                self.show_recovery(fake.recovery_status());
            }
            return;
        }
        self.recovery_call(move |acc| async move { acc.client.choose_guardians(&ostrich_id, &chosen, threshold).await });
    }

    /// A change to the setup: shown as the server answers.
    fn recovery_call<F, Fut>(&self, call: F)
    where
        F: FnOnce(std::sync::Arc<super::Account>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<RecoveryStatus, ApiError>> + Send,
    {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match call(acc).await {
                Ok(status) => {
                    c.recovery_notice(String::new());
                    c.ui(|w| w.global::<Recovery>().set_editing(false));
                    c.show_recovery(status);
                }
                Err(e) => c.recovery_notice(error_text(&e)),
            }
        });
    }

    fn approve_friend(&self, setup_id: String, code: String) {
        let Some(acc) = self.client() else { return };
        let Some(friend) = self.state.lock().unwrap().guarding.iter().find(|g| g.setup_id == setup_id).cloned() else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.approve_recovery(&friend, &code, &acc.private_key, &acc.user_id).await {
                Ok(()) => {
                    c.ui(|w| w.global::<Recovery>().set_friend_notice("".into()));
                    if let Ok(friends) = acc.client.guarding().await {
                        c.show_friends(friends);
                    }
                }
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Recovery>().set_friend_notice(t.into()));
                }
            }
        });
    }

    // --- logged out: asking the guardians ---

    fn saved_recovery(&self) -> Option<SavedRecovery> {
        self.store.read(SAVED_KEY).and_then(|v| serde_json::from_slice(&v).ok())
    }

    fn keep_recovery(&self, saved: &SavedRecovery) -> Result<(), String> {
        let data = serde_json::to_vec(saved).map_err(|e| e.to_string())?;
        self.store.write(SAVED_KEY, &data).map_err(|e| e.to_string())
    }

    fn forget_recovery(&self) {
        let _ = self.store.remove(SAVED_KEY);
        self.state.lock().unwrap().recovery_round += 1;
        self.ui(|w| {
            w.set_error("".into());
            w.set_screen("login".into());
        });
    }

    /// On start, logged out: a request still waiting is shown again.
    pub(super) fn resume_recovery(&self) -> bool {
        if self.saved_recovery().is_none() {
            return false;
        }
        self.wait_for_guardians();
        true
    }

    fn anon(&self) -> Result<Client, String> {
        Client::new(client_config(&self.server)).map_err(|e| error_text(&e))
    }

    fn ask_guardians(&self, username: String, password: String) {
        let c = self.clone();
        self.ui(|w| {
            w.set_busy(true);
            w.set_error("".into());
        });
        self.rt.spawn(async move {
            let (private, public) = crypto::new_link_keys();
            let result = match c.anon() {
                Ok(anon) => anon
                    .request_recovery(username.trim().trim_start_matches('@'), &password, &public)
                    .await
                    .map_err(|e| match e {
                        ApiError::Server { status: 404, .. } => {
                            "This account has no guardians, so it cannot be recovered through friends.".to_owned()
                        }
                        e => error_text(&e),
                    }),
                Err(e) => Err(e),
            };
            let saved = result.and_then(|request| {
                let saved = SavedRecovery {
                    request,
                    private_key: crypto::b64(private.as_ref()),
                    public_key: public,
                    new_id: None,
                };
                c.keep_recovery(&saved).map(|()| saved)
            });
            match saved {
                Ok(_) => {
                    c.ui(|w| {
                        w.set_busy(false);
                        w.set_login_password("".into());
                    });
                    c.wait_for_guardians();
                }
                Err(e) => c.fail_login(e),
            }
        });
    }

    fn wait_for_guardians(&self) {
        let Some(saved) = self.saved_recovery() else { return };
        let round = {
            let mut s = self.state.lock().unwrap();
            s.recovery_round += 1;
            s.recovery_round
        };
        let code = recovery_code(&saved.public_key).unwrap_or_default();
        let user = saved.request.username.clone();
        let kept = when(&saved.request.expires_at);
        self.ui(move |w| {
            let r = w.global::<Recovery>();
            r.set_code(code.into());
            r.set_asking(user.into());
            r.set_kept_until(kept.into());
            r.set_waited("".into());
            r.set_over(false);
            r.set_progress("…".into());
            r.set_ready(false);
            w.set_error("".into());
            w.set_screen("recover-wait".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let Ok(anon) = c.anon() else { return };
            loop {
                if c.state.lock().unwrap().recovery_round != round {
                    return;
                }
                // As the web app's recover screen: the approvals, the day of
                // waiting, or why it is over.
                let (text, waited, ready, over) = match anon.recovery_progress(&saved.request.id, &saved.request.secret).await {
                    Ok(p) => match p.state.as_str() {
                        "waiting" => {
                            let future = ostrich_core::when::parse_local(&p.ready_at)
                                .is_some_and(|t| t > time::OffsetDateTime::now_utc());
                            (
                                format!(
                                    "{} of {} guardians have approved",
                                    p.approvals,
                                    p.threshold.unwrap_or(saved.request.threshold)
                                ),
                                if future {
                                    format!("You can log in after {}", when(&p.ready_at))
                                } else {
                                    "The day of waiting is over".to_owned()
                                },
                                false,
                                false,
                            )
                        }
                        "ready" => (String::new(), String::new(), true, false),
                        "completed" if saved.new_id.is_some() => (String::new(), String::new(), true, false),
                        "cancelled" => (
                            "This request was cancelled: from one of the account's devices, or by a newer request, or the guardians were changed.".to_owned(),
                            String::new(),
                            false,
                            true,
                        ),
                        "completed" => ("This request was already used.".to_owned(), String::new(), false, true),
                        _ => ("This request has expired.".to_owned(), String::new(), false, true),
                    },
                    Err(ApiError::Server { status: 404, .. }) => {
                        ("This request has expired.".to_owned(), String::new(), false, true)
                    }
                    Err(ApiError::Network(_)) => ("…".to_owned(), String::new(), false, false),
                    Err(e) => (error_text(&e), String::new(), false, false),
                };
                c.ui(move |w| {
                    let r = w.global::<Recovery>();
                    r.set_progress(text.into());
                    r.set_waited(waited.into());
                    r.set_ready(ready);
                    r.set_over(over);
                });
                if ready || over {
                    return;
                }
                tokio::time::sleep(POLL).await;
            }
        });
    }

    fn finish_recovery(&self, password: String) {
        let Some(mut saved) = self.saved_recovery() else { return };
        self.ui(|w| {
            w.set_busy(true);
            w.set_error("".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let anon = match c.anon() {
                Ok(a) => a,
                Err(e) => return c.fail_login(e),
            };
            let progress = match anon.recovery_progress(&saved.request.id, &saved.request.secret).await {
                Ok(p) => p,
                Err(e) => return c.fail_login(error_text(&e)),
            };
            let recovered = if progress.state == "ready" {
                let Some(private) = crypto::unb64(&saved.private_key).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
                    return c.fail_login("The saved request is damaged: start again".into());
                };
                let id = recovery_api::recovered_id(&progress, &saved.request.id, &private, saved.request.threshold);
                if id.is_none() {
                    return c.fail_login(
                        "The guardians' shares do not give your OstrichID: someone may have sent a wrong one. Ask them to approve again, or start again."
                            .into(),
                    );
                }
                id
            } else {
                None
            };
            if saved.new_id.is_none() {
                saved.new_id = Some(crypto::generate_ostrich_id());
                if let Err(e) = c.keep_recovery(&saved) {
                    return c.fail_login(e);
                }
            }
            let new_id = saved.new_id.clone().unwrap_or_default();
            match anon
                .login_recovered(&saved.request.username, &password, recovered.as_deref(), &new_id)
                .await
            {
                Ok(session) => {
                    let _ = c.store.remove(SAVED_KEY);
                    let _ = c.store.write(RECOVERED_KEY, b"1");
                    c.state.lock().unwrap().recovery_round += 1;
                    // The new OstrichID shows once, as for a new account.
                    c.accept_session(anon, session);
                }
                Err(e) => c.fail_login(error_text(&e)),
            }
        });
    }
}
