//! Settings, in the chat's place: its parts on the left (Profile,
//! Appearance, Account...), the chosen part's rows on the right; in a narrow
//! pane the parts, then the part. Forms open in a window over it.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ostrich_core::api::{ApiError, DeviceSession};
use ostrich_core::look;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::auth::{clean_username, valid_username};
use super::frame::{Para, center, row, style};
use super::{App, Pane, Zone, error_text};
use crate::input::Input;
use crate::text::{clip, sanitize, width, wrap};
use crate::when;

const MIN_PASSWORD: usize = 8;
/// Panes at least this wide show the parts next to the rows.
const PARTS_FROM: u16 = 70;
const PARTS_WIDTH: u16 = 27;
const WHEEL_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormKind {
    Username,
    Password,
    Delete,
    /// Choosing the friends who can give the OstrichID back.
    Guardians,
    /// Approving a friend's request: their place in the list guarded.
    Approve(usize),
}

pub struct Form {
    pub kind: FormKind,
    pub inputs: Vec<Input>,
    pub focus: usize,
    pub err: String,
    pub busy: bool,
    /// Deleting the account takes a second Enter.
    pub confirm_delete: bool,
}

#[derive(Default)]
pub struct SettingsState {
    /// The selected row (an index into rows()) and the first line shown.
    pub cursor: usize,
    pub scroll: usize,
    /// Keep the selected row on screen at the next draw.
    follow: bool,
    /// The chosen part, and whether the keys move in it (else in the parts).
    pub part: usize,
    pub in_content: bool,
    pub form: Option<Form>,
    sessions: Vec<DeviceSession>,
    sessions_loaded: bool,
    sessions_err: String,
    /// A row waiting for its second Enter (log out a device, everywhere).
    confirming: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Section,
    Profile,
    Action,
    Toggle,
    Themes,
    Accents,
}

#[derive(Debug, Clone)]
struct Row {
    kind: Kind,
    id: String,
    label: String,
    value: String,
    hint: String,
    danger: bool,
    on: bool,
    form: Option<FormKind>,
}

impl Row {
    fn new(kind: Kind, id: &str, label: &str) -> Row {
        Row {
            kind,
            id: id.to_owned(),
            label: label.to_owned(),
            value: String::new(),
            hint: String::new(),
            danger: false,
            on: false,
            form: None,
        }
    }

    fn action(id: &str, label: &str) -> Row {
        Row::new(Kind::Action, id, label)
    }

    fn toggle(id: &str, label: &str, on: bool, hint: &str) -> Row {
        let mut r = Row::new(Kind::Toggle, id, label);
        r.on = on;
        r.hint = hint.to_owned();
        r
    }

    fn section(title: &str) -> Row {
        Row::new(Kind::Section, "", title)
    }

    fn value(mut self, value: impl Into<String>) -> Row {
        self.value = value.into();
        self
    }

    fn hint(mut self, hint: impl Into<String>) -> Row {
        self.hint = hint.into();
        self
    }

    fn danger(mut self) -> Row {
        self.danger = true;
        self
    }

    fn form(mut self, form: FormKind) -> Row {
        self.form = Some(form);
        self
    }

    fn selectable(&self) -> bool {
        !matches!(self.kind, Kind::Section | Kind::Profile)
    }
}

/// A part of Settings: rows start..end.
struct Part {
    title: String,
    start: usize,
    end: usize,
}

const THEMES: [(&str, &str); 3] = [("system", "System"), ("light", "Light"), ("dark", "Dark")];

fn client_name(client: &str) -> &'static str {
    match client {
        "web" => "Web browser",
        "ios" => "iPhone / iPad",
        "android" => "Android",
        "macos" => "Mac",
        "windows" => "Windows",
        "desktop" => "Desktop app",
        "cli" => "Terminal (CLI)",
        _ => "Unknown app",
    }
}

impl App {
    // --- opening and closing ---

    pub(super) fn open_settings(&mut self) {
        self.settings = Some(SettingsState::default());
        self.menu = None;
        self.safety = None;
        self.focus = Pane::Settings;
        if self.list.searching {
            self.stop_search();
        }
        self.select_first_row();
        self.load_sessions();
        self.load_recovery();
    }

    /// Opens Settings on a part, its first row chosen.
    pub(super) fn open_settings_at(&mut self, title: &str) {
        self.open_settings();
        if let Some(i) = self.parts().iter().position(|p| p.title == title) {
            self.choose_part(i);
            self.settings.as_mut().unwrap().in_content = true;
        }
    }

    /// Opens Settings with a form open.
    pub(super) fn open_settings_form(&mut self, form: FormKind) {
        self.open_settings();
        let rows = self.rows();
        let parts = self.parts();
        if let Some(j) = rows.iter().position(|r| r.form == Some(form))
            && let Some(i) = parts.iter().position(|p| (p.start..p.end).contains(&j))
        {
            let s = self.settings.as_mut().unwrap();
            (s.part, s.cursor, s.in_content, s.follow) = (i, j, true, true);
        }
        self.open_form(form);
    }

    pub(super) fn close_settings(&mut self) {
        self.settings = None;
        self.focus = if self.chat.is_some() { Pane::Chat } else { Pane::List };
    }

    fn load_sessions(&mut self) {
        self.with_client(
            |c| async move { c.sessions().await },
            |app, result| {
                let Some(s) = &mut app.settings else { return };
                match result {
                    Ok(sessions) => {
                        s.sessions = sessions;
                        s.sessions_loaded = true;
                        s.sessions_err.clear();
                    }
                    Err(ApiError::SessionExpired) => app.sign_out("Your session has ended, please log in again"),
                    Err(e) => s.sessions_err = error_text(&e),
                }
            },
        );
    }

