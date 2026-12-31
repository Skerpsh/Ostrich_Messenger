//! The terminal app, laid out like the web app: the chats list on the left
//! and the open chat on the right; on a narrow terminal one of them at a
//! time. Everything on screen is kept here and changed only on the main
//! task: work on the network runs in the background and hands back a
//! function that applies its result.

mod auth;
mod chat;
mod disappear;
mod files;
mod frame;
mod groups;
mod letters;
mod list;
mod markup;
mod menu;
mod outbox;
mod qr;
mod qrlogin;
mod realtime;
mod recoverlogin;
mod recovery;
mod serverview;
mod settings;
mod synclook;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::time::{Duration, Instant};

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use ostrich_core::api::{self, Account, ApiError, Chat, Client, ClientConfig};
use ostrich_core::group::GroupKey;
use ostrich_core::groups::SignedGroup;
use ostrich_core::known::KnownKeys;
use ostrich_core::payload::Payload;
use ostrich_core::realtime::Event;
use ostrich_core::show::Me;
use ratatui::layout::Rect;
use tokio::sync::mpsc::UnboundedSender;
use zeroize::Zeroizing;

use crate::cache::{self, CacheFile};
use crate::config::Config;
use crate::session::{self, Saved};
use crate::theme::{Mode, Palette};
use crate::{known, server};

pub use frame::draw;

/// Terminals at least this wide show the chats list next to the chat.
const WIDE: u16 = 96;
const TOAST_FOR: Duration = Duration::from_secs(4);
/// "typing…" lasts this long after the last signal.
const TYPING_FOR: Duration = Duration::from_secs(6);
/// How often the cache is written when it changed.
const CACHE_EVERY: Duration = Duration::from_secs(10);

/// What the main task acts on.
pub enum Msg {
    Term(TermEvent),
    /// The result of work in the background, to apply.
    Apply(Apply),
    /// Every second: relative times, "typing…", the outbox, the cache.
    Tick,
    /// An event of the session's connection (by its generation).
    Realtime(u64, RealtimeMsg),
}

pub type Apply = Box<dyn FnOnce(&mut App) + Send>;

pub enum RealtimeMsg {
    Connected,
    Offline,
    Event(Box<Event>),
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Auth,
    /// A new account's OstrichID, shown once.
    OstrichId,
    Main,
}

/// The part of the main screen that has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    List,
    Chat,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    Offline,
    Connecting,
    Online,
}

/// What a click hits: places drawn on the last frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Zone {
    AuthField(usize),
    AuthSubmit,
    AuthMode(bool),
    AuthRemember,
    IdSaved,
    IdCopy,
    IdContinue,
    Me,
    ListSearch,
    ListNew,
    ListRows,
    ListRow(usize),
    ChatHeader,
    ChatBack,
    ChatKeyWarning,
    ChatError,
    ChatCancel,
    ChatPinned,
    ChatUnblock,
    ChatOlder,
    Messages,
    MessageLine(usize),
    /// A reply's quote: a click shows the quoted message.
    QuoteLine(usize),
    Composer,
    Menu,
    MenuItem(usize),
    MenuReaction(usize),
    Safety,
    SafetyConfirm,
    Prompt,
    SetClose,
    SetPart(usize),
    SetRow(usize),
    SetTheme(usize),
    SetAccent(usize),
    SetBody,
    SetField(usize),
    SetSubmit,
    SetForm,
    Qr,
    AuthRecover,
    RecoverField(usize),
    RecoverSubmit,
    RecoverForget,
    RecoverBack,
    ServerView,
    ServerViewClose,
    AuthQr,
    QrLoginBack,
    /// A chosen file's ✕.
    Unpick(usize),
}

/// The signed-in account.
pub struct User {
    pub client: Client,
    pub account: Account,
    pub private_key: Zeroizing<[u8; 32]>,
    /// Right after registering: the new OstrichID, shown once.
    pub new_id: Option<String>,
}

/// What a prompt does with the answer.
pub type PromptDone = Box<dyn FnOnce(&mut App, String) + Send>;

/// A one-line question over the screen (an emoji to react with, ...).
pub struct Prompt {
    pub title: String,
    pub hint: String,
    pub input: crate::input::Input,
    pub done: PromptDone,
}

