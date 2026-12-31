//! Recovering an account through friends from the login screen, as the Go
//! CLI and the apps do: asks with the username and password and a one-time
//! key pair, shows the code to read to the guardians, waits (the request is
//! kept in the Go CLI's file, so the CLI can be closed meanwhile) and, once
//! a day has passed and enough have approved, puts the OstrichID together
//! from their shares, logs in and gives the account a new one.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{ApiError, Session};
use ostrich_core::crypto;
use ostrich_core::recovery;
use ostrich_core::recovery_api::{self, RecoveryProgress};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::auth::clean_username;
use super::frame::{Para, center, style};
use super::{App, Stage, User, Zone, client, error_text};
use crate::input::Input;
use crate::text::{clip, sanitize};
use crate::{files, server, when};

const POLL_EVERY: Duration = Duration::from_secs(15);

/// Kept in ~/.config/ostrich/recovery-<server>.json, readable only by the
/// user, as the Go CLI keeps it: the request's secret and one-time private
/// key (not the account's). Not the password: it is asked again.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SavedRecovery {
    server: String,
    id: String,
    secret: String,
    private_key: String,
    public_key: String,
    username: String,
    threshold: usize,
    ready_at: String,
    expires_at: String,
    /// The new OstrichID, made before it is sent (see `login_recovered`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    new_id: String,
}

fn path() -> Option<std::path::PathBuf> {
    files::per_server("recovery", ".json")
}

fn load_saved() -> Option<SavedRecovery> {
    let saved: SavedRecovery = serde_json::from_slice(&std::fs::read(path()?).ok()?).ok()?;
    (saved.server == server::identity() && !saved.id.is_empty()).then_some(saved)
}

fn write_saved(saved: &SavedRecovery) -> Result<(), String> {
    let path = path().ok_or("no config directory to keep the request in")?;
    let data = Zeroizing::new(serde_json::to_vec_pretty(saved).map_err(|e| e.to_string())?);
    files::write_private(&path, &data).map_err(|e| e.to_string())
}

fn forget_saved() {
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ask,
    Waiting,
    Ready,
    Over,
}

pub struct RecoverLogin {
    /// Answers for an older request are ignored.
    round: u64,
    saved: Option<SavedRecovery>,
    progress: Option<RecoveryProgress>,
    /// Username and password (asking); the password again once ready.
    inputs: [Input; 2],
    focus: usize,
    loading: bool,
    err: String,
}

impl RecoverLogin {
    fn phase(&self) -> Phase {
        match (&self.saved, &self.progress) {
            (None, _) => Phase::Ask,
            (Some(_), None) => Phase::Waiting,
            (Some(s), Some(p)) => match p.state.as_str() {
                "ready" => Phase::Ready,
                "completed" if !s.new_id.is_empty() => Phase::Ready,
                "waiting" => Phase::Waiting,
                _ => Phase::Over,
            },
        }
    }
}

/// Puts the OstrichID together from the guardians' shares and logs in with
/// a new one (kept in the file first; `saved` gets it).
async fn finish(saved: &mut SavedRecovery, progress: RecoveryProgress, password: String) -> Result<Session, String> {
    let mut recovered = None;
    if progress.state == "ready" {
        let bytes = Zeroizing::new(crypto::unb64(&saved.private_key).map_err(|e| e.to_string())?);
        let private = Zeroizing::new(<[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| "the saved request is damaged".to_owned())?);
        recovered = Some(
            recovery_api::recovered_id(&progress, &saved.id, &private, saved.threshold).ok_or(
                "the guardians' shares do not give your OstrichID: someone may have sent a wrong one. Ask them to approve again, or start again",
            )?,
        );
    }
    if saved.new_id.is_empty() {
        saved.new_id = crypto::generate_ostrich_id();
        write_saved(saved)?;
    }
    client(None)
        .login_recovered(&saved.username, &password, recovered.as_deref(), &saved.new_id)
        .await
        .map_err(|e| match e {
            ApiError::Crypto(_) | ApiError::Server { status: 401, .. } => "Invalid username or password".to_owned(),
            e => error_text(&e),
        })
}