    // --- rows ---

    fn rows(&self) -> Vec<Row> {
        let Some(u) = &self.user else { return Vec::new() };
        let Some(s) = &self.settings else { return Vec::new() };
        let a = &u.account;
        let mut rows = vec![
            Row::new(Kind::Profile, "", ""),
            Row::action("copy", "Copy username"),
            Row::action("link", "Copy profile link").hint("Opened, it starts a chat with you"),
            Row::section("Appearance"),
            Row::toggle(
                "colors",
                "Use the terminal's colors",
                self.cfg.terminal_colors(),
                "Its background and palette, so Ostrich fits its theme. Off: Ostrich's own light or dark theme.",
            ),
        ];
        if !self.cfg.terminal_colors() {
            rows.push(Row::new(Kind::Themes, "theme", "Theme"));
        }
        rows.extend([
            Row::new(Kind::Accents, "accent", "Accent color").value(crate::theme::accent_name(&self.cfg.accent)),
            Row::toggle(
                "synclook",
                "Sync the theme with my devices",
                self.cfg.sync_look,
                "The light or dark theme and the accent, the same as the apps' with Sync on (encrypted with your account's key).",
            ),
            Row::section("Account"),
            Row::action("username", "Username")
                .value(format!("@{}", sanitize(&a.username)))
                .form(FormKind::Username),
            Row::action("password", "Password").form(FormKind::Password),
            Row::section("Privacy"),
            Row::toggle(
                "presence",
                "Show when I'm online",
                a.show_presence,
                "Off: nobody sees your online status or when you were last seen.",
            ),
            Row::toggle(
                "receipts",
                "Read receipts",
                a.read_receipts,
                "Off: others don't see when you've read their messages, and you don't see theirs.",
            ),
            Row::section("Notifications"),
            Row::toggle(
                "bell",
                "Bell for new messages",
                self.cfg.bell,
                "The terminal bell rings for messages in other chats. Muted chats stay quiet.",
            ),
            Row::section("Devices"),
        ]);
        if !s.sessions_err.is_empty() {
            rows.push(Row::action("sessions-retry", "Couldn't load the devices: retry").danger());
        } else if !s.sessions_loaded {
            rows.push(Row::action("sessions-loading", "Loading devices…"));
        }
        for session in &s.sessions {
            let name = client_name(&session.client);
            let id = format!("session:{}", session.id);
            if session.current {
                rows.push(Row::action(&id, name).value("This device"));
            } else {
                let value = format!(
                    "Active {} · since {}",
                    when::chat_date(&session.last_used_at),
                    when::date(&session.created_at)
                );
                rows.push(Row::action(&id, name).value(value).hint("Enter logs this device out"));
            }
        }
        rows.extend(self.recovery_rows());
        rows.extend([
            Row::section("Security"),
            Row::action("logoutall", "Log out of all devices").danger().hint(
                "If you think someone else has access to your account. You will need your username, password and OstrichID to log in again.",
            ),
            Row::action("logout", "Log out"),
            Row::section("Danger zone"),
            Row::action("delete", "Delete account").danger().form(FormKind::Delete),
        ]);
        rows
    }

    /// The rows before the first heading are the profile.
    fn parts(&self) -> Vec<Part> {
        let rows = self.rows();
        let mut parts = vec![Part {
            title: "Profile".into(),
            start: 0,
            end: 0,
        }];
        for (i, r) in rows.iter().enumerate() {
            if r.kind == Kind::Section {
                parts.last_mut().unwrap().end = i;
                parts.push(Part {
                    title: r.label.clone(),
                    start: i + 1,
                    end: 0,
                });
            }
        }
        parts.last_mut().unwrap().end = rows.len();
        parts
    }

    fn current_part(&self) -> Part {
        let mut parts = self.parts();
        let i = self.settings.as_ref().map_or(0, |s| s.part).min(parts.len() - 1);
        parts.swap_remove(i)
    }

    fn select_first_row(&mut self) {
        let part = self.current_part();
        let rows = self.rows();
        let first = (part.start..part.end).find(|&i| rows[i].selectable()).unwrap_or(part.start);
        if let Some(s) = &mut self.settings {
            s.cursor = first;
            s.follow = true;
        }
    }

    /// Moves within the part.
    fn move_settings_cursor(&mut self, delta: isize) {
        let rows = self.rows();
        let part = self.current_part();
        let Some(s) = &mut self.settings else { return };
        let mut i = s.cursor as isize + delta;
        while i >= part.start as isize && (i as usize) < part.end {
            if rows[i as usize].selectable() {
                s.cursor = i as usize;
                s.confirming.clear();
                s.follow = true;
                return;
            }
            i += delta;
        }
    }

    fn choose_part(&mut self, part: usize) {
        let count = self.parts().len();
        if let Some(s) = &mut self.settings {
            s.part = part.min(count - 1);
            s.scroll = 0;
            s.confirming.clear();
        }
        self.select_first_row();
    }

    // --- what rows do ---