pub struct App {
    tx: UnboundedSender<Msg>,
    pub width: u16,
    pub height: u16,
    pub cfg: Config,
    /// The terminal's background is dark (the "system" theme).
    system_dark: bool,
    pub pal: Palette,
    pub stage: Stage,
    pub auth: auth::AuthState,
    pub user: Option<User>,
    /// OstrichID screen: "I have saved it" checked; Ctrl+C pressed once.
    pub id_saved: bool,
    quit_armed: bool,
    /// The session is kept for the next start ("Remember me"), or will be
    /// once the new account's OstrichID is confirmed.
    remembered: bool,
    remember_later: bool,
    /// The account was just recovered here: its guardians are to be chosen again.
    pub recovered: bool,
    pub recovery: recovery::Recovery,

    pub conn: Conn,
    conn_gen: u64,
    /// When the server was last told the user is here.
    alive_at: Option<Instant>,
    /// "If I disappear" went off: said once.
    disappear_shown: bool,
    ws: Option<UnboundedSender<realtime::Command>>,
    /// Online and last seen, by user.
    pub presence: HashMap<String, (bool, Option<String>)>,
    typing_until: HashMap<(String, String), Instant>,

    /// Groups' keys by chat and epoch, those being fetched, and groups with a
    /// key from someone whose account key has changed.
    pub group_keys: HashMap<String, BTreeMap<u32, GroupKey>>,
    keys_loading: HashSet<String>,
    pub distrusted: HashSet<String>,
    pub signed: HashMap<String, SignedGroup>,
    /// Sealed letters opened here: what they held, by message.
    pub opened: HashMap<String, Payload>,
    /// Sealed letters being opened, or opened, this session.
    pub letters: letters::Letters,
    /// Contacts' keys as first seen here, and users whose key has changed.
    pub known: KnownKeys,
    pub key_changed: HashSet<String>,

    pub chats: Vec<Chat>,
    pub chats_loaded: bool,
    pub list: list::ListState,
    pub chat: Option<chat::ChatState>,
    /// Settings, in the chat's place while open.
    pub settings: Option<settings::SettingsState>,
    pub focus: Pane,
    pub outbox: Vec<outbox::Outgoing>,
    /// Unsent text per chat (while the CLI runs).
    pub drafts: HashMap<String, String>,
    /// The local cache of a remembered session.
    cache: Option<CacheFile>,
    cache_written: Vec<u8>,
    cache_at: Instant,

    pub menu: Option<menu::Menu>,
    pub safety: Option<menu::Safety>,
    pub help: Option<usize>,
    pub prompt: Option<Prompt>,
    /// A QR code over the screen: its title and text.
    pub qr: Option<(String, String)>,
    pub server_view: Option<serverview::ServerView>,
    pub toast: Option<(String, bool, Instant)>,
    title: String,
    /// Where things were drawn, for the mouse.
    pub zones: Vec<(Rect, Zone)>,
    /// Kept open: on X11 what was copied lasts as long as its owner.
    clipboard: Option<arboard::Clipboard>,
    pub quit: bool,
}

pub fn client(token: Option<&str>) -> Client {
    let mut config = ClientConfig::new(server::url(), "cli");
    config.proxy = server::proxy().map(str::to_owned);
    let client = Client::new(config).expect("the HTTP client starts");
    match token {
        Some(t) => client.with_token(t),
        None => client,
    }
}

