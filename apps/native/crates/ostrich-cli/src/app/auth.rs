//! Login and registration, and the new account's OstrichID (shown once).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::frame::{Para, center, style};
use super::{App, Stage, User, Zone, client, error_text};
use crate::input::Input;
use crate::text::{clip, sanitize};

/// The server's rules for usernames.
pub fn valid_username(name: &str) -> bool {
    (3..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// "@alice" is "alice".
pub fn clean_username(input: &str) -> String {
    input.trim().trim_start_matches('@').to_owned()
}

const MIN_PASSWORD: usize = 8;

pub(super) const USERNAME: usize = 0;
const PASSWORD: usize = 1;
const CONFIRM: usize = 2;
const OSTRICH_ID: usize = 3;

pub struct AuthState {
    pub register: bool,
    /// Keep the session for the next start.
    pub remember: bool,
    pub inputs: [Input; 4],
    /// Index into fields().
    pub focus: usize,
    pub loading: bool,
    pub err: String,
    /// E.g. "session expired".
    pub notice: String,
    /// Logging in with a QR code instead.
    pub qr: Option<super::qrlogin::QrLogin>,
    pub qr_round: u64,
    /// Recovering the account through friends instead.
    pub recover: Option<super::recoverlogin::RecoverLogin>,
}

impl AuthState {
    pub fn new() -> AuthState {
        AuthState {
            register: false,
            remember: true,
            inputs: [
                Input::new("@username", 33),
                Input::new("Password", 128).secret(),
                Input::new("Repeat the password", 128).secret(),
                Input::new("XXXX-XXXX-XXXX-XXXX-XXXX", 40).secret(),
            ],
            focus: 0,
            loading: false,
            err: String::new(),
            notice: String::new(),
            qr: None,
            qr_round: 0,
            recover: None,
        }
    }

    /// Empties the secrets and goes back to the first field.
    pub fn reset(&mut self) {
        for i in [PASSWORD, CONFIRM, OSTRICH_ID] {
            self.inputs[i].clear();
        }
        self.loading = false;
        self.err.clear();
        self.notice.clear();
        self.focus = 0;
        self.qr = None;
        self.recover = None;
    }

    /// The inputs of the form shown, in order.
    fn fields(&self) -> [usize; 3] {
        if self.register {
            [USERNAME, PASSWORD, CONFIRM]
        } else {
            [USERNAME, PASSWORD, OSTRICH_ID]
        }
    }

    fn focus_field(&mut self, i: isize) {
        self.focus = i.rem_euclid(3) as usize;
    }

    fn set_mode(&mut self, register: bool) {
        self.register = register;
        self.err.clear();
        self.focus = 0;
    }

    pub fn paste(&mut self, text: &str) {
        let field = self.fields()[self.focus];
        self.inputs[field].insert(text.trim());
    }
}

impl App {
    pub(super) fn auth_key(&mut self, key: KeyEvent) {
        if self.auth.qr.is_some() {
            return self.qr_login_key(key);
        }
        if self.auth.recover.is_some() {
            return self.recover_login_key(key);
        }
        let a = &mut self.auth;
        if a.loading {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('l') if ctrl => self.start_qr_login(),
            KeyCode::Char('f') if ctrl && !a.register => self.start_recover_login(),
            KeyCode::Tab => a.set_mode(!a.register),
            KeyCode::Char('r') if ctrl => a.remember = !a.remember,
            KeyCode::Esc if a.register => a.set_mode(false),
            KeyCode::Esc => self.quit = true,
            KeyCode::Up | KeyCode::BackTab => a.focus_field(a.focus as isize - 1),
            KeyCode::Down => a.focus_field(a.focus as isize + 1),
            // Enter in a field moves on; in the last one it submits.
            KeyCode::Enter if a.focus < 2 => a.focus_field(a.focus as isize + 1),
            KeyCode::Enter => self.submit_auth(),
            _ => {
                let field = a.fields()[a.focus];
                if a.inputs[field].key(&key) {
                    a.err.clear();
                }
            }
        }
    }

    pub(super) fn auth_mouse(&mut self, ev: MouseEvent) {
        if self.auth.qr.is_some() {
            return self.qr_login_mouse(ev);
        }
        if self.auth.recover.is_some() {
            return self.recover_login_mouse(ev);
        }
        if self.auth.loading || ev.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::AuthMode(register)) => self.auth.set_mode(register),
            Some(Zone::AuthSubmit) => self.submit_auth(),
            Some(Zone::AuthRemember) => self.auth.remember = !self.auth.remember,
            Some(Zone::AuthField(i)) => self.auth.focus = i,
            Some(Zone::AuthQr) => self.start_qr_login(),
            Some(Zone::AuthRecover) => self.start_recover_login(),
            _ => {}
        }
    }

    fn submit_auth(&mut self) {
        let a = &mut self.auth;
        let username = clean_username(&a.inputs[USERNAME].value());
        let password = a.inputs[PASSWORD].value();
        let ostrich_id = a.inputs[OSTRICH_ID].value().trim().to_owned();
        if username.is_empty() || password.is_empty() {
            a.err = "Username and password are required".into();
            return;
        }
        if !a.register && ostrich_id.is_empty() {
            a.err = "Enter your OstrichID".into();
            return;
        }
        if a.register {
            if !valid_username(&username) {
                a.err = "Username: 3–32 characters, letters, digits, _ . - only".into();
                return;
            }
            if password.chars().count() < MIN_PASSWORD {
                a.err = format!("The password needs at least {MIN_PASSWORD} characters");
                return;
            }
            if password != a.inputs[CONFIRM].value() {
                a.err = "The passwords do not match".into();
                return;
            }
        }
        a.loading = true;
        a.err.clear();
        a.notice.clear();
        let (register, remember) = (a.register, a.remember);
        self.task(async move {
            let anon = client(None);
            let result = if register {
                anon.register(&username, &password).await
            } else {
                anon.login(&username, &password, &ostrich_id).await
            };
            Box::new(move |app: &mut App| {
                app.auth.loading = false;
                let session = match result {
                    Ok(s) => s,
                    Err(e) => {
                        app.auth.err = error_text(&e);
                        return;
                    }
                };
                let new_id = session.new_ostrich_id.clone();
                app.start_session(User {
                    client: client(Some(&session.token)),
                    account: session.user,
                    private_key: session.private_key,
                    new_id: new_id.clone(),
                });
                if remember {
                    if new_id.is_some() {
                        // A new account: remembered once its OstrichID is saved.
                        app.remember_later = true;
                    } else {
                        app.remember_session();
                    }
                }
            })
        });
    }

    // --- the OstrichID screen ---

    pub(super) fn ostrich_id_key(&mut self, key: KeyEvent) {
        self.quit_armed = false;
        match key.code {
            KeyCode::Char(' ' | 'y' | 'Y') => self.id_saved = !self.id_saved,
            KeyCode::Char('c') => self.copy_ostrich_id(),
            KeyCode::Enter if self.id_saved => self.leave_ostrich_id(),
            _ => {}
        }
    }

    pub(super) fn ostrich_id_mouse(&mut self, ev: MouseEvent) {
        if ev.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        match self.zone_at(ev.column, ev.row) {
            Some(Zone::IdSaved) => self.id_saved = !self.id_saved,
            Some(Zone::IdCopy) => self.copy_ostrich_id(),
            Some(Zone::IdContinue) if self.id_saved => self.leave_ostrich_id(),
            _ => {}
        }
    }

    /// On to the chats once the OstrichID is saved.
    fn leave_ostrich_id(&mut self) {
        if let Some(u) = &mut self.user {
            u.new_id = None;
        }
        self.stage = Stage::Main;
        if std::mem::take(&mut self.remember_later) {
            self.remember_session();
        }
        if std::mem::take(&mut self.recovered) {
            self.show_toast(
                "You have a new OstrichID, so your guardians were reset: choose them again in Settings → Recovery through friends",
                false,
            );
        }
    }

    fn copy_ostrich_id(&mut self) {
        let Some(id) = self.user.as_ref().and_then(|u| u.new_id.clone()) else {
            return;
        };
        self.copy_secret(id, "Copied. It leaves the clipboard in a minute.");
    }

    // --- views ---

    fn card_width(&self) -> usize {
        (self.width as usize).saturating_sub(4).clamp(30, 56)
    }

    pub(super) fn draw_auth(&mut self, buf: &mut Buffer) {
        if self.auth.qr.is_some() {
            return self.draw_qr_login(buf);
        }
        if self.auth.recover.is_some() {
            return self.draw_recover_login(buf);
        }
        let w = self.card_width();
        let inner = w - 4;
        let p = self.pal;
        let a = &self.auth;
        let mut body = Para::default();
        body.push(self.seg(clip("Private, end-to-end encrypted messages.", inner), p.muted));
        body.blank();
        let tab = |label: &str, selected: bool| {
            if selected {
                self.bold(label.to_owned(), p.accent)
            } else {
                self.seg(label.to_owned(), p.muted)
            }
        };
        body.push_parts(vec![
            (tab("Log in", !a.register), Some(Zone::AuthMode(false))),
            (self.seg("   ·   ", p.line), None),
            (tab("Create account", a.register), Some(Zone::AuthMode(true))),
        ]);
        body.blank();
        let labels = ["Username", "Password", "Repeat the password", "OstrichID"];
        let mut field_rows = Vec::new();
        for (i, field) in a.fields().into_iter().enumerate() {
            let focused = a.focus == i;
            body.push(self.seg(labels[field], if focused { p.text } else { p.muted }));
            field_rows.push((body.lines.len(), field, focused));
            body.push_zone(
                Line::from(vec![
                    self.bold("> ", if focused { p.accent } else { p.muted }),
                    self.seg(" ".repeat(inner - 2), p.text),
                ]),
                Zone::AuthField(i),
            );
            body.blank();
        }
        if a.register {
            body.wrapped(
                "You get an OstrichID: the key to your account and your messages. It is shown only once.",
                inner,
                |s| self.seg(s, p.muted),
            );
            body.blank();
        }
        if !a.err.is_empty() {
            body.wrapped(&sanitize(&a.err), inner, |s| self.seg(s, p.danger));
            body.blank();
        } else if !a.notice.is_empty() {
            body.push(self.seg(clip(&a.notice, inner), p.muted));
            body.blank();
        }
        let label = match (a.loading, a.register) {
            (true, true) => "Creating the account…",
            (true, false) => "Logging in…",
            (false, true) => "Create account",
            (false, false) => "Log in",
        };
        body.push_zone(self.checkbox(a.remember, "Remember me on this computer"), Zone::AuthRemember);
        body.blank();
        body.push_zone(self.button(label, inner, !a.loading), Zone::AuthSubmit);
        if !a.register {
            body.blank();
            body.push_zone(self.link("Ctrl+L", "Log in with a QR code", inner, !a.loading), Zone::AuthQr);
            body.push_zone(
                self.link("Ctrl+F", "Lost your OstrichID? Recover with friends", inner, !a.loading),
                Zone::AuthRecover,
            );
        }
        let card = self.boxed("Ostrich", body, w);
        let card_lines = card.lines.len() as u16;
        self.screen(
            buf,
            card,
            "Tab log in / create account  ↑↓ field  Enter next / submit  Ctrl+L QR code  Ctrl+F recover  Ctrl+R remember me  Esc quit",
            false,
        );
        // The fields, drawn where their lines are (when nothing was squeezed
        // out above them).
        let area = self.height.saturating_sub(1);
        if card_lines > area {
            return;
        }
        let x = self.width.saturating_sub(w as u16) / 2;
        let y = area.saturating_sub(card_lines) / 2;
        for (line, field, focused) in field_rows {
            let rect = Rect::new(x + 4, y + 1 + line as u16, inner as u16 - 2, 1);
            self.auth.inputs[field].draw(
                buf,
                rect,
                style(p.text, p.bg),
                style(p.muted, p.bg),
                style(p.accent, p.bg),
                focused && !self.auth.loading,
            );
        }
    }

    pub(super) fn draw_ostrich_id(&mut self, buf: &mut Buffer) {
        let w = self.card_width();
        let inner = w - 4;
        let p = self.pal;
        let id = self.user.as_ref().and_then(|u| u.new_id.clone()).unwrap_or_default();
        let mut body = Para::default();
        body.blank();
        body.push(center(vec![self.bold(sanitize(&id), p.accent)], inner));
        body.blank();
        body.wrapped("You need it to log in, together with your username and password.", inner, |s| {
            self.seg(s, p.text)
        });
        body.blank();
        body.wrapped(
            "It is shown only this once. Ostrich cannot show it again: if you lose it, only friends you choose as guardians (Settings → Recovery through friends) can give it back.",
            inner,
            |s| self.bold(s, p.danger),
        );
        body.blank();
        body.wrapped("Save it somewhere safe, such as a password manager.", inner, |s| {
            self.seg(s, p.text)
        });
        body.blank();
        body.push_zone(self.checkbox(self.id_saved, "I have saved my OstrichID"), Zone::IdSaved);
        body.blank();
        body.push_zone(self.button("Continue", inner, self.id_saved), Zone::IdContinue);
        body.blank();
        body.push_zone(self.link("c", "Copy it", inner, true), Zone::IdCopy);
        let card = self.boxed("Your OstrichID", body, w);
        let (hints, danger) = if self.quit_armed {
            ("Press Ctrl+C again to quit. You will not see this OstrichID again.", true)
        } else {
            ("c copy  Space saved  Enter continue", false)
        };
        self.screen(buf, card, hints, danger);
    }
}