impl App {
    /// The recovery screen (Ctrl+F on the login screen), going on with a
    /// request kept on this computer.
    pub(super) fn start_recover_login(&mut self) {
        self.auth.qr_round += 1;
        let saved = load_saved();
        let mut inputs = [Input::new("@username", 33), Input::new("Password", 128).secret()];
        inputs[0].set(&self.auth.inputs[super::auth::USERNAME].value());
        let focus = usize::from(saved.is_some() || !inputs[0].is_empty());
        let waiting = saved.is_some();
        self.auth.recover = Some(RecoverLogin {
            round: self.auth.qr_round,
            saved,
            progress: None,
            inputs,
            focus,
            loading: false,
            err: String::new(),
        });
        self.auth.err.clear();
        if waiting {
            self.check_recovery(Duration::ZERO);
        }
    }

    fn recover_login(&mut self, round: u64) -> Option<&mut RecoverLogin> {
        if self.stage != Stage::Auth {
            return None;
        }
        self.auth.recover.as_mut().filter(|r| r.round == round)
    }

    /// Asks, after `delay`, how the request is going.
    fn check_recovery(&mut self, delay: Duration) {
        let Some(r) = &self.auth.recover else { return };
        let Some(saved) = &r.saved else { return };
        let (round, id, secret) = (r.round, saved.id.clone(), saved.secret.clone());
        self.task(async move {
            tokio::time::sleep(delay).await;
            let answer = client(None).recovery_progress(&id, &secret).await;
            Box::new(move |app: &mut App| {
                let Some(r) = app.recover_login(round) else { return };
                let progress = match answer {
                    Err(ApiError::Server { status: 404, .. }) => RecoveryProgress {
                        state: "expired".into(),
                        ..Default::default()
                    },
                    // Offline for a moment: asked again.
                    Err(ApiError::Network(_)) => return app.check_recovery(POLL_EVERY),
                    Err(e) => return r.err = error_text(&e),
                    Ok(p) => p,
                };
                let waiting = progress.state == "waiting";
                r.progress = Some(progress);
                if waiting {
                    app.check_recovery(POLL_EVERY);
                }
            })
        });
    }