impl App {
    pub fn new(tx: UnboundedSender<Msg>, system_dark: bool, saved: Option<Saved>) -> App {
        let cfg = Config::load();
        let mut app = App {
            tx,
            width: 0,
            height: 0,
            pal: Palette::new(true, Mode::Dark, &cfg.accent),
            cfg,
            system_dark,
            stage: Stage::Auth,
            auth: auth::AuthState::new(),
            user: None,
            id_saved: false,
            quit_armed: false,
            remembered: false,
            remember_later: false,
            recovered: false,
            recovery: Default::default(),
            conn: Conn::Offline,
            conn_gen: 0,
            alive_at: None,
            disappear_shown: false,
            ws: None,
            presence: HashMap::new(),
            typing_until: HashMap::new(),
            group_keys: HashMap::new(),
            keys_loading: HashSet::new(),
            distrusted: HashSet::new(),
            signed: HashMap::new(),
            opened: HashMap::new(),
            letters: HashMap::new(),
            known: KnownKeys::default(),
            key_changed: HashSet::new(),
            chats: Vec::new(),
            chats_loaded: false,
            list: list::ListState::new(),
            chat: None,
            settings: None,
            focus: Pane::List,
            outbox: Vec::new(),
            drafts: HashMap::new(),
            cache: None,
            cache_written: Vec::new(),
            cache_at: Instant::now(),
            menu: None,
            safety: None,
            help: None,
            prompt: None,
            qr: None,
            server_view: None,
            toast: None,
            title: String::new(),
            zones: Vec::new(),
            clipboard: None,
            quit: false,
        };
        app.apply_theme();
        if let Some(saved) = saved {
            app.remembered = true;
            let token = saved.token.clone();
            app.start_session(User {
                client: client(Some(&saved.token)),
                account: saved.user,
                private_key: saved.private_key,
                new_id: None,
            });
            let cache = cache::load(&app.user.as_ref().unwrap().account.id);
            app.cache = Some(cache);
            app.restore_cache();
            app.verify_session(token);
        }
        app
    }

    // --- background work ---

