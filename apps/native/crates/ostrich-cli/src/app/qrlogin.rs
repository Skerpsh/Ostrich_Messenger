//! Logging in with a QR code, without the password or the OstrichID: the
//! terminal shows a code with a link id and a one-time public key; a
//! logged-in app scans it (Settings → Devices → Link a device) and sends
//! the account's key sealed for that key alone. The terminal asks for the
//! session with a secret that is not in the code, so seeing the code is not
//! enough to log in.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{self, ApiError, DeviceLink, LinkAnswer};
use ostrich_core::crypto::{self, PrivateKey};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::frame::{Para, center};
use super::{App, Stage, User, Zone, client, error_text};
use crate::text::{clip, sanitize};

const POLL_EVERY: Duration = Duration::from_secs(2);

/// The code shown on the login screen.
pub struct QrLogin {
    /// Answers for an older code are ignored.
    round: u64,
    link: Option<DeviceLink>,
    private: PrivateKey,
    public: String,
    pub err: String,
}

impl App {
    /// A new code (Ctrl+L, r, or when the last one expired).
    pub(super) fn start_qr_login(&mut self) {
        self.auth.qr_round += 1;
        let round = self.auth.qr_round;
        let (private, public) = crypto::new_link_keys();
        self.auth.qr = Some(QrLogin {
            round,
            link: None,
            private,
            public,
            err: String::new(),
        });
        self.auth.err.clear();
        self.task(async move {
            let made = client(None).create_device_link().await;
            Box::new(move |app: &mut App| {
                let Some(qr) = app.qr_login(round) else { return };
                match made {
                    Err(e) => qr.err = error_text(&e),
                    Ok(link) => {
                        qr.link = Some(link);
                        app.poll_qr_login();
                    }
                }
            })
        });
    }

    /// The code being shown, if it is still `round`'s.
    fn qr_login(&mut self, round: u64) -> Option<&mut QrLogin> {
        if self.stage != Stage::Auth {
            return None;
        }
        self.auth.qr.as_mut().filter(|q| q.round == round)
    }

    /// Asks in a moment whether the code was scanned and approved.
    fn poll_qr_login(&mut self) {
        let Some(qr) = &self.auth.qr else { return };
        let Some(link) = qr.link.clone() else { return };
        let (round, private) = (qr.round, qr.private.clone());
        self.task(async move {
            tokio::time::sleep(POLL_EVERY).await;
            let answer = client(None).device_link_session(&link, &private).await;
            Box::new(move |app: &mut App| app.on_qr_answer(round, answer))
        });
    }

    fn on_qr_answer(&mut self, round: u64, answer: Result<LinkAnswer, ApiError>) {
        let Some(qr) = self.qr_login(round) else { return };
        match answer {
            // Expired: a new code.
            Err(ApiError::Server { status: 404, .. }) => self.start_qr_login(),
            // Offline for a moment: asked again.
            Err(ApiError::Network(_)) | Ok(LinkAnswer::Pending) => self.poll_qr_login(),
            Err(ApiError::Server { message, .. }) => qr.err = sanitize(&message),
            Err(_) => qr.err = "Could not log in with this code. Show a new one (r) and try again.".into(),
            Ok(LinkAnswer::Approved(session)) => {
                let remember = self.auth.remember;
                self.auth.qr = None;
                self.start_session(User {
                    client: client(Some(&session.token)),
                    account: session.user,
                    private_key: session.private_key,
                    new_id: None,
                });
                if remember {
                    self.remember_session();
                }
            }
        }
    }

    pub(super) fn qr_login_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.auth.qr = None,
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => self.auth.remember = !self.auth.remember,
            KeyCode::Char('r') => self.start_qr_login(),
            _ => {}
        }
    }

    pub(super) fn qr_login_mouse(&mut self, ev: MouseEvent) {
        if ev.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::QrLoginBack) => self.auth.qr = None,
            Some(Zone::AuthRemember) => self.auth.remember = !self.auth.remember,
            _ => {}
        }
    }

    pub(super) fn draw_qr_login(&mut self, buf: &mut Buffer) {
        let Some(qr) = &self.auth.qr else { return };
        let p = self.pal;
        let text = qr.link.as_ref().map(|l| api::login_qr(&l.id, &qr.public));
        let code = text.as_deref().and_then(super::qr::qr_lines);
        let code_w = code.as_ref().and_then(|c| c.first()).map_or(0, |l| l.chars().count());
        let w = (code_w + 4).max((self.width as usize).saturating_sub(4).clamp(30, 56));
        let inner = w - 4;
        let mut body = Para::default();
        body.blank();
        if !qr.err.is_empty() {
            let err = qr.err.clone();
            body.wrapped(&err, inner, |s| self.seg(s, p.danger));
            body.blank();
        } else if let Some(code) = code {
            let st = Style::default().fg(Color::Black).bg(Color::White);
            for l in code {
                body.push(center(vec![Span::styled(l, st)], inner));
            }
            body.blank();
        } else {
            body.push(center(vec![self.seg("Making a code…", p.muted)], inner));
            body.blank();
        }
        for (i, step) in [
            "Open Ostrich on a phone where you are logged in",
            "Settings → Devices → Link a device",
            "Point the camera at this code and confirm",
        ]
        .iter()
        .enumerate()
        {
            body.push(Line::from(vec![
                self.seg(format!("{}  ", i + 1), p.accent),
                self.seg(clip(step, inner.saturating_sub(3)), p.text),
            ]));
        }
        body.blank();
        body.push_zone(
            self.checkbox(self.auth.remember, "Remember me on this computer"),
            Zone::AuthRemember,
        );
        body.blank();
        body.push_zone(self.link("Esc", "Log in with a password instead", inner, true), Zone::QrLoginBack);
        let card = self.boxed("Log in with a QR code", body, w);
        self.screen(buf, card, "r new code  Ctrl+R remember me  Esc back", false);
    }
}