    fn activate_settings_row(&mut self) {
        let rows = self.rows();
        let Some(s) = &self.settings else { return };
        let Some(r) = rows.get(s.cursor).cloned() else { return };
        if let Some(form) = r.form {
            return self.open_form(form);
        }
        match r.kind {
            Kind::Themes => return self.shift_theme(1),
            Kind::Accents => return self.shift_accent(1),
            _ => {}
        }
        match r.id.as_str() {
            "copy" => {
                let name = format!("@{}", self.user.as_ref().unwrap().account.username);
                if self.copy_text(&name) {
                    self.show_toast(format!("Copied {name}"), false);
                } else {
                    self.show_toast("Couldn't copy", true);
                }
            }
            "link" => self.copy_profile_link(),
            "colors" => {
                self.cfg.colors = if self.cfg.terminal_colors() { "ostrich" } else { "terminal" }.into();
                self.cfg.save();
                self.apply_theme();
            }
            "synclook" => {
                self.cfg.sync_look = !self.cfg.sync_look;
                self.cfg.save();
                self.load_synced_look();
            }
            "presence" => {
                let a = &self.user.as_ref().unwrap().account;
                let (presence, receipts) = (!a.show_presence, a.read_receipts);
                self.set_privacy(presence, receipts);
            }
            "receipts" => {
                let a = &self.user.as_ref().unwrap().account;
                let (presence, receipts) = (a.show_presence, !a.read_receipts);
                self.set_privacy(presence, receipts);
            }
            "bell" => {
                self.cfg.bell = !self.cfg.bell;
                self.cfg.save();
            }
            "sessions-retry" => {
                self.settings.as_mut().unwrap().sessions_err.clear();
                self.load_sessions();
            }
            "logoutall" => {
                if self.confirm_row("logoutall") {
                    self.with_client(
                        |c| async move { c.logout_all().await },
                        |app, result| match result {
                            Ok(()) => app.sign_out("Logged out of all devices"),
                            Err(e) => app.fail(&e),
                        },
                    );
                }
            }
            "logout" => self.log_out(),
            "recovery-retry" => self.load_recovery(),
            "recovery-remove" => {
                if self.confirm_row("recovery-remove") {
                    self.with_client(
                        |c| async move { c.remove_recovery().await },
                        |app, result| match result {
                            Ok(status) => {
                                app.recovery.status = Some(status);
                                app.show_toast("Guardians removed", false);
                            }
                            Err(e) => app.fail(&e),
                        },
                    );
                }
            }
            id if id.starts_with("recovery-cancel:") => {
                let request = id["recovery-cancel:".len()..].to_owned();
                self.with_client(
                    move |c| async move { c.cancel_recovery_request(&request).await },
                    |app, result| match result {
                        Ok(status) => {
                            app.recovery.status = Some(status);
                            app.show_toast("Cancelled. Change your password if someone else knows it.", false);
                        }
                        Err(e) => app.fail(&e),
                    },
                );
            }
            id => {
                if let Some(session) = id.strip_prefix("session:")
                    && !rows[s.cursor].hint.is_empty()
                    && self.confirm_row(id)
                {
                    let session = session.to_owned();
                    self.with_client(
                        |c| async move { c.end_session(&session).await },
                        |app, result| match result {
                            Err(e) => app.fail(&e),
                            Ok(()) => {
                                app.show_toast("The device has been logged out", false);
                                if app.settings.is_some() {
                                    app.load_sessions();
                                }
                            }
                        },
                    );
                }
            }
        }
    }

    /// True on the row's second Enter.
    fn confirm_row(&mut self, id: &str) -> bool {
        let s = self.settings.as_mut().unwrap();
        if s.confirming == id {
            s.confirming.clear();
            return true;
        }
        s.confirming = id.to_owned();
        false
    }

    /// Shown at once, undone if the server says no.
    fn set_privacy(&mut self, presence: bool, receipts: bool) {
        let Some(u) = &mut self.user else { return };
        let before = (u.account.show_presence, u.account.read_receipts);
        (u.account.show_presence, u.account.read_receipts) = (presence, receipts);
        self.with_client(
            move |c| async move { c.set_privacy(presence, receipts).await },
            move |app, result| {
                if let Err(e) = result {
                    if let Some(u) = &mut app.user {
                        (u.account.show_presence, u.account.read_receipts) = before;
                    }
                    app.fail(&e);
                }
            },
        );
    }

    fn shift_theme(&mut self, delta: isize) {
        let i = THEMES.iter().position(|t| t.0 == self.cfg.theme).unwrap_or(0) as isize;
        let next = (i + delta).rem_euclid(THEMES.len() as isize) as usize;
        self.cfg.theme = THEMES[next].0.into();
        self.look_changed();
    }

    fn shift_accent(&mut self, delta: isize) {
        let accents = look::ACCENTS;
        let i = accents.iter().position(|a| a.id == self.cfg.accent).unwrap_or(0) as isize;
        let next = (i + delta).rem_euclid(accents.len() as isize) as usize;
        self.cfg.accent = accents[next].id.into();
        self.look_changed();
    }

    // --- forms ---