    pub(super) fn recover_login_key(&mut self, key: KeyEvent) {
        let Some(r) = &mut self.auth.recover else { return };
        if r.loading {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let phase = r.phase();
        match key.code {
            KeyCode::Esc => self.auth.recover = None,
            KeyCode::Char('r') if ctrl => self.auth.remember = !self.auth.remember,
            KeyCode::Char('x') if ctrl && phase == Phase::Waiting => self.start_over(),
            KeyCode::Enter if phase == Phase::Over => self.start_over(),
            KeyCode::Char('n') if ctrl && phase == Phase::Waiting => self.check_recovery(Duration::ZERO),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if phase == Phase::Ask => r.focus = 1 - r.focus,
            KeyCode::Enter if phase == Phase::Ask && r.focus == 0 => r.focus = 1,
            KeyCode::Enter if phase == Phase::Ask => self.ask_recovery(),
            KeyCode::Enter if phase == Phase::Ready => self.finish_recovery(),
            _ if phase == Phase::Ask || phase == Phase::Ready => {
                let i = if phase == Phase::Ready { 1 } else { r.focus };
                if r.inputs[i].key(&key) {
                    r.err.clear();
                }
            }
            _ => {}
        }
    }

    pub(super) fn recover_login_paste(&mut self, text: &str) {
        if let Some(r) = &mut self.auth.recover {
            let i = if r.phase() == Phase::Ready { 1 } else { r.focus };
            r.inputs[i].insert(text.trim());
        }
    }

    pub(super) fn recover_login_mouse(&mut self, ev: MouseEvent) {
        if ev.kind != MouseEventKind::Down(MouseButton::Left) || self.auth.recover.as_ref().is_some_and(|r| r.loading) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::RecoverBack) => self.auth.recover = None,
            Some(Zone::AuthRemember) => self.auth.remember = !self.auth.remember,
            Some(Zone::RecoverForget) => self.start_over(),
            Some(Zone::RecoverSubmit) => match self.auth.recover.as_ref().map(RecoverLogin::phase) {
                Some(Phase::Ask) => self.ask_recovery(),
                Some(Phase::Ready) => self.finish_recovery(),
                _ => {}
            },
            Some(Zone::RecoverField(i)) => {
                if let Some(r) = &mut self.auth.recover
                    && r.phase() == Phase::Ask
                {
                    r.focus = i;
                }
            }
            _ => {}
        }
    }

    /// Forgets the request kept here and asks anew.
    fn start_over(&mut self) {
        forget_saved();
        self.start_recover_login();
    }

    fn ask_recovery(&mut self) {
        let Some(r) = &mut self.auth.recover else { return };
        let username = clean_username(&r.inputs[0].value());
        let password = Zeroizing::new(r.inputs[1].value());
        if username.is_empty() || password.is_empty() {
            r.err = "Username and password are required".into();
            return;
        }
        r.loading = true;
        r.err.clear();
        let round = r.round;
        self.task(async move {
            let (private, public) = crypto::new_link_keys();
            let asked = client(None).request_recovery(&username, &password, &public).await;
            let saved = asked.map_err(|e| error_text(&e)).and_then(|a| {
                let saved = SavedRecovery {
                    server: server::identity().to_owned(),
                    id: a.id,
                    secret: a.secret,
                    private_key: crypto::b64(&*private),
                    public_key: public,
                    username: a.username,
                    threshold: a.threshold,
                    ready_at: a.ready_at,
                    expires_at: a.expires_at,
                    new_id: String::new(),
                };
                write_saved(&saved).map(|_| saved)
            });
            Box::new(move |app: &mut App| {
                let Some(r) = app.recover_login(round) else { return };
                r.loading = false;
                match saved {
                    Err(e) => r.err = e,
                    Ok(saved) => {
                        r.saved = Some(saved);
                        r.inputs[1].clear();
                        app.check_recovery(Duration::ZERO);
                    }
                }
            })
        });
    }

    fn finish_recovery(&mut self) {
        let Some(r) = &mut self.auth.recover else { return };
        let password = r.inputs[1].value();
        if password.is_empty() {
            r.err = "Enter your password".into();
            return;
        }
        let (Some(mut saved), Some(progress)) = (r.saved.clone(), r.progress.clone()) else {
            return;
        };
        r.loading = true;
        r.err.clear();
        let round = r.round;
        let remember = self.auth.remember;
        self.task(async move {
            let result = finish(&mut saved, progress, password).await;
            Box::new(move |app: &mut App| {
                let Some(r) = app.recover_login(round) else { return };
                r.loading = false;
                r.saved = Some(saved);
                let session = match result {
                    Ok(s) => s,
                    Err(e) => return r.err = e,
                };
                forget_saved();
                app.auth.recover = None;
                app.start_session(User {
                    client: client(Some(&session.token)),
                    account: session.user,
                    private_key: session.private_key,
                    new_id: session.new_ostrich_id,
                });
                app.recovered = true;
                // Remembered once the new OstrichID is saved.
                app.remember_later = remember;
            })
        });
    }

    pub(super) fn draw_recover_login(&mut self, buf: &mut Buffer) {
        let Some(r) = &self.auth.recover else { return };
        let p = self.pal;
        let w = (self.width as usize).saturating_sub(4).clamp(30, 56);
        let inner = w - 4;
        let mut body = Para::default();
        let mut fields = Vec::new();
        body.blank();
        let text = |body: &mut Para, s: &str| {
            body.wrapped(s, inner, |l| self.seg(l, p.muted));
            body.blank();
        };
        let field = |body: &mut Para, fields: &mut Vec<(usize, usize)>, i: usize, label: &str| {
            let focused = r.phase() == Phase::Ready || r.focus == i;
            body.push(self.seg(label.to_owned(), if focused { p.text } else { p.muted }));
            fields.push((body.lines.len(), i));
            body.push_zone(
                ratatui::text::Line::from(vec![
                    self.bold("> ", if focused { p.accent } else { p.muted }),
                    self.seg(" ".repeat(inner - 2), p.text),
                ]),
                Zone::RecoverField(i),
            );
            body.blank();
        };
        let phase = r.phase();
        let (submit, hints) = match phase {
            Phase::Ask => {
                text(
                    &mut body,
                    "Lost your OstrichID? If you chose guardians, a few of them can give it back. Your devices still logged in are warned and can stop it for a day.",
                );
                field(&mut body, &mut fields, 0, "Username");
                field(&mut body, &mut fields, 1, "Password");
                (Some("Ask my guardians"), "↑↓ field  Enter next / ask  Ctrl+R remember me  Esc back")
            }
            Phase::Waiting => {
                let saved = r.saved.as_ref().unwrap();
                text(
                    &mut body,
                    "Call or meet your guardians and read each of them this code. They type it in Settings → Recovery through friends to approve. Do not send it in a message.",
                );
                let code = recovery::recovery_code(&saved.public_key).unwrap_or_default();
                body.blank();
                body.push(center(vec![self.bold(code, p.accent)], inner));
                body.blank();
                body.blank();
                let (mut threshold, mut approved, mut ready_at) = (saved.threshold, "…".to_owned(), saved.ready_at.clone());
                if let Some(pr) = &r.progress {
                    threshold = pr.threshold.unwrap_or(threshold);
                    approved = pr.approvals.to_string();
                    ready_at = pr.ready_at.clone();
                }
                let when_ready = if when::is_future(&ready_at) {
                    format!("You can log in after {}", when::date_time(&ready_at))
                } else {
                    "The day of waiting is over".to_owned()
                };
                body.push(self.seg(clip(&format!("{approved} of {threshold} guardians have approved"), inner), p.text));
                body.push(self.seg(clip(&when_ready, inner), p.text));
                body.blank();
                text(
                    &mut body,
                    &format!(
                        "You can close Ostrich meanwhile: this request is kept on this computer until {}.",
                        when::date_time(&saved.expires_at)
                    ),
                );
                body.push_zone(self.link("Ctrl+X", "Stop recovering", inner, true), Zone::RecoverForget);
                (None, "Ctrl+N check now  Ctrl+X stop recovering  Esc back")
            }
            Phase::Ready => {
                let name = sanitize(&r.saved.as_ref().unwrap().username);
                text(
                    &mut body,
                    &format!(
                        "Your guardians have given back your OstrichID. Enter your password to log in as @{name}: you get a new OstrichID, and your other devices are logged out."
                    ),
                );
                field(&mut body, &mut fields, 1, "Password");
                (Some("Log in"), "Enter log in  Ctrl+R remember me  Esc back")
            }
            Phase::Over => {
                text(
                    &mut body,
                    match r.progress.as_ref().map(|p| p.state.as_str()) {
                        Some("cancelled") => {
                            "This request was cancelled: from one of the account's devices, or by a newer request, or the guardians were changed."
                        }
                        Some("completed") => "This request was already used.",
                        _ => "This request has expired.",
                    },
                );
                body.push_zone(self.link("Enter", "Start again", inner, true), Zone::RecoverForget);
                (None, "Enter start again  Esc back")
            }
        };
        if !r.err.is_empty() {
            body.wrapped(&sanitize(&r.err), inner, |l| self.seg(l, p.danger));
            body.blank();
        }
        if let Some(label) = submit {
            body.push_zone(
                self.checkbox(self.auth.remember, "Remember me on this computer"),
                Zone::AuthRemember,
            );
            body.blank();
            body.push_zone(
                self.button(if r.loading { "…" } else { label }, inner, !r.loading),
                Zone::RecoverSubmit,
            );
        }
        body.blank();
        body.push_zone(self.link("Esc", "Back to logging in", inner, true), Zone::RecoverBack);
        let loading = r.loading;
        let card = self.boxed("Recover with friends", body, w);
        let card_lines = card.lines.len() as u16;
        self.screen(buf, card, hints, false);
        let area = self.height.saturating_sub(1);
        if card_lines > area {
            return;
        }
        let x = self.width.saturating_sub(w as u16) / 2;
        let y = area.saturating_sub(card_lines) / 2;
        let Some(r) = &self.auth.recover else { return };
        for (line, i) in fields {
            let focused = phase == Phase::Ready || r.focus == i;
            let rect = Rect::new(x + 4, y + 1 + line as u16, inner as u16 - 2, 1);
            r.inputs[i].draw(
                buf,
                rect,
                style(p.text, p.bg),
                style(p.muted, p.bg),
                style(p.accent, p.bg),
                focused && !loading,
            );
        }
    }
}