    /// Runs `work` in the background; what it returns is applied here.
    pub fn task<F, G>(&self, work: F)
    where
        F: Future<Output = G> + Send + 'static,
        G: FnOnce(&mut App) + Send + 'static,
    {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let apply = work.await;
            let _ = tx.send(Msg::Apply(Box::new(apply)));
        });
    }

    /// Runs `work` with the session's client; its result is applied only
    /// while the same session is on.
    pub fn with_client<F, Fut, T>(&self, work: F, then: impl FnOnce(&mut App, T) + Send + 'static)
    where
        F: FnOnce(Client) -> Fut,
        Fut: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let Some(user) = &self.user else { return };
        let token = user.client.token().unwrap_or_default().to_owned();
        let fut = work(user.client.clone());
        self.task(async move {
            let result = fut.await;
            Box::new(move |app: &mut App| {
                if app.user.as_ref().and_then(|u| u.client.token()) == Some(token.as_str()) {
                    then(app, result);
                }
            })
        });
    }

    pub fn show_toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some((text.into(), error, Instant::now()));
    }

    /// Shows an error; an expired session logs out.
    pub fn fail(&mut self, e: &ApiError) {
        if matches!(e, ApiError::SessionExpired) {
            return self.sign_out("Your session has ended, please log in again");
        }
        self.show_toast(error_text(e), true);
    }

    // --- theme ---

    pub fn mode(&self) -> Mode {
        match self.cfg.theme.as_str() {
            "light" => Mode::Light,
            "dark" => Mode::Dark,
            _ if self.system_dark => Mode::Dark,
            _ => Mode::Light,
        }
    }

    pub fn apply_theme(&mut self) {
        self.pal = Palette::new(self.cfg.terminal_colors(), self.mode(), &self.cfg.accent);
        if let Some(c) = &mut self.chat {
            c.drawn.clear();
        }
    }

    /// Light or dark (leaving "system"); with the terminal's colors there
    /// is nothing to switch: it says where.
    pub fn toggle_theme(&mut self) {
        if self.cfg.terminal_colors() {
            return self.show_toast("Ostrich uses the terminal's colors: switch it in Settings → Appearance", false);
        }
        self.cfg.theme = if self.pal.mode == Mode::Dark { "light" } else { "dark" }.into();
        self.look_changed();
    }

    // --- layout ---

    pub fn wide(&self) -> bool {
        self.width >= WIDE
    }

    /// The width of the chats list inside the frame.
    pub fn sidebar_width(&self) -> u16 {
        if !self.wide() {
            return self.width.saturating_sub(2);
        }
        (self.width * 30 / 100).clamp(28, 40)
    }

    /// The width of the chat inside the frame.
    pub fn pane_width(&self) -> u16 {
        if !self.wide() {
            return self.width.saturating_sub(2);
        }
        self.width.saturating_sub(3 + self.sidebar_width())
    }

    /// The height of the panes inside the frame.
    pub fn inner_height(&self) -> u16 {
        self.height.saturating_sub(3).max(1)
    }

    pub fn showing_chat(&self) -> bool {
        self.chat.is_some() && (self.wide() && self.settings.is_none() || self.focus == Pane::Chat)
    }

    pub fn showing_settings(&self) -> bool {
        self.settings.is_some() && (self.wide() || self.focus == Pane::Settings)
    }

    pub fn showing_list(&self) -> bool {
        self.wide() || self.focus == Pane::List
    }

    // --- the account ---

    pub fn own_id(&self) -> &str {
        self.user.as_ref().map_or("", |u| u.account.id.as_str())
    }

    /// The account, as decryption needs it.
    pub fn me(&self) -> Option<Me<'_>> {
        let u = self.user.as_ref()?;
        Some(Me {
            id: &u.account.id,
            private_key: &u.private_key,
            group_keys: &self.group_keys,
            signed: &self.signed,
            opened: &self.opened,
        })
    }

    pub fn chat_by_id(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|c| c.id == id)
    }

    /// The chat's name: the other member, the group's name, "Saved messages".
    pub fn chat_name(&self, chat: &Chat) -> String {
        match self.me() {
            Some(me) => ostrich_core::show::chat_title(&me, chat),
            None => chat.username.clone(),
        }
    }

    // --- the session ---

    fn start_session(&mut self, user: User) {
        self.known = known::load(&user.account.id);
        self.stage = if user.new_id.is_some() { Stage::OstrichId } else { Stage::Main };
        self.id_saved = false;
        self.quit_armed = false;
        self.user = Some(user);
        self.presence.clear();
        self.typing_until.clear();
        self.reset_groups();
        self.key_changed.clear();
        self.chats.clear();
        self.chats_loaded = false;
        self.chat = None;
        self.settings = None;
        self.menu = None;
        self.outbox.clear();
        self.drafts.clear();
        self.focus = Pane::List;
        self.list = list::ListState::new();
        self.auth.reset();
        self.load_chats();
        self.connect();
        self.ensure_signing_key();
        self.load_synced_look();
        self.alive_at = None;
        self.disappear_shown = false;
        self.still_here();
        self.recovery = Default::default();
        self.load_recovery();
    }

    fn reset_groups(&mut self) {
        self.group_keys.clear();
        self.keys_loading.clear();
        self.distrusted.clear();
        self.signed.clear();
        self.opened.clear();
        self.letters.clear();
    }

    /// Checks a remembered session with the server: an expired one goes back
    /// to the login screen; offline, the CLI starts with what it remembered
    /// and catches up once connected.
    fn verify_session(&mut self, token: String) {
        self.with_client(
            |c| async move { c.me().await },
            move |app, result| match result {
                Err(ApiError::SessionExpired) => app.sign_out("Your session has ended, please log in again"),
                Err(_) => app.show_toast("Offline: showing what was saved", true),
                Ok(account) => {
                    let _ = token;
                    session::update_user(&account);
                    if let Some(u) = &mut app.user {
                        u.account = account;
                    }
                }
            },
        );
    }

    /// Admins add this user with the signing key the server has, so it
    /// should have it as soon as the session starts.
    fn ensure_signing_key(&self) {
        let Some(u) = &self.user else { return };
        let key = u.private_key.clone();
        self.with_client(move |c| async move { c.set_signing_key(&key).await }, |_, _| {});
    }

    /// Keeps the session for the next start.
    fn remember_session(&mut self) {
        let Some(u) = &self.user else { return };
        let (token, account, key) = (
            u.client.token().unwrap_or_default().to_owned(),
            u.account.clone(),
            u.private_key.clone(),
        );
        self.task(async move {
            let saved = session::save(&token, &account, &key).await;
            Box::new(move |app: &mut App| match saved {
                Err(e) => app.show_toast(format!("Couldn't remember the session: {e}"), true),
                Ok(in_keyring) => {
                    app.remembered = true;
                    if app.cache.is_none() {
                        app.cache = Some(CacheFile::default());
                    }
                    // Not over something said just before.
                    if !in_keyring && app.toast.is_none() {
                        app.show_toast("Remembered in your config directory (no system keyring found)", false);
                    }
                }
            })
        });
    }

    /// Drops the session (and forgets a remembered one) and goes back to
    /// the login screen.
    pub fn sign_out(&mut self, notice: &str) {
        self.close_connection();
        let remembered = std::mem::take(&mut self.remembered);
        self.remember_later = false;
        let user_id = self.own_id().to_owned();
        self.cache = None;
        self.cache_written.clear();
        self.user = None;
        self.chats.clear();
        self.chat = None;
        self.settings = None;
        self.focus = Pane::List;
        self.outbox.clear();
        self.drafts.clear();
        self.menu = None;
        self.prompt = None;
        self.qr = None;
        self.server_view = None;
        self.safety = None;
        self.reset_groups();
        self.known = KnownKeys::default();
        self.key_changed.clear();
        self.presence.clear();
        self.stage = Stage::Auth;
        self.auth.reset();
        self.auth.notice = notice.to_owned();
        self.toast = None;
        if remembered {
            self.task(async move {
                session::forget().await;
                cache::forget(&user_id);
                Box::new(|_: &mut App| {})
            });
        }
    }

    /// Logs out on the server too.
    pub fn log_out(&mut self) {
        if let Some(u) = &self.user {
            let c = u.client.clone();
            tokio::spawn(async move {
                let _ = c.logout().await;
            });
        }
        self.sign_out("");
    }

    /// Quits; a session that is not remembered is ended on the server.
    pub async fn finish(&mut self) {
        self.save_cache();
        self.close_connection();
        if let Some(u) = &self.user
            && !self.remembered
            && !self.remember_later
        {
            let _ = tokio::time::timeout(Duration::from_secs(5), u.client.logout()).await;
        }
    }

    // --- the cache ---

    fn restore_cache(&mut self) {
        let Some(cache) = &self.cache else { return };
        self.chats = cache.chats.clone();
        self.chats_loaded = !self.chats.is_empty();
        self.outbox = cache.outbox.iter().map(outbox::Outgoing::from_cached).collect();
        self.check_peer_keys();
        self.load_group_keys();
    }

    /// Takes what is on screen into the cache.
    pub(super) fn snapshot_cache_now(&mut self) {
        let Some(cache) = &mut self.cache else { return };
        cache.chats = self.chats.clone();
        if let Some(c) = &self.chat
            && c.loaded
        {
            let from = c.messages.len().saturating_sub(cache::KEPT_MESSAGES);
            cache.messages.insert(c.id.clone(), c.messages[from..].to_vec());
        }
        if self.chats_loaded {
            let chats = &self.chats;
            cache.messages.retain(|id, _| chats.iter().any(|c| &c.id == id));
        }
        cache.outbox = self.outbox.iter().map(outbox::Outgoing::to_cached).collect();
    }

    fn save_cache(&mut self) {
        if self.cache.is_none() || self.user.is_none() {
            return;
        }
        self.snapshot_cache_now();
        let id = self.own_id().to_owned();
        let previous = std::mem::take(&mut self.cache_written);
        self.cache_written = cache::write(&id, self.cache.as_ref().unwrap(), previous);
    }

    pub fn cached_messages(&self, chat_id: &str) -> Option<Vec<api::Message>> {
        self.cache.as_ref()?.messages.get(chat_id).cloned()
    }

    /// A chat cleared or deleted: its saved messages go.
    pub(super) fn forget_cached(&mut self, chat_id: &str) {
        if let Some(cache) = &mut self.cache {
            cache.messages.remove(chat_id);
        }
    }

    // --- known keys ---

    /// Remembers the keys of chats seen for the first time and marks users
    /// whose key differs from the remembered one.
    pub fn check_peer_keys(&mut self) {
        if self.user.is_none() {
            return;
        }
        let mut added = false;
        for chat in &self.chats {
            if chat.kind != "direct" || chat.user_id.is_empty() || chat.public_key.is_empty() {
                continue;
            }
            if self.known.changed(&chat.user_id, &chat.public_key, &chat.signing_key) {
                self.key_changed.insert(chat.user_id.clone());
            } else {
                self.key_changed.remove(&chat.user_id);
                added |= self.known.remember(&chat.user_id, &chat.public_key, &chat.signing_key);
            }
        }
        if added {
            known::save(self.own_id(), &self.known);
        }
    }

    // --- update ---

    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Term(TermEvent::Resize(w, h)) => {
                self.width = w;
                self.height = h;
            }
            Msg::Term(TermEvent::Key(key)) if key.kind != KeyEventKind::Release => self.key(key),
            Msg::Term(TermEvent::Mouse(mouse)) => self.mouse(mouse),
            Msg::Term(TermEvent::Paste(text)) => self.paste(&text),
            Msg::Term(_) => {}
            Msg::Apply(apply) => apply(self),
            Msg::Tick => self.tick(),
            Msg::Realtime(generation, msg) if generation == self.conn_gen => self.realtime(msg),
            Msg::Realtime(..) => {}
        }
        self.update_title();
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.typing_until.retain(|_, until| *until > now);
        if self.toast.as_ref().is_some_and(|t| t.2.elapsed() > TOAST_FOR) {
            self.toast = None;
        }
        if self.cache_at.elapsed() > CACHE_EVERY {
            self.cache_at = now;
            self.save_cache();
        }
        self.flush_outbox();
        self.open_due_letters();
        if let Some(c) = &mut self.chat
            && c.highlight.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(2))
        {
            c.highlight = None;
        }
    }

    pub fn typing(&mut self, chat_id: &str, user_id: &str) {
        self.typing_until
            .insert((chat_id.to_owned(), user_id.to_owned()), Instant::now() + TYPING_FOR);
    }

    pub fn stop_typing(&mut self, chat_id: &str, user_id: &str) {
        self.typing_until.remove(&(chat_id.to_owned(), user_id.to_owned()));
    }

    /// Who is typing in the chat.
    pub fn typing_in(&self, chat_id: &str) -> Vec<String> {
        self.typing_until
            .keys()
            .filter(|(c, _)| c == chat_id)
            .map(|(_, u)| u.clone())
            .collect()
    }

    pub fn total_unread(&self) -> u32 {
        self.chats.iter().map(|c| c.unread_count).sum()
    }

    /// The unread count in the terminal's title.
    fn update_title(&mut self) {
        let unread = self.total_unread();
        let title = if unread > 0 && self.user.is_some() {
            format!("({unread}) Ostrich")
        } else {
            "Ostrich".to_owned()
        };
        if title != self.title {
            let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(&title));
            self.title = title;
        }
    }

    /// Rings the terminal's bell for a new message, if turned on.
    pub fn bell(&self) {
        if self.cfg.bell {
            let mut out = std::io::stdout();
            let _ = out.write_all(b"\x07");
            let _ = out.flush();
        }
    }

    fn paste(&mut self, text: &str) {
        if let Some(p) = &mut self.prompt {
            p.input.insert(text);
        } else if let Some(m) = &mut self.menu {
            m.filter.insert(text);
        } else if self.stage == Stage::Auth && self.auth.recover.is_some() {
            self.recover_login_paste(text);
        } else if self.stage == Stage::Auth {
            self.auth.paste(text);
        } else if self.focus == Pane::Settings && self.settings_paste(text) {
        } else if self.focus == Pane::Chat
            && let Some(c) = &mut self.chat
        {
            if c.attaching {
                c.attach.insert(text.trim());
            } else {
                c.composer.insert(text);
            }
        } else if self.list.searching {
            self.list.search.insert(text);
            self.list_search_changed();
        }
    }

    fn key(&mut self, key: KeyEvent) {
        self.still_here();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            // Quitting loses a new OstrichID for good: ask once more.
            if self.stage == Stage::OstrichId && !self.quit_armed {
                self.quit_armed = true;
                return self.show_toast("Your OstrichID is shown only now: Ctrl+C again to quit anyway", true);
            }
            self.quit = true;
            return;
        }
        match self.stage {
            Stage::Auth => return self.auth_key(key),
            Stage::OstrichId => return self.ostrich_id_key(key),
            Stage::Main => {}
        }
        if let Some(scroll) = self.help {
            let room = self.help_room();
            let max = self.help_max_scroll();
            let next = match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | '?') | KeyCode::F(1) => {
                    self.help = None;
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => scroll + 1,
                KeyCode::PageUp => scroll.saturating_sub(room),
                KeyCode::PageDown | KeyCode::Char(' ') => scroll + room,
                KeyCode::Home => 0,
                _ => scroll,
            };
            self.help = Some(next.min(max));
            return;
        }
        // F1 anywhere; ? where it is not typed into a field.
        if key.code == KeyCode::F(1) || key.code == KeyCode::Char('?') && self.help_key_free() {
            self.help = Some(0);
            return;
        }
        // The commands, from anywhere but over another window.
        if ctrl
            && key.code == KeyCode::Char('p')
            && self.prompt.is_none()
            && self.menu.is_none()
            && self.safety.is_none()
            && self.qr.is_none()
            && self.server_view.is_none()
        {
            return self.open_palette();
        }
        if self.qr.is_some() {
            return self.qr_key(key);
        }
        if self.server_view.is_some() {
            return self.server_view_key(key);
        }
        if self.prompt.is_some() {
            return self.prompt_key(key);
        }
        if self.menu.is_some() {
            return self.menu_key(key);
        }
        if self.safety.is_some() {
            return self.safety_key(key);
        }
        if self.focus == Pane::Settings && self.settings.is_some() {
            return self.settings_key(key);
        }
        if self.focus == Pane::Chat && self.chat.is_some() {
            return self.chat_key(key);
        }
        self.list_key(key);
    }

    fn prompt_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Enter => {
                let p = self.prompt.take().unwrap();
                let value = p.input.value().trim().to_owned();
                if !value.is_empty() {
                    (p.done)(self, value);
                }
            }
            _ => {
                if let Some(p) = &mut self.prompt {
                    p.input.key(&key);
                }
            }
        }
    }

    pub fn open_prompt(
        &mut self,
        title: &str,
        placeholder: &str,
        hint: &str,
        limit: usize,
        done: impl FnOnce(&mut App, String) + Send + 'static,
    ) {
        self.prompt = Some(Prompt {
            title: title.to_owned(),
            hint: hint.to_owned(),
            input: crate::input::Input::new(placeholder, limit),
            done: Box::new(done),
        });
    }

    /// "?" is not text being typed.
    fn help_key_free(&self) -> bool {
        if self.prompt.is_some() || self.menu.is_some() || self.safety.is_some() || self.qr.is_some() || self.server_view.is_some() {
            return false;
        }
        match self.focus {
            Pane::Chat => self.chat.as_ref().is_some_and(|c| c.selected.is_some()),
            Pane::List => !self.list.searching,
            Pane::Settings => self.settings.as_ref().is_some_and(|s| s.form.is_none()),
        }
    }

    pub fn zone_at(&self, x: u16, y: u16) -> Option<Zone> {
        // The last drawn is on top.
        self.zones
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
            .map(|(_, z)| z.clone())
    }

    /// Every zone that holds the point, the top one first.
    pub fn zones_at(&self, x: u16, y: u16) -> Vec<Zone> {
        self.zones
            .iter()
            .rev()
            .filter(|(r, _)| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
            .map(|(_, z)| z.clone())
            .collect()
    }

    fn mouse(&mut self, ev: MouseEvent) {
        if !matches!(ev.kind, crossterm::event::MouseEventKind::Moved) {
            self.still_here();
        }
        match self.stage {
            Stage::Auth => return self.auth_mouse(ev),
            Stage::OstrichId => return self.ostrich_id_mouse(ev),
            Stage::Main => {}
        }
        if self.help.is_some() {
            if matches!(ev.kind, crossterm::event::MouseEventKind::Down(_)) {
                self.help = None;
            }
            return;
        }
        if self.prompt.is_some() {
            if matches!(ev.kind, crossterm::event::MouseEventKind::Down(_)) && !self.zones_at(ev.column, ev.row).contains(&Zone::Prompt) {
                self.prompt = None;
            }
            return;
        }
        if self.qr.is_some() {
            return self.qr_mouse(ev);
        }
        if self.server_view.is_some() {
            return self.server_view_mouse(ev);
        }
        if self.menu.is_some() {
            return self.menu_mouse(ev);
        }
        if self.safety.is_some() {
            return self.safety_mouse(ev);
        }
        // A settings form is over everything.
        if self.settings.as_ref().is_some_and(|s| s.form.is_some()) {
            return self.settings_mouse(ev);
        }
        if matches!(ev.kind, crossterm::event::MouseEventKind::Down(_)) && self.zone_at(ev.column, ev.row) == Some(Zone::Me) {
            return self.open_settings();
        }
        if self.list_mouse(ev) {
            return;
        }
        if self.showing_settings() {
            self.settings_mouse(ev);
        } else if self.showing_chat() {
            self.chat_mouse(ev);
        }
    }
}

/// An error as the user reads it.
pub fn error_text(e: &ApiError) -> String {
    match e {
        ApiError::Network(_) => "No connection to the server".to_owned(),
        ApiError::Server { message, .. } => crate::text::sanitize(message),
        other => crate::text::sanitize(&other.to_string()),
    }
}