    fn open_form(&mut self, kind: FormKind) {
        let Some(s) = &mut self.settings else { return };
        if s.form.as_ref().is_some_and(|f| f.kind == kind) {
            s.form = None;
            return;
        }
        let inputs = match kind {
            FormKind::Username => vec![Input::new("@new_username", 33), Input::new("Password", 128).secret()],
            FormKind::Password => vec![
                Input::new("Current password", 128).secret(),
                Input::new("New password", 128).secret(),
                Input::new("Repeat the new password", 128).secret(),
            ],
            FormKind::Delete => vec![Input::new("Password", 128).secret(), Input::new("OstrichID", 40).secret()],
            FormKind::Guardians => {
                let mut names = Input::new("@friend @friend @friend", 400);
                if let Some(setup) = self.recovery.status.as_ref().and_then(|s| s.setup.as_ref()) {
                    let list: Vec<String> = setup.guardians.iter().map(|g| format!("@{}", g.username)).collect();
                    names.set(&list.join(" "));
                }
                vec![
                    names,
                    Input::new("How many are needed (e.g. 3 of 5: 3)", 2),
                    Input::new("Your OstrichID", 40).secret(),
                ]
            }
            FormKind::Approve(_) => vec![Input::new("The 6-digit code they read you", 7)],
        };
        let Some(s) = &mut self.settings else { return };
        s.form = Some(Form {
            kind,
            inputs,
            focus: 0,
            err: String::new(),
            busy: false,
            confirm_delete: false,
        });
    }

    /// The username can't be changed yet: until when.
    fn username_locked_until(&self) -> Option<String> {
        let at = self.user.as_ref()?.account.next_username_change_at.clone()?;
        when::is_future(&at).then(|| when::date(&at))
    }

    fn form_key(&mut self, key: KeyEvent) {
        let locked = self.username_locked_until().is_some();
        let Some(f) = self.settings.as_mut().and_then(|s| s.form.as_mut()) else {
            return;
        };
        if f.kind == FormKind::Username && locked {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                self.settings.as_mut().unwrap().form = None;
            }
            return;
        }
        let n = f.inputs.len();
        match key.code {
            KeyCode::Esc => self.settings.as_mut().unwrap().form = None,
            KeyCode::Tab | KeyCode::Down => f.focus = (f.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up => f.focus = (f.focus + n - 1) % n,
            KeyCode::Enter if f.focus + 1 < n => f.focus += 1,
            KeyCode::Enter => self.submit_form(),
            _ => {
                if f.inputs[f.focus].key(&key) {
                    f.err.clear();
                    f.confirm_delete = false;
                }
            }
        }
    }

    fn submit_form(&mut self) {
        let Some(f) = self.settings.as_mut().and_then(|s| s.form.as_mut()) else {
            return;
        };
        if f.busy {
            return;
        }
        let value = |i: usize| f.inputs[i].value();
        f.err.clear();
        match f.kind {
            FormKind::Username => {
                let (name, password) = (clean_username(&value(0)), value(1));
                if !valid_username(&name) {
                    f.err = "3–32 characters: letters, digits, _ . -".into();
                    return;
                }
                if password.is_empty() {
                    f.err = "Password is required".into();
                    return;
                }
                f.busy = true;
                self.with_client(
                    move |c| async move { c.change_username(&name, &password).await },
                    |app, result| {
                        app.form_done(result, |app, account| {
                            crate::session::update_user(&account);
                            if let Some(u) = &mut app.user {
                                u.account = account;
                            }
                            app.show_toast("Username changed. Use the new one to log in.", false);
                        })
                    },
                );
            }
            FormKind::Password => {
                let (current, new, repeat) = (value(0), value(1), value(2));
                if current.is_empty() {
                    f.err = "Current password is required".into();
                    return;
                }
                if new.chars().count() < MIN_PASSWORD {
                    f.err = format!("The new password needs at least {MIN_PASSWORD} characters");
                    return;
                }
                if new != repeat {
                    f.err = "The new passwords do not match".into();
                    return;
                }
                f.busy = true;
                self.with_client(
                    move |c| async move { c.change_password(&current, &new).await },
                    |app, result| {
                        app.form_done(result, |app, ()| {
                            app.show_toast("Password changed. Other devices have been logged out.", false);
                        })
                    },
                );
            }
            FormKind::Delete => {
                let (password, id) = (value(0), value(1));
                if password.is_empty() || ostrich_core::crypto::normalize_ostrich_id(&id).is_none() {
                    f.err = "Enter your password and OstrichID".into();
                    return;
                }
                if !f.confirm_delete {
                    f.confirm_delete = true;
                    return;
                }
                f.busy = true;
                self.with_client(
                    move |c| async move { c.delete_account(&password, &id).await },
                    |app, result| match result {
                        Ok(()) => app.sign_out("Your account has been deleted"),
                        Err(e) => app.form_done::<()>(Err(e), |_, ()| {}),
                    },
                );
            }
            FormKind::Guardians => {
                let (names, needed, id) = (value(0), value(1), value(2));
                let Some(id) = ostrich_core::crypto::normalize_ostrich_id(&id) else {
                    f.err = "Enter your OstrichID".into();
                    return;
                };
                let (guardians, threshold) = match self.guardians_from(&names, &needed) {
                    Ok(g) => g,
                    Err(e) => {
                        if let Some(f) = self.settings.as_mut().and_then(|s| s.form.as_mut()) {
                            f.err = e;
                        }
                        return;
                    }
                };
                self.settings.as_mut().unwrap().form.as_mut().unwrap().busy = true;
                let total = guardians.len();
                self.with_client(
                    move |c| async move { c.choose_guardians(&id, &guardians, threshold).await },
                    move |app, result| {
                        app.form_done(result, |app, status| {
                            app.recovery.status = Some(status);
                            app.recovered = false;
                            app.show_toast(format!("On: any {threshold} of your {total} guardians can help you back in"), false);
                        })
                    },
                );
            }
            FormKind::Approve(i) => {
                let code = value(0);
                let Some(friend) = self.recovery.guarding.get(i).filter(|g| g.request.is_some()).cloned() else {
                    f.err = "There is no request to approve".into();
                    return;
                };
                let request = friend.request.as_ref().unwrap();
                if !ostrich_core::recovery_api::same_code(&code, &request.public_key) {
                    f.err =
                        "The code does not match. Do not approve: whoever asks may not be your friend, or the request was tampered with"
                            .into();
                    return;
                }
                f.busy = true;
                let Some(u) = &self.user else { return };
                let (private, own_id) = (u.private_key.clone(), u.account.id.clone());
                self.with_client(
                    move |c| async move { c.approve_recovery(&friend, &code, &private, &own_id).await },
                    |app, result| {
                        app.form_done(result, |app, ()| {
                            app.show_toast("Approved", false);
                            app.load_recovery();
                        })
                    },
                );
            }
        }
    }

    /// The settings' "Recovery through friends".
    fn recovery_rows(&self) -> Vec<Row> {
        let r = &self.recovery;
        let mut rows = vec![Row::section("Recovery through friends")];
        let Some(status) = &r.status else {
            if r.err.is_empty() {
                rows.push(Row::action("recovery-loading", "Loading…"));
            } else {
                rows.push(Row::action("recovery-retry", "Couldn't load: retry").danger());
            }
            return rows;
        };
        let threshold = status.setup.as_ref().map_or("?".to_owned(), |s| s.threshold.to_string());
        for request in &status.requests {
            rows.push(
                Row::action(
                    &format!("recovery-cancel:{}", request.id),
                    "Someone is recovering your account: Enter cancels it",
                )
                .danger()
                .hint(format!(
                    "Asked on {} from {}, with your password. {} of {threshold} guardians have approved; they can get in after {}. If it is not you, cancel it and change your password.",
                    when::date_time(&request.created_at),
                    client_name(&request.client),
                    request.approvals,
                    when::date_time(&request.ready_at)
                )),
            );
        }
        let mut guardians = Row::action("guardians", "Guardians")
            .value("Off")
            .hint("Friends who can give your OstrichID back if you lose it.")
            .form(FormKind::Guardians);
        if let Some(setup) = &status.setup {
            let names: Vec<String> = setup.guardians.iter().map(|g| format!("@{}", sanitize(&g.username))).collect();
            guardians = guardians.value(format!("{} of {}: {}", setup.threshold, names.len(), names.join(" ")));
        }
        rows.push(guardians);
        if status.setup.is_some() {
            rows.push(Row::action("recovery-remove", "Remove guardians").danger());
        }
        for (i, friend) in r.guarding.iter().enumerate() {
            let mut row = Row::action(
                &format!("guard:{}", friend.setup_id),
                &format!("Guardian for @{}", sanitize(&friend.owner.username)),
            )
            .value(format!("{} of {} needed", friend.threshold, friend.total));
            match &friend.request {
                None => {}
                Some(req) if req.approved => {
                    row = row.value("you approved").hint(format!(
                        "They can get in after {}, once enough guardians have approved.",
                        when::date_time(&req.ready_at)
                    ));
                }
                Some(_) => row = row.value("asks for help").danger().form(FormKind::Approve(i)),
            }
            rows.push(row);
        }
        rows
    }

    /// A form's answer: an error stays in the form, success closes it.
    fn form_done<T>(&mut self, result: Result<T, ApiError>, ok: impl FnOnce(&mut App, T)) {
        match result {
            Err(ApiError::SessionExpired) => self.sign_out("Your session has ended, please log in again"),
            Err(e) => {
                if let Some(f) = self.settings.as_mut().and_then(|s| s.form.as_mut()) {
                    f.busy = false;
                    f.confirm_delete = false;
                    f.err = error_text(&e);
                }
            }
            Ok(v) => {
                if let Some(s) = &mut self.settings {
                    s.form = None;
                }
                ok(self, v);
            }
        }
    }

    pub(super) fn settings_paste(&mut self, text: &str) -> bool {
        let Some(f) = self.settings.as_mut().and_then(|s| s.form.as_mut()) else {
            return false;
        };
        f.inputs[f.focus].insert(text);
        true
    }

    // --- keys and mouse ---

    pub(super) fn settings_key(&mut self, key: KeyEvent) {
        if self.settings.as_ref().is_some_and(|s| s.form.is_some()) {
            return self.form_key(key);
        }
        let rows = self.rows();
        let Some(s) = &self.settings else { return };
        let (in_content, part, cursor) = (s.in_content, s.part, s.cursor);
        let kind = rows.get(cursor).map(|r| r.kind);
        let on_value = in_content && matches!(kind, Some(Kind::Themes | Kind::Accents));
        let shift = |app: &mut App, d: isize| {
            if kind == Some(Kind::Themes) {
                app.shift_theme(d)
            } else {
                app.shift_accent(d)
            }
        };
        let leave_part = |app: &mut App| {
            let s = app.settings.as_mut().unwrap();
            s.in_content = false;
            s.confirming.clear();
        };
        let enter_part = |app: &mut App| {
            app.settings.as_mut().unwrap().in_content = true;
            app.select_first_row();
        };
        match key.code {
            // Out of the part first, then out of Settings.
            KeyCode::Esc | KeyCode::Char('q') if in_content => leave_part(self),
            KeyCode::Esc | KeyCode::Char('q') => self.close_settings(),
            KeyCode::Up | KeyCode::Char('k') if in_content => self.move_settings_cursor(-1),
            KeyCode::Up | KeyCode::Char('k') => self.choose_part(part.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') if in_content => self.move_settings_cursor(1),
            KeyCode::Down | KeyCode::Char('j') => self.choose_part(part + 1),
            KeyCode::Left | KeyCode::Char('h') if on_value => shift(self, -1),
            KeyCode::Left | KeyCode::Char('h') => leave_part(self),
            KeyCode::Right | KeyCode::Char('l') if on_value => shift(self, 1),
            KeyCode::Right | KeyCode::Char('l') if !in_content => enter_part(self),
            KeyCode::Enter | KeyCode::Char(' ') if in_content => self.activate_settings_row(),
            KeyCode::Enter | KeyCode::Char(' ') => enter_part(self),
            KeyCode::Tab if self.wide() => self.focus = Pane::List,
            _ => {}
        }
    }

    pub(super) fn settings_mouse(&mut self, ev: MouseEvent) {
        let zones = self.zones_at(ev.column, ev.row);
        if self.settings.as_ref().is_some_and(|s| s.form.is_some()) {
            let MouseEventKind::Down(MouseButton::Left) = ev.kind else { return };
            for zone in &zones {
                match zone {
                    Zone::SetField(i) => {
                        let f = self.settings.as_mut().unwrap().form.as_mut().unwrap();
                        f.focus = (*i).min(f.inputs.len() - 1);
                        return;
                    }
                    Zone::SetSubmit => {
                        if self.username_locked_until().is_some() {
                            self.settings.as_mut().unwrap().form = None;
                        } else {
                            self.submit_form();
                        }
                        return;
                    }
                    _ => {}
                }
            }
            // A click outside the form closes it.
            if !zones.contains(&Zone::SetForm) {
                self.settings.as_mut().unwrap().form = None;
            }
            return;
        }
        match ev.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if zones.contains(&Zone::SetBody) => {
                let s = self.settings.as_mut().unwrap();
                s.scroll = if ev.kind == MouseEventKind::ScrollUp {
                    s.scroll.saturating_sub(WHEEL_LINES)
                } else {
                    s.scroll + WHEEL_LINES
                };
                return;
            }
            MouseEventKind::Down(MouseButton::Left) => {}
            _ => return,
        }
        for zone in zones {
            match zone {
                Zone::SetClose => self.close_settings(),
                Zone::SetPart(i) => {
                    self.focus = Pane::Settings;
                    self.choose_part(i);
                    self.settings.as_mut().unwrap().in_content = true;
                }
                Zone::SetTheme(i) => {
                    self.focus = Pane::Settings;
                    self.cfg.theme = THEMES[i].0.into();
                    self.look_changed();
                }
                Zone::SetAccent(i) => {
                    self.focus = Pane::Settings;
                    self.cfg.accent = look::ACCENTS[i].id.into();
                    self.look_changed();
                }
                Zone::SetRow(i) => {
                    self.focus = Pane::Settings;
                    let s = self.settings.as_mut().unwrap();
                    if s.cursor != i {
                        s.confirming.clear();
                    }
                    (s.cursor, s.in_content) = (i, true);
                    self.activate_settings_row();
                }
                _ => continue,
            }
            return;
        }
    }

    pub(super) fn settings_hints(&self) -> String {
        let Some(s) = &self.settings else { return String::new() };
        if s.form.is_some() {
            return "Tab next field  Enter next / submit  Esc close".into();
        }
        if !s.in_content {
            return "↑↓ part  Enter open  Esc close Settings".into();
        }
        let rows = self.rows();
        let value = rows.get(s.cursor).is_some_and(|r| matches!(r.kind, Kind::Themes | Kind::Accents));
        if value {
            return "←→ change  ↑↓ move  Esc back".into();
        }
        "↑↓ move  Enter choose  Esc back".into()
    }

    // --- view ---

    /// The chosen part's rows, `w` cells wide; with where each row starts.
    fn settings_body(&self, w: usize) -> (Para, Vec<Option<usize>>) {
        let p = self.pal;
        let s = self.settings.as_ref().unwrap();
        let cw = w.saturating_sub(4).min(76);
        let rows = self.rows();
        let part = self.current_part();
        let mut at = vec![None; rows.len()];
        let mut body = Para::default();
        let pad = |mut spans: Vec<Span<'static>>| {
            spans.insert(0, Span::raw("  "));
            Line::from(spans)
        };
        body.blank();
        let focused = self.focus == Pane::Settings && s.in_content;
        for (i, r) in rows.iter().enumerate().take(part.end).skip(part.start) {
            at[i] = Some(body.lines.len());
            if r.kind == Kind::Profile {
                let name = format!("@{}", sanitize(&self.user.as_ref().unwrap().account.username));
                body.push(pad(vec![self.bold(name, p.text)]));
                body.push(pad(vec![
                    self.seg(clip("Friends start chats with you by your @username.", cw), p.muted),
                ]));
                body.blank();
                continue;
            }
            let selected = focused && i == s.cursor;
            let fg = if r.danger { p.danger } else { p.text };
            let label = if s.confirming == r.id {
                match r.id.as_str() {
                    "logoutall" => "Press Enter again to log out on all devices".to_owned(),
                    _ => "Press Enter again to log this device out".to_owned(),
                }
            } else {
                r.label.clone()
            };
            let bar = if selected { self.seg("▌ ", p.accent) } else { Span::raw("  ") };
            let label = if selected { self.bold(label, fg) } else { self.seg(label, fg) };
            match r.kind {
                Kind::Themes | Kind::Accents => {
                    let mut parts = vec![(Span::raw("  "), None), (bar, None), (label.clone(), Some(Zone::SetRow(i)))];
                    let mut options: Vec<(Span<'static>, Option<Zone>)> = Vec::new();
                    if r.kind == Kind::Themes {
                        for (j, (id, name)) in THEMES.iter().enumerate() {
                            if j > 0 {
                                options.push((Span::raw("  "), None));
                            }
                            let span = if self.cfg.theme == *id {
                                self.bold(*name, p.accent)
                            } else {
                                self.seg(*name, p.muted)
                            };
                            options.push((span, Some(Zone::SetTheme(j))));
                        }
                    } else {
                        for (j, a) in look::ACCENTS.iter().enumerate() {
                            let color = crate::theme::Palette::new(p.terminal, p.mode, a.id).accent;
                            let mark = if a.id == self.cfg.accent { "[●]" } else { " ● " };
                            options.push((self.seg(mark, color), Some(Zone::SetAccent(j))));
                        }
                    }
                    let used: usize = parts.iter().map(|(s, _)| width(&s.content)).sum();
                    let ow: usize = options.iter().map(|(s, _)| width(&s.content)).sum();
                    if used + ow < cw + 2 {
                        parts.push((Span::raw(" ".repeat(cw + 2 - used - ow)), None));
                        parts.extend(options);
                        body.push_parts(parts);
                    } else {
                        // Too narrow for both: the options under the label.
                        body.push_parts(parts);
                        let mut under = vec![(Span::raw("    "), None)];
                        under.extend(options);
                        body.push_parts(under);
                    }
                }
                _ => {
                    let mut right = Vec::new();
                    match r.kind {
                        Kind::Toggle if r.on => right.push(self.bold("on", p.accent)),
                        Kind::Toggle => right.push(self.seg("off", p.muted)),
                        _ => {
                            if !r.value.is_empty() {
                                let room = cw.saturating_sub(width(&label.content) + 4).max(cw / 3);
                                if s.confirming != r.id {
                                    right.push(self.seg(clip(&r.value, room), p.muted));
                                }
                            }
                            if r.form.is_some() {
                                right.push(self.seg(" ›", p.muted));
                            }
                        }
                    }
                    let line = row(vec![bar, label], right, cw);
                    body.push_zone(pad(line.spans), Zone::SetRow(i));
                }
            }
            if selected && !r.hint.is_empty() {
                for h in wrap(&r.hint, cw.saturating_sub(4)) {
                    body.push_zone(pad(vec![Span::raw("  "), self.seg(h, p.muted)]), Zone::SetRow(i));
                }
            }
        }
        body.blank();
        (body, at)
    }

    pub(super) fn draw_settings(&mut self, buf: &mut Buffer, area: Rect) {
        let p = self.pal;
        let w = area.width as usize;
        let parts = self.parts();
        let part = self.current_part();
        let parts_w = if area.width >= PARTS_FROM { PARTS_WIDTH } else { 0 };
        let (in_content, chosen) = {
            let s = self.settings.as_ref().unwrap();
            (s.in_content, s.part)
        };

        let mut head = Para::default();
        let mut title: Vec<(Span<'static>, Option<Zone>)> = Vec::new();
        if parts_w == 0 && in_content {
            title.push((self.seg(" ‹ ", p.accent), Some(Zone::SetClose)));
            title.push((self.bold(part.title.clone(), p.text), None));
        } else {
            title.push((self.bold(" Settings", p.text), None));
            if parts_w > 0 {
                title.push((self.seg(format!("  ›  {}", part.title), p.muted), None));
            }
        }
        let used: usize = title.iter().map(|(s, _)| width(&s.content)).sum();
        let close = "Esc close ";
        title.push((Span::raw(" ".repeat(w.saturating_sub(used + width(close)))), None));
        title.push((self.seg(close, p.muted), Some(Zone::SetClose)));
        head.push_parts(title);
        head.push(self.seg("─".repeat(w), p.line));
        self.place(buf, &head, area.x, area.y, area.width, 2);

        let area_h = area.height.saturating_sub(2);
        let body_y = area.y + 2;
        let parts_focused = self.focus == Pane::Settings && !in_content;
        let draw_parts = |app: &mut App, buf: &mut Buffer, x: u16, pw: u16| {
            let mut para = Para::default();
            para.blank();
            for (i, pt) in parts.iter().enumerate() {
                let line = if i == chosen {
                    Line::from(vec![
                        app.seg("▌ ", if parts_focused { p.accent } else { p.muted }),
                        app.bold(clip(&pt.title, pw as usize - 3), p.text),
                    ])
                } else {
                    Line::from(vec![Span::raw("  "), app.seg(clip(&pt.title, pw as usize - 3), p.muted)])
                };
                para.push_zone(line, Zone::SetPart(i));
            }
            app.place(buf, &para, x, body_y, pw, area_h);
        };
        let (content_x, content_w) = if parts_w > 0 {
            draw_parts(self, buf, area.x, parts_w);
            let line_style = style(p.line, p.bg);
            for y in body_y..body_y + area_h {
                buf.set_string(area.x + parts_w, y, "│", line_style);
            }
            // The rule above meets the divider.
            buf.set_string(area.x + parts_w, area.y + 1, "┬", line_style);
            (area.x + parts_w + 1, area.width - parts_w - 1)
        } else if in_content {
            (area.x, area.width)
        } else {
            draw_parts(self, buf, area.x, area.width);
            return self.draw_form(buf);
        };

        let (mut body, at) = self.settings_body(content_w as usize);
        let s = self.settings.as_mut().unwrap();
        let h = area_h as usize;
        if std::mem::take(&mut s.follow)
            && let Some(top) = at.get(s.cursor).copied().flatten()
        {
            let bottom = at.iter().skip(s.cursor + 1).find_map(|a| *a).unwrap_or(body.lines.len());
            if bottom.saturating_sub(s.scroll) > h {
                s.scroll = bottom - h;
            }
            if top < s.scroll {
                s.scroll = top;
            }
        }
        s.scroll = s.scroll.min(body.lines.len().saturating_sub(h));
        let scroll = s.scroll;
        body.lines.drain(..scroll.min(body.lines.len()));
        body.zones = body
            .zones
            .into_iter()
            .filter(|z| z.0 >= scroll)
            .map(|(l, x, zw, z)| (l - scroll, x, zw, z))
            .collect();
        self.zones.push((Rect::new(content_x, body_y, content_w, area_h), Zone::SetBody));
        self.place(buf, &body, content_x, body_y, content_w, area_h);
        self.draw_form(buf);
    }

    /// The open form, in a window over Settings.
    fn draw_form(&mut self, buf: &mut Buffer) {
        let Some(kind) = self.settings.as_ref().and_then(|s| s.form.as_ref()).map(|f| f.kind) else {
            return;
        };
        let p = self.pal;
        let w = (self.width as usize).saturating_sub(4).min(60);
        let inner = w.saturating_sub(4);
        let title = match kind {
            FormKind::Username => "Username",
            FormKind::Password => "Password",
            FormKind::Delete => "Delete account",
            FormKind::Guardians => "Guardians",
            FormKind::Approve(_) => "Approve the request",
        };
        let mut body = Para::default();
        if kind == FormKind::Username
            && let Some(date) = self.username_locked_until()
        {
            body.blank();
            body.wrapped(&format!("You can change it again on {date}."), inner, |s| self.seg(s, p.muted));
            body.blank();
            body.push_zone(self.button("Close", inner, true), Zone::SetSubmit);
            let para = self.boxed(title, body, w);
            return self.overlay(buf, &para, Some(Zone::SetForm));
        }
        let intro = match kind {
            FormKind::Username => {
                "You log in with your username, and others find you by it. It can be changed once every 28 days.".to_owned()
            }
            FormKind::Password => "Your other devices will be logged out.".to_owned(),
            FormKind::Delete => {
                "Deletes your account, all your chats (for the people you talk to as well) and your messages. This cannot be undone."
                    .to_owned()
            }
            FormKind::Guardians => format!(
                "Choose {} to {} people you have a chat with, who know your voice and will not all lose their phones at once; they are told they were chosen. Your OstrichID is split here into shares, each encrypted for one of them: the server and any one friend learn nothing. More needed are safer against friends who team up, fewer still work if some cannot be reached.",
                ostrich_core::recovery_api::MIN_GUARDIANS,
                ostrich_core::recovery_api::MAX_GUARDIANS
            ),
            FormKind::Approve(i) => {
                let name = self
                    .recovery
                    .guarding
                    .get(i)
                    .map_or("your friend".to_owned(), |g| format!("@{}", sanitize(&g.owner.username)));
                format!(
                    "Call or meet {name} and ask them to read you the 6-digit code on their new device. Approve only if you heard it from them, by voice or face to face: someone with their password could be pretending."
                )
            }
        };
        body.blank();
        body.wrapped(&intro, inner, |s| self.seg(s, p.text));
        body.blank();
        let f = self.settings.as_ref().unwrap().form.as_ref().unwrap();
        let mut fields = Vec::new();
        for i in 0..f.inputs.len() {
            let focused = f.focus == i;
            fields.push((body.lines.len(), i, focused));
            body.push_zone(
                Line::from(vec![
                    self.bold("> ", if focused { p.accent } else { p.muted }),
                    self.seg(" ".repeat(inner - 2), p.text),
                ]),
                Zone::SetField(i),
            );
        }
        if !f.err.is_empty() {
            body.blank();
            body.wrapped(&sanitize(&f.err), inner, |s| self.seg(s, p.danger));
        }
        let label = match kind {
            _ if f.busy => "…",
            FormKind::Delete if f.confirm_delete => "Delete forever? Press Enter again",
            FormKind::Username => "Change username",
            FormKind::Password => "Change password",
            FormKind::Delete => "Delete account",
            FormKind::Guardians => "Save the guardians",
            FormKind::Approve(_) => "Approve",
        };
        body.blank();
        let button = if kind == FormKind::Delete {
            center(vec![self.bold(format!("[ {label} ]"), p.danger)], inner)
        } else {
            self.button(label, inner, !f.busy)
        };
        body.push_zone(button, Zone::SetSubmit);
        let para = self.boxed(title, body, w);
        let x = self.width.saturating_sub(para.width() as u16) / 2;
        let y = self.height.saturating_sub(para.lines.len() as u16) / 2;
        let fits = para.lines.len() as u16 <= self.height;
        self.overlay(buf, &para, Some(Zone::SetForm));
        if !fits {
            return;
        }
        let f = self.settings.as_ref().unwrap().form.as_ref().unwrap();
        for (line, i, focused) in fields {
            let rect = Rect::new(x + 4, y + 1 + line as u16, inner.saturating_sub(2) as u16, 1);
            f.inputs[i].draw(
                buf,
                rect,
                style(p.text, p.bg),
                style(p.muted, p.bg),
                style(p.accent, p.bg),
                focused && !f.busy,
            );
        }
    }
}
