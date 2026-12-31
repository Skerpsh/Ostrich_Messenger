//! The app's logic: signing in, the chats, the open chat, sending, the live
//! websocket and the app lock. The window only shows what this gives it.

mod account;
mod avatars;
mod cache;
mod calls;
mod chat_menu;
mod choosing;
mod devices;
mod disappear;
mod drafts;
mod files;
mod groups;
mod invites;
mod letters;
mod looks;
mod movein;
mod outbox;
mod picker;
mod prefs;
mod recovery;
mod rooms;
mod safety;
mod search;
mod server_view;
mod settings;
mod sync;
mod talk;
mod voice;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ostrich_core::api::{self, ApiError, Chat, Client, ClientConfig, Message};
use ostrich_core::crypto::{self, PrivateKey};
use ostrich_core::group::{self as group_crypto, GroupKey};
use ostrich_core::groups::SignedGroup;
use ostrich_core::known::KnownKeys;
use ostrich_core::lock::{AppLock, PinResult};
use ostrich_core::payload::{self, Payload};
use ostrich_core::realtime::{Connection, Event};
use ostrich_core::store::{LocalStore, new_device_key};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::secrets::{Secrets, StoredSession};
use crate::view::{self, Me};
use crate::{AppTray, AppWindow, ChatItem, Find, Groups, MessageItem, Palette, Theme};
use slint::language::ColorScheme;

const CLIENT_NAME: &str = "desktop";
const THEME_KEY: &str = "ostrich-theme";
/// How long "typing…" shows after the last typing event (as the apps).
const TYPING_SHOWN: Duration = Duration::from_secs(6);

struct Account {
    client: Client,
    user_id: String,
    private_key: PrivateKey,
}

#[derive(Default)]
struct State {
    /// "typing…": until when, by chat and user.
    typing: HashMap<(String, String), std::time::Instant>,
    /// Who asks to join the open group (admins), and the invite being looked at.
    join_requests: Vec<ostrich_core::groups::FoundUser>,
    invite_token: Option<String>,
    /// A link that came before the chats were shown (signing in, locked).
    pending_link: Option<invites::Link>,
    /// "What the server sees", being looked at.
    server_view: Option<server_view::Shown>,
    account: Option<Arc<Account>>,
    chats: Vec<Chat>,
    open: Option<String>,
    messages: Vec<Message>,
    /// Own messages on their way (all chats), those being sent now, and a
    /// counter to stop retrying after logging out.
    outbox: Vec<outbox::Outgoing>,
    in_flight: HashSet<String>,
    outbox_round: u64,
    /// A message found by the search, to show once its chat has loaded (and
    /// how many older pages were fetched for it), and whether the server's
    /// newest page of the open chat has come.
    focus: Option<(String, u8)>,
    page_loaded: bool,
    has_more: bool,
    peer_read_at: Option<String>,
    editing: Option<String>,
    new_ostrich_id: Option<Zeroizing<String>>,
    realtime: Option<mpsc::UnboundedSender<Command>>,
    /// The groups' keys this device could check, by chat and epoch.
    group_keys: HashMap<String, BTreeMap<u32, GroupKey>>,
    keys_loading: HashSet<String>,
    /// Groups with a key from someone whose account key changed.
    distrusted: HashSet<String>,
    /// The groups' signed members as last checked.
    signed: HashMap<String, SignedGroup>,
    /// The keys each contact had when this device first saw them.
    known: KnownKeys,
    /// Opened with the duress PIN: only the safe chats show.
    duress: bool,
    /// Times the app was opened with a PIN (the silent alert goes once each).
    opened: u32,
    alert_sent: u32,
    /// Since when the window has been hidden or minimized (background lock).
    away_since: Option<u64>,
    /// Show when online, read receipts (the account's, on the server).
    privacy: (bool, bool),
    /// Files chosen to go with the next message.
    picked: Vec<files::Picked>,
    /// They are being encrypted and uploaded.
    uploading: bool,
    /// Pictures of messages, and which came first (the oldest go first).
    files: view::Files,
    file_order: std::collections::VecDeque<String>,
    /// A voice message being recorded.
    recorder: Option<crate::voice::Recorder>,
    /// The message the next one answers, and the one being forwarded.
    replying: Option<String>,
    forwarding: Vec<String>,
    // The chats offered to forward to: id, title, initial, icon, avatar.
    forward_targets: Vec<(String, String, String, String, String)>,
    // Messages chosen together (copy, forward or delete them at once).
    chosen: Vec<String>,
    /// Unsent text per chat, and a counter to save it once typing pauses.
    drafts: HashMap<String, String>,
    drafts_generation: u64,
    /// Counts changes to the open chat, to save it once they settle.
    cache_generation: u64,
    /// The search, lower case, and a counter to search once typing pauses.
    query: String,
    search_generation: u64,
    /// Bumped to stop showing a login code; the code being approved here.
    qr_round: u64,
    scanned: Option<(String, String)>,
    /// The camera while it reads another device's login code, and which
    /// try it is (a stop ends the try even before the camera is on).
    scanner: Option<crate::camera::Capture>,
    scan_round: u64,
    /// Friends whose shares this account keeps; bumped to stop waiting for
    /// the guardians.
    guarding: Vec<ostrich_core::recovery_api::Guarding>,
    recovery_status: Option<ostrich_core::recovery_api::RecoveryStatus>,
    recovery_round: u64,
    /// Sealed letters opened here (decoded, and as kept), those being
    /// opened, and a counter for the wait until the next one.
    letters: HashMap<String, Payload>,
    opened_raw: HashMap<String, String>,
    letters_asked: HashSet<String>,
    letters_generation: u64,
    /// The seal for the message being sent.
    seal: Option<letters::Seal>,
    /// "If I disappear": as last seen, when "I'm here" was last said, the
    /// warning sent before the user came back, the banner closed, and the
    /// message being written (with the chats it can go to).
    disappear: Option<ostrich_core::disappear::DisappearStatus>,
    alive_at: u64,
    came_back: u8,
    banner_closed: String,
    left: Option<disappear::LeftDraft>,
    /// The accent and wallpapers.
    look: looks::Kept,
    sync: sync::SyncState,
    left_targets: Vec<String>,
    /// Profile pictures being fetched or fetched.
    avatars_asked: HashSet<String>,
    /// The call of this device, whether the websocket is open, and how far
    /// the server's clock is ahead of this one's.
    call: Option<calls::Current>,
    online: bool,
    server_offset_ms: i64,
}

impl State {
    fn me(&self) -> Option<Me<'_>> {
        let acc = self.account.as_ref()?;
        Some(Me {
            id: &acc.user_id,
            private_key: &acc.private_key,
            group_keys: &self.group_keys,
            signed: &self.signed,
            opened: &self.letters,
        })
    }

    fn open_chat(&self) -> Option<&Chat> {
        let id = self.open.as_ref()?;
        self.chats.iter().find(|c| &c.id == id)
    }
}

enum Command {
    Call(serde_json::Value),
    Join(String),
    Leave(String),
    Typing(String),
}

#[derive(Clone)]
pub struct Controller {
    window: Weak<AppWindow>,
    tray: Option<Weak<AppTray>>,
    rt: Handle,
    state: Arc<Mutex<State>>,
    secrets: Arc<Secrets>,
    store: Arc<LocalStore>,
    applock: Arc<Mutex<AppLock<Arc<LocalStore>>>>,
    server: String,
    player: Arc<crate::voice::Player>,
}

/// How this app talks to `server`: through Tor in Tor mode (tor.rs).
pub(super) fn client_config(server: &str) -> ClientConfig {
    let mut config = ClientConfig::new(server, CLIENT_NAME);
    config.proxy = crate::tor::proxy().map(str::to_owned);
    config
}

/// A trial run (`--trial`): this app next to the Electron app, which it
/// leaves alone. It keeps a profile of its own (its own folder and keyring
/// entries) and does not move in from the Electron app, so it starts at the
/// sign-in screen; logging in with a QR code from the Electron app (Settings,
/// Devices) adds it as a device of its own, to log out on its own later.
pub fn trial() -> bool {
    std::env::args().skip(1).any(|a| a == "--trial")
}

pub fn data_dir() -> std::path::PathBuf {
    let dir = directories::ProjectDirs::from("com", "Ostrich", "Ostrich")
        .map(|d| d.data_local_dir().to_owned())
        .unwrap_or_else(|| std::env::temp_dir().join("ostrich-desktop"));
    if trial() {
        dir.with_file_name(format!(
            "{}-trial",
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ))
    } else {
        dir
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn error_text(e: &ApiError) -> String {
    match e {
        ApiError::Network(_) => "Cannot reach the server. Check the connection and try again.".into(),
        other => other.to_string(),
    }
}

impl Controller {
    pub fn new(window: &AppWindow, tray: Option<&AppTray>, rt: Handle) -> Self {
        let dir = data_dir();
        let secrets = Arc::new(Secrets::new(dir.join("secrets")));
        let key = match secrets
            .get("device-key")
            .and_then(|k| crypto::unb64(&k).ok())
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
        {
            Some(k) => Zeroizing::new(k),
            None => {
                let k = new_device_key();
                let _ = secrets.set("device-key", &crypto::b64(k.as_ref()));
                k
            }
        };
        let store = Arc::new(LocalStore::open(&dir.join("records"), key).expect("the app's folder can be written"));
        let server = std::env::var("OSTRICH_SERVER")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| api::DEFAULT_SERVER.to_owned());
        let c = Self {
            window: window.as_weak(),
            tray: tray.map(|t| t.as_weak()),
            rt,
            state: Arc::default(),
            secrets,
            applock: Arc::new(Mutex::new(AppLock::load(store.clone()))),
            store,
            server,
            player: Arc::new(voice::player(window.as_weak())),
        };
        c.wire(window);
        if let Some(tray) = tray {
            let weak = c.window.clone();
            tray.on_show_window(move || {
                if let Some(w) = weak.upgrade() {
                    let _ = w.show();
                }
            });
            tray.on_quit(|| {
                let _ = slint::quit_event_loop();
            });
        }
        c
    }

    fn ui(&self, f: impl FnOnce(&AppWindow) + Send + 'static) {
        let _ = self.window.upgrade_in_event_loop(move |w| f(&w));
    }

    fn wire(&self, w: &AppWindow) {
        show_theme(w, &self.theme_mode());
        let c = self.clone();
        crate::system_theme::on_change(move || {
            let c2 = c.clone();
            c.ui(move |w| {
                if w.global::<Theme>().get_mode() == "system" {
                    set_dark(w, crate::system_theme::dark());
                    c2.apply_look_now(w);
                }
            });
        });
        w.set_version(crate::update::version().into());

        // Tor mode: saved, then the app starts again to connect the new way.
        let tor = w.global::<crate::TorMode>();
        tor.set_on(crate::tor::on());
        tor.set_missing(crate::tor::on() && !crate::tor::running());
        let c = self.clone();
        tor.on_set(move |on| {
            if on == crate::tor::on() {
                return;
            }
            match crate::tor::save(&data_dir(), on) {
                Ok(()) => {
                    crate::tor::restart_later();
                    let _ = slint::quit_event_loop();
                }
                Err(e) => c.ui(move |w| {
                    w.global::<crate::TorMode>().set_on(!on);
                    w.set_status(format!("Could not save: {e}").into());
                }),
            }
        });

        let c = self.clone();
        w.on_login(move || c.login());
        let c = self.clone();
        w.on_register(move || c.register());
        let c = self.clone();
        w.on_id_saved(move || c.id_saved());
        let c = self.clone();
        w.on_unlock(move || c.unlock());
        let c = self.clone();
        w.on_forget_device(move || c.wipe());
        let c = self.clone();
        w.on_open_chat(move |id| c.open_chat(id.to_string()));
        let c = self.clone();
        w.on_send(move || c.send());
        let c = self.clone();
        w.on_new_chat(move |name| c.new_chat(name.to_string()));
        let c = self.clone();
        w.on_open_saved(move || c.open_saved());
        let c = self.clone();
        w.on_load_older(move || c.load_older());
        let c = self.clone();
        w.on_message_action(move |action, id| c.message_action(action.to_string(), id.to_string()));
        let c = self.clone();
        w.on_cancel_edit(move || c.cancel_edit());
        let c = self.clone();
        w.on_edit_last(move || c.edit_last());
        let c = self.clone();
        w.on_step_chat(move |step| c.step_chat(step));
        let c = self.clone();
        w.on_close_chat(move || c.close_chat());
        let c = self.clone();
        w.on_typed(move || c.typed());
        let c = self.clone();
        w.on_toggle_theme(move || c.toggle_theme());
        let c = self.clone();
        w.global::<crate::Prefs>().on_set_theme(move |mode| c.set_theme(&mode));
        let c = self.clone();
        w.on_logout(move || c.logout());
        let c = self.clone();
        w.on_lock(move || c.lock_now());
        self.wire_groups(w);
        self.wire_safety(w);
        self.wire_settings(w);
        self.wire_account(w);
        self.wire_invites(w);
        self.wire_chat_menu(w);
        self.wire_prefs(w);
        self.wire_sync(w);
        self.wire_server_view(w);
        self.wire_files(w);
        self.wire_voice(w);
        self.wire_talk(w);
        self.wire_choosing(w);
        self.wire_search(w);
        self.wire_devices(w);
        self.wire_recovery(w);
        self.wire_letters(w);
        self.wire_disappear(w);
        self.wire_rooms(w);
        self.wire_emoji(w);
        self.wire_avatars(w);
        self.wire_looks(w);
        self.wire_calls(w);
    }

    /// Checks now and then whether the app should lock in the background.
    pub fn start_timers(&self) -> slint::Timer {
        let timer = slint::Timer::default();
        let c = self.clone();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(5), move || c.check_background());
        timer
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AppLock<Arc<LocalStore>>> {
        self.applock.lock().unwrap()
    }

    /// At start: the remembered session, behind the app lock if there is one.
    pub fn start(&self) {
        let saved = self
            .secrets
            .session()
            .or_else(|| (!trial() && self.move_in()).then(|| self.secrets.session()).flatten());
        let Some(saved) = saved else {
            if !self.resume_recovery() {
                self.ui(|w| w.set_screen("login".into()));
            }
            return;
        };
        let Some(key) = crypto::unb64(&saved.private_key).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
            self.secrets.remove("session");
            self.ui(|w| w.set_screen("login".into()));
            return;
        };
        // Builds before this one had the web app's address as the
        // default server: a session saved with it is the API's.
        let server = if saved.server.trim_end_matches('/') == api::DEFAULT_WEB {
            api::DEFAULT_SERVER
        } else {
            saved.server.as_str()
        };
        let client = match Client::new(client_config(server)) {
            Ok(c) => c.with_token(&saved.token),
            Err(_) => return,
        };
        self.state.lock().unwrap().account = Some(Arc::new(Account {
            client,
            user_id: saved.user_id,
            private_key: Zeroizing::new(key),
        }));
        // An OstrichID from sign-up that wasn't confirmed as written down.
        let pending = self.secrets.get(movein::PENDING_ID);
        self.state.lock().unwrap().new_ostrich_id = pending.clone();
        let locked = self.lock().is_locked();
        self.ui(move |w| {
            w.set_own_initial(crate::view::initial_of(&saved.username).into());
            w.set_username(saved.username.into());
            if let Some(id) = &pending {
                w.set_new_ostrich_id(id.as_str().into());
            }
            w.set_screen(
                match (locked, pending.is_some()) {
                    (true, _) => "lock",
                    (false, true) => "new-id",
                    (false, false) => "chats",
                }
                .into(),
            );
        });
        if !locked {
            self.signed_in();
        }
    }

    fn client(&self) -> Option<Arc<Account>> {
        self.state.lock().unwrap().account.clone()
    }

    // --- signing in ---

    fn login(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let (username, password, id) = (
            w.get_login_username().to_string(),
            w.get_login_password().to_string(),
            w.get_login_ostrich_id().to_string(),
        );
        w.set_busy(true);
        w.set_error("".into());
        let c = self.clone();
        self.rt.spawn(async move {
            let anon = match Client::new(client_config(&c.server)) {
                Ok(a) => a,
                Err(e) => return c.fail_login(error_text(&e)),
            };
            match anon.login(username.trim(), &password, &id).await {
                Ok(session) => c.accept_session(anon, session),
                Err(e) => c.fail_login(error_text(&e)),
            }
        });
    }

    fn register(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let (username, password) = (w.get_login_username().to_string(), w.get_login_password().to_string());
        // The apps' rules, said before asking the server.
        let username = username.trim().trim_start_matches('@').to_owned();
        let problem = if username.is_empty() || password.is_empty() {
            Some("Username and password are required".to_owned())
        } else if !account::username_valid(&username) {
            Some(account::USERNAME_RULES.to_owned())
        } else if password.chars().count() < account::MIN_PASSWORD {
            Some(format!("Password must be at least {} characters", account::MIN_PASSWORD))
        } else if password.chars().count() > account::MAX_PASSWORD {
            Some(format!("Password must be at most {} characters", account::MAX_PASSWORD))
        } else if password != w.get_login_confirm().as_str() {
            Some("Passwords do not match".to_owned())
        } else {
            None
        };
        if let Some(problem) = problem {
            return w.set_error(problem.into());
        }
        w.set_busy(true);
        w.set_error("".into());
        let c = self.clone();
        self.rt.spawn(async move {
            let anon = match Client::new(client_config(&c.server)) {
                Ok(a) => a,
                Err(e) => return c.fail_login(error_text(&e)),
            };
            match anon.register(&username, &password).await {
                Ok(session) => c.accept_session(anon, session),
                Err(e) => c.fail_login(error_text(&e)),
            }
        });
    }

    fn fail_login(&self, message: String) {
        self.ui(move |w| {
            w.set_busy(false);
            w.set_error(message.into());
        });
    }

    fn accept_session(&self, anon: Client, session: api::Session) {
        let stored = StoredSession {
            server: self.server.clone(),
            token: session.token.clone(),
            user_id: session.user.id.clone(),
            username: session.user.username.clone(),
            private_key: crypto::b64(session.private_key.as_ref()),
        };
        let _ = self.secrets.save_session(&stored);
        let new_id = session.new_ostrich_id.clone();
        if let Some(id) = &new_id {
            let _ = self.secrets.set(movein::PENDING_ID, id);
        }
        let username = session.user.username.clone();
        {
            let mut s = self.state.lock().unwrap();
            s.account = Some(Arc::new(Account {
                client: anon.with_token(&session.token),
                user_id: session.user.id,
                private_key: session.private_key,
            }));
            s.new_ostrich_id = new_id.clone().map(Zeroizing::new);
        }
        self.ui(move |w| {
            w.set_busy(false);
            w.set_login_password("".into());
            w.set_login_confirm("".into());
            w.set_login_ostrich_id("".into());
            w.set_own_initial(crate::view::initial_of(&username).into());
            w.set_username(username.into());
            match new_id {
                Some(id) => {
                    w.set_new_ostrich_id(id.into());
                    w.set_screen("new-id".into());
                }
                None => w.set_screen("chats".into()),
            }
        });
        self.signed_in();
    }

    fn id_saved(&self) {
        self.state.lock().unwrap().new_ostrich_id = None;
        self.secrets.remove(movein::PENDING_ID);
        self.ui(|w| {
            w.set_new_ostrich_id("".into());
            w.set_screen("chats".into());
        });
    }

    /// Puts text on the system clipboard. Called on the UI thread; the
    /// clipboard handle lives there for the whole run, because on X11 the
    /// copied text is served by the app that holds it.
    fn copy(&self, text: String) {
        thread_local! {
            static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
        }
        CLIPBOARD.with_borrow_mut(|clip| {
            if clip.is_none() {
                *clip = arboard::Clipboard::new().ok();
            }
            if let Some(clip) = clip {
                let _ = clip.set_text(text);
            }
        });
    }

    /// Signed in (or unlocked): the signing key, the chats and the websocket.
    fn signed_in(&self) {
        let Some(acc) = self.client() else { return };
        self.state.lock().unwrap().known = self.load_known(&acc.user_id);
        self.load_drafts(&acc.user_id);
        self.load_letters(&acc.user_id);
        self.load_looks(&acc.user_id);
        self.load_outbox(&acc.user_id);
        // The chats as last seen, until the server answers (or without network).
        let cached = self.cached_chats();
        let shown = {
            let mut s = self.state.lock().unwrap();
            if s.chats.is_empty() && !cached.is_empty() {
                s.chats = cached;
                true
            } else {
                false
            }
        };
        if shown {
            self.render_chats();
        }
        self.load_privacy();
        // Opened: "I'm here" (the days of "If I disappear" start again).
        self.state.lock().unwrap().alive_at = 0;
        self.alive();
        // Someone recovering the account, or a friend asking: over the list.
        self.load_recovery();
        let c = self.clone();
        self.rt.spawn(async move {
            let _ = acc.client.set_signing_key(&acc.private_key).await;
            c.reload_chats().await;
        });
        self.start_realtime();
    }

    // --- the app lock ---

    fn unlock(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let pin = w.get_pin().to_string();
        // Enter on a short or empty field is not an attempt.
        if pin.chars().count() < ostrich_core::lock::PIN_LENGTH {
            return;
        }
        w.set_pin("".into());
        let result = self.lock().enter_pin(&pin, now_ms());
        match result {
            Ok(r @ (PinResult::Unlock | PinResult::Duress)) => {
                let pending = {
                    let mut s = self.state.lock().unwrap();
                    s.duress = r == PinResult::Duress;
                    s.opened += 1;
                    !s.duress && s.new_ostrich_id.is_some()
                };
                w.set_error("".into());
                w.set_screen(if pending { "new-id" } else { "chats" }.into());
                self.signed_in();
            }
            Ok(PinResult::Wipe) => self.wipe(),
            Ok(PinResult::Wrong { failures, wait_until }) => {
                // The web app's words (features/lock/lock-screen.tsx).
                let wipes = self.lock().config().is_some_and(|c| c.wipe_after_tries);
                let left = ostrich_core::lock::WIPE_AFTER.saturating_sub(failures);
                let mut text = "Wrong PIN.".to_string();
                if wipes && failures >= 5 {
                    let what = if left == 1 { "PIN wipes" } else { "PINs wipe" };
                    text += &format!(" {left} more wrong {what} Ostrich from this device.");
                }
                let wait = wait_until.saturating_sub(now_ms());
                if wait > 0 {
                    text += &format!(" Try again in {}.", wait_text(wait));
                }
                w.set_error(text.into());
            }
            Ok(PinResult::Wait { wait_until }) => {
                let wait = wait_until.saturating_sub(now_ms());
                w.set_error(format!("Wait {} before trying again", wait_text(wait)).into());
            }
            Err(e) => w.set_error(e.to_string().into()),
        }
    }

    fn lock_now(&self) {
        {
            let mut lock = self.lock();
            if lock.config().is_none() {
                self.ui(|w| w.set_status("Set a PIN in Settings to lock the app".into()));
                return;
            }
            lock.lock_now();
        }
        self.stop_realtime();
        self.close_chat();
        self.forget_pictures();
        self.forget_picked();
        self.stop_audio();
        self.state.lock().unwrap().away_since = None;
        self.ui(|w| {
            w.set_messages(ModelRc::default());
            w.set_screen("lock".into());
        });
    }

    /// The wipe PIN or too many wrong PINs: the session ends on the server,
    /// then everything of Ostrich on this device goes.
    fn wipe(&self) {
        self.end_call();
        let acc = self.client();
        self.lock().forget();
        self.stop_realtime();
        self.stop_audio();
        *self.state.lock().unwrap() = State::default();
        // Nothing chosen here stays, the look neither.
        self.state.lock().unwrap().look = looks::Kept::wiped();
        self.apply_look();
        self.forget_pictures();
        self.render_picked();
        self.secrets.remove("session");
        self.secrets.remove("device-key");
        self.secrets.remove(movein::PENDING_ID);
        self.forget_old_app();
        let dir = self.store.dir().to_owned();
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(acc) = acc {
            self.rt.spawn(async move {
                let _ = acc.client.logout().await;
            });
        }
        self.ui(|w| {
            w.set_chats(ModelRc::default());
            w.set_messages(ModelRc::default());
            w.set_selected_chat("".into());
            w.set_error("".into());
            w.set_screen("login".into());
        });
    }

    fn logout(&self) {
        self.end_call();
        let acc = self.client();
        // The app lock and "Head in the sand" belong to the account's data on
        // this device, as in the app.
        let _ = self.lock().turn_off();
        let _ = self.store.remove(ostrich_core::lock::DURESS_KEY);
        let _ = self.store.remove(ostrich_core::lock::DURESS_FAKE_KEY);
        self.secrets.remove(movein::PENDING_ID);
        self.forget_old_app();
        let _ = self.store.remove(recovery::RECOVERED_KEY);
        self.forget_drafts();
        self.forget_cache();
        if let Some(acc) = &acc {
            self.forget_letters(&acc.user_id);
            self.forget_looks(&acc.user_id);
            self.forget_outbox(&acc.user_id);
        }
        self.stop_realtime();
        self.stop_audio();
        *self.state.lock().unwrap() = State::default();
        self.load_device_look();
        self.apply_look();
        self.forget_pictures();
        self.render_picked();
        self.secrets.remove("session");
        if let Some(acc) = acc {
            self.rt.spawn(async move {
                let _ = acc.client.logout().await;
            });
        }
        self.ui(|w| {
            w.set_chats(ModelRc::default());
            w.set_chats_loaded(false);
            w.set_messages(ModelRc::default());
            w.set_selected_chat("".into());
            w.set_registering(false);
            w.global::<crate::Disappear>().set_banner("".into());
            w.set_screen("login".into());
        });
    }

    /// The header's sun or moon: the other one of light and dark (leaving
    /// "system"), as in the web app.
    fn toggle_theme(&self) {
        let Some(w) = self.window.upgrade() else { return };
        self.set_theme(if w.global::<Theme>().get_dark() { "light" } else { "dark" });
    }

    fn set_theme(&self, mode: &str) {
        let Some(w) = self.window.upgrade() else { return };
        let _ = self.store.write(THEME_KEY, mode.as_bytes());
        show_theme(&w, mode);
        self.apply_look_now(&w);
        self.look_changed();
    }

    /// The theme picked on this device: "system" unless "light" or "dark".
    pub(super) fn theme_mode(&self) -> String {
        match self.store.read_string(THEME_KEY).as_deref() {
            Some(mode @ ("light" | "dark")) => mode.to_owned(),
            _ => "system".to_owned(),
        }
    }

    // --- chats ---

    pub(super) async fn reload_chats(&self) {
        let Some(acc) = self.client() else { return };
        match acc.client.chats().await {
            Ok(chats) => {
                // Rooms are not kept on the device, as in the apps.
                self.cache_chats(&chats.iter().filter(|c| c.kind != "room").cloned().collect::<Vec<_>>());
                let added = {
                    let mut s = self.state.lock().unwrap();
                    // A room's key comes with the list (the server keeps it).
                    for c in chats.iter().filter(|c| c.kind == "room") {
                        if let Ok(bytes) = crypto::unb64(&c.room_key)
                            && let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice())
                        {
                            s.group_keys.entry(c.id.clone()).or_default().insert(0, Zeroizing::new(key));
                        }
                    }
                    let mut added = false;
                    for c in chats.iter().filter(|c| c.kind == "direct" && !c.user_id.is_empty()) {
                        added |= s.known.remember(&c.user_id, &c.public_key, &c.signing_key);
                    }
                    s.chats = chats;
                    added
                };
                if added {
                    self.save_known();
                }
                self.render_chats();
                self.render_header();
                self.load_group_keys();
                self.send_duress_alert();
            }
            Err(ApiError::SessionExpired) => self.logout(),
            Err(e) => {
                let text = error_text(&e);
                self.ui(move |w| w.set_status(text.into()));
            }
        }
    }

    /// What a system notification of a new message says, if one is shown.
    fn notice(&self, chat_id: &str, message: &api::Message, previews: bool) -> Option<(String, String)> {
        let s = self.state.lock().unwrap();
        let chat = s.chats.iter().find(|c| c.id == chat_id);
        // As the apps have it: muted chats stay quiet unless the
        // message mentions this account; rooms speak only then;
        // group events never.
        chat.zip(s.me()).and_then(|(c, me)| {
            let mentioned = message.mentions.iter().any(|id| id == c.own_id(me.id));
            let speaks = if c.kind == "room" { mentioned } else { !c.muted || mentioned };
            if !speaks || message.kind == "system" {
                return None;
            }
            let body = if previews {
                let last = api::LastMessage {
                    id: message.id.clone(),
                    sender_id: message.sender_id.clone(),
                    sender_username: message.sender_username.clone(),
                    kind: message.kind.clone(),
                    content: message.content.clone(),
                    created_at: message.created_at.clone(),
                };
                let text = view::summary(&me, c, &last);
                match c.kind.as_str() {
                    "group" => format!("@{}: {text}", message.sender_username),
                    "room" => format!("{}: {text}", message.sender_username),
                    _ => text,
                }
            } else {
                "New message".to_owned()
            };
            Some((view::chat_title(&me, c), body))
        })
    }

    fn render_chats(&self) {
        let filter = self.shown_filter();
        let query = self.query();
        let (items, total, can_open_saved) = {
            let s = self.state.lock().unwrap();
            let Some(me) = s.me() else { return };
            // Under the duress PIN only if it is one of the safe chats.
            let can_open_saved = filter.is_none()
                || s.chats
                    .iter()
                    .any(|c| c.kind == "saved" && filter.as_ref().is_some_and(|d| d.shows(&c.id)));
            let shown = |c: &Chat| {
                filter.as_ref().is_none_or(|d| d.shows(&c.id))
                    && (query.is_empty() || view::chat_title(&me, c).to_lowercase().contains(&query))
            };
            let mut chats: Vec<&Chat> = s.chats.iter().filter(|c| shown(c)).collect();
            chats.sort_by(|a, b| {
                let at = |c: &Chat| {
                    c.last_message
                        .as_ref()
                        .map(|m| m.created_at.clone())
                        .unwrap_or_else(|| c.updated_at.clone())
                };
                b.pinned.cmp(&a.pinned).then_with(|| at(b).cmp(&at(a)))
            });
            let items: Vec<ChatItem> = chats
                .iter()
                .map(|c| {
                    let draft = s.drafts.get(&c.id).filter(|_| s.open.as_ref() != Some(&c.id));
                    view::chat_item(&me, c, draft.map(String::as_str))
                })
                .collect();
            // The badge counts every chat shown, whatever the search.
            let total: u32 = s
                .chats
                .iter()
                .filter(|c| filter.as_ref().is_none_or(|d| d.shows(&c.id)) && !c.muted)
                .map(|c| c.unread_count)
                .sum();
            (items, total, can_open_saved)
        };
        if let Some(tray) = &self.tray {
            let _ = tray.upgrade_in_event_loop(move |t| t.set_unread(total as i32));
        }
        self.render_profile_link();
        let c = self.clone();
        self.ui(move |w| {
            w.set_chats(ModelRc::new(VecModel::from(items)));
            w.set_chats_loaded(true);
            w.set_can_open_saved(can_open_saved);
            w.set_unread_total(total as i32);
            w.set_status("".into());
            c.take_pending_link(w);
        });
    }

    pub(super) fn new_chat(&self, name: String) {
        // A pasted invite or profile link.
        if let Some(link) = invites::parse_link(&name) {
            self.ui(|w| w.set_search("".into()));
            self.search(String::new());
            return self.open_link(link);
        }
        let name = name.trim().trim_start_matches('@').to_owned();
        if name.is_empty() {
            return;
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.create_chat(&name).await {
                Ok(v) => {
                    c.reload_chats().await;
                    c.ui(|w| w.set_search("".into()));
                    c.search(String::new());
                    if let Some(id) = v.pointer("/chat/id").and_then(|v| v.as_str()) {
                        c.show_in_duress(id);
                        c.render_chats();
                        c.open_chat(id.to_owned());
                    }
                }
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| {
                        // On the "New chat" screen if it is open.
                        if w.global::<Groups>().get_overlay() == "new-chat" {
                            w.global::<Groups>().set_error(text.into());
                        } else {
                            w.set_status(text.into());
                        }
                    });
                }
            }
        });
    }

    /// Saved messages: made on first use.
    fn open_saved(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.open_saved_chat().await {
                Ok(id) => {
                    c.reload_chats().await;
                    c.ui(|w| w.set_search("".into()));
                    c.search(String::new());
                    c.open_chat(id);
                }
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| w.set_status(text.into()));
                }
            }
        });
    }

    fn open_chat(&self, id: String) {
        self.alive();
        let previous = {
            let mut s = self.state.lock().unwrap();
            let previous = s.open.replace(id.clone());
            s.messages.clear();
            s.chosen.clear();
            s.editing = None;
            s.page_loaded = false;
            s.has_more = false;
            s.peer_read_at = None;
            if let Some(chat) = s.chats.iter_mut().find(|c| c.id == id) {
                chat.unread_count = 0;
                chat.unread_mentions = 0;
            }
            previous
        };
        self.forget_picked();
        self.stop_audio();
        self.cancel_reply();
        if let Some(tx) = &self.state.lock().unwrap().realtime {
            if let Some(p) = previous.filter(|p| *p != id) {
                let _ = tx.send(Command::Leave(p));
            }
            let _ = tx.send(Command::Join(id.clone()));
        }
        self.render_chats();
        self.render_header();
        self.apply_look();
        let is_group = self.state.lock().unwrap().open_chat().is_some_and(|c| c.kind == "group");
        if is_group {
            self.check_group(&id);
        }
        let idc = id.clone();
        let draft = self.draft_of(&id);
        self.ui(move |w| {
            w.global::<Groups>().set_overlay("".into());
            w.set_selected_chat(idc.into());
            w.set_editing("".into());
            w.set_draft(draft.into());
            w.set_messages(ModelRc::default());
        });
        // What this device kept of the chat shows while the server answers.
        let cached = self.cached_messages(&id);
        if !cached.is_empty() {
            {
                let mut s = self.state.lock().unwrap();
                if s.open.as_deref() == Some(&id) && s.messages.is_empty() {
                    s.messages = cached;
                }
            }
            self.render_messages(true);
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.messages(&id, None).await {
                Ok(page) => {
                    {
                        let mut s = c.state.lock().unwrap();
                        if s.open.as_deref() != Some(&id) {
                            return;
                        }
                        s.messages = page.messages;
                        s.messages.sort_by(|a, b| a.created_at.cmp(&b.created_at));
                        s.has_more = page.has_more;
                        s.page_loaded = true;
                        s.peer_read_at = page.peer_last_read_at;
                    }
                    c.render_messages(true);
                    c.mark_read(&id).await;
                }
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| w.set_status(text.into()));
                }
            }
        });
    }

    /// Up in an empty message: edits the last own message, as the web app
    /// does, when it is plain text (not forwarded, sealed or a voice message).
    fn edit_last(&self) {
        let id = {
            let s = self.state.lock().unwrap();
            if s.replying.is_some() {
                return;
            }
            let (Some(me), Some(acc), Some(chat)) = (s.me(), s.account.as_ref(), s.open_chat()) else {
                return;
            };
            let own = chat.own_id(&acc.user_id);
            let last = s
                .messages
                .iter()
                .rev()
                .find(|m| m.sender_id == own && m.kind != "system" && !s.outbox.iter().any(|o| o.id == m.id));
            last.filter(|m| {
                view::payload_of(&me, chat, m).is_some_and(|p| {
                    !p.text.trim().is_empty()
                        && p.forwarded_from.is_empty()
                        && p.sealed.is_none()
                        && p.call.is_none()
                        && !p.attachments.iter().any(view::is_voice)
                })
            })
            .map(|m| m.id.clone())
        };
        if let Some(id) = id {
            self.message_action("Edit".into(), id);
        }
    }

    /// Alt Up / Alt Down: the chat above or below the open one in the list.
    fn step_chat(&self, step: i32) {
        let Some(w) = self.window.upgrade() else { return };
        let ids: Vec<String> = w.get_chats().iter().map(|c| c.id.to_string()).collect();
        let at = ids.iter().position(|id| id.as_str() == w.get_selected_chat().as_str());
        let next = match at {
            Some(i) => i.checked_add_signed(step as isize).filter(|n| *n < ids.len()),
            None if step > 0 => Some(0),
            None => ids.len().checked_sub(1),
        };
        if let Some(id) = next.map(|n| ids[n].clone()) {
            self.open_chat(id);
        }
    }

    /// No chat open (the group was left, or Esc).
    pub(super) fn close_chat(&self) {
        let previous = {
            let mut s = self.state.lock().unwrap();
            s.messages.clear();
            s.open.take()
        };
        if let (Some(tx), Some(p)) = (&self.state.lock().unwrap().realtime, previous) {
            let _ = tx.send(Command::Leave(p));
        }
        self.ui(|w| {
            w.global::<Groups>().set_overlay("".into());
            w.global::<Groups>().set_banner("".into());
            w.set_selected_chat("".into());
            w.set_messages(ModelRc::default());
        });
        self.apply_look();
    }

    async fn mark_read(&self, chat_id: &str) {
        let Some(acc) = self.client() else { return };
        let last = {
            let s = self.state.lock().unwrap();
            s.messages.iter().rev().find(|m| m.sender_id != acc.user_id).map(|m| m.id.clone())
        };
        if let Some(last) = last {
            let _ = acc.client.mark_read(chat_id, &last).await;
        }
    }

    fn load_older(&self) {
        let (id, before) = {
            let s = self.state.lock().unwrap();
            (s.open.clone(), s.messages.first().map(|m| m.id.clone()))
        };
        let (Some(id), Some(before), Some(acc)) = (id, before, self.client()) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            if let Ok(page) = acc.client.messages(&id, Some(&before)).await {
                {
                    let mut s = c.state.lock().unwrap();
                    if s.open.as_deref() != Some(&id) {
                        return;
                    }
                    let mut older = page.messages;
                    older.retain(|m| !s.messages.iter().any(|x| x.id == m.id));
                    older.append(&mut s.messages);
                    older.sort_by(|a, b| a.created_at.cmp(&b.created_at));
                    s.messages = older;
                    s.has_more = page.has_more;
                }
                c.render_messages(false);
            }
        });
    }

    fn render_header(&self) {
        let header = {
            let s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else {
                return;
            };
            let now = std::time::Instant::now();
            let typing: Vec<&str> = s
                .typing
                .iter()
                .filter(|((c, _), until)| *c == chat.id && **until > now)
                .map(|((_, user), _)| user.as_str())
                .collect();
            let subtitle = if !typing.is_empty() && chat.kind != "room" {
                // In a group by name, as the apps say it.
                let names: Vec<String> = typing
                    .iter()
                    .filter_map(|id| {
                        s.signed
                            .get(&chat.id)
                            .and_then(|g| g.listed.iter().find(|m| m.user.id == *id))
                            .map(|m| m.user.username.clone())
                    })
                    .collect();
                match (chat.kind == "group", names.as_slice()) {
                    (true, [one]) if typing.len() == 1 => format!("@{one} is typing…"),
                    (true, _) if typing.len() > 1 => format!("{} people are typing…", typing.len()),
                    _ => "typing…".into(),
                }
            } else if chat.kind == "room" {
                format!(
                    "{} people · as {} · not end-to-end encrypted",
                    chat.member_count, chat.self_username
                )
            } else if chat.kind == "group" {
                format!("{} members", chat.member_count)
            } else if chat.kind == "saved" {
                "only you".into()
            } else if chat.online {
                "online".into()
            } else if chat.public_key.is_empty() {
                "has not set up encryption yet".into()
            } else {
                ostrich_core::show::last_seen(chat.last_seen_at.as_deref())
            };
            let key_changed = chat.kind == "direct" && s.known.changed(&chat.user_id, &chat.public_key, &chat.signing_key);
            let (banner, danger) = if key_changed {
                (
                    format!("The security key of @{} has changed. Compare the safety code.", chat.username),
                    true,
                )
            } else if chat.kind == "group" && s.distrusted.contains(&chat.id) {
                (
                    "A key of this group came from someone whose security key has changed, so it is not used.".to_owned(),
                    true,
                )
            } else if chat.kind == "group" && !s.group_keys.get(&chat.id).is_some_and(|k| k.contains_key(&chat.key_epoch)) {
                (
                    "This group's key has not reached this device yet: a member's app shares it when they are online.".to_owned(),
                    false,
                )
            } else if let Some(signed) = s.signed.get(&chat.id) {
                signed.trouble()
            } else {
                (String::new(), false)
            };
            let tone = if !typing.is_empty() && chat.kind != "room" {
                "accent"
            } else if chat.kind == "direct" && chat.online {
                "online"
            } else {
                ""
            };
            (
                view::chat_title(&me, chat),
                subtitle,
                tone,
                view::chat_item(&me, chat, None),
                banner,
                danger,
                key_changed,
                chat.kind == "direct",
            )
        };
        let (title, subtitle, tone, item, banner, danger, key_changed, direct) = header;
        self.ui(move |w| {
            w.set_chat_title(title.into());
            w.set_chat_subtitle(subtitle.into());
            w.set_chat_subtitle_tone(tone.into());
            w.set_open_chat_item(item);
            let g = w.global::<Groups>();
            g.set_banner(banner.into());
            g.set_banner_danger(danger);
            g.set_key_changed(key_changed);
            w.global::<crate::Call>().set_can_call(direct);
        });
        self.render_pinned();
    }

    fn render_messages(&self, scroll: bool) {
        self.record_looks();
        self.cache_open_chat_soon();
        self.open_letters();
        // Built on the window's thread: the rows hold pictures and models.
        let state = self.state.clone();
        let c = self.clone();
        self.ui(move |w| {
            let mut to_load = Vec::new();
            let (items, has_more, focus) = {
                let mut s = state.lock().unwrap();
                let focus_id = s.focus.as_ref().map(|f| f.0.clone());
                let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
                // Own messages on their way, unless the server's own copy came first.
                let outgoing: Vec<(ostrich_core::api::Message, &str)> = s
                    .outbox
                    .iter()
                    .filter(|o| o.chat_id == chat.id && !s.messages.iter().any(|m| m.id == o.id))
                    .map(|o| (o.as_message(), if o.failed() { "failed" } else { "sending" }))
                    .collect();
                let all: Vec<(&ostrich_core::api::Message, Option<&str>)> = s
                    .messages
                    .iter()
                    .map(|m| (m, None))
                    .chain(outgoing.iter().map(|(m, st)| (m, Some(*st))))
                    .collect();
                let mut items: Vec<MessageItem> = all
                    .iter()
                    .map(|(m, status)| {
                        let read = if status.is_none() { s.peer_read_at.as_deref() } else { None };
                        view::message_item(&me, chat, m, read, *status, &s.files, &mut to_load)
                    })
                    .collect();
                let messages: Vec<&ostrich_core::api::Message> = all.iter().map(|(m, _)| *m).collect();
                view::group_rows(&messages, &mut items);
                for item in &mut items {
                    item.chosen = s.chosen.iter().any(|id| item.id == id.as_str());
                }
                let row = focus_id.as_ref().and_then(|id| items.iter().position(|m| m.id == id.as_str()));
                let has_more = s.has_more;
                // Found: shown; not loaded yet: older pages, up to a point.
                let focus = match (focus_id, row) {
                    (None, _) => Focus::None,
                    (Some(id), Some(row)) => {
                        if s.page_loaded {
                            s.focus = None;
                        }
                        Focus::Show(id, row)
                    }
                    (Some(_), None) if !s.page_loaded => Focus::Wait,
                    (Some(_), None) => match s.focus.as_mut() {
                        Some((_, pages)) if has_more && *pages < MAX_FOCUS_PAGES => {
                            *pages += 1;
                            Focus::Older
                        }
                        _ => {
                            s.focus = None;
                            Focus::None
                        }
                    },
                };
                (items, has_more, focus)
            };
            w.set_messages(ModelRc::new(VecModel::from(items)));
            w.set_has_more(has_more);
            let scroll = scroll && matches!(focus, Focus::None);
            match focus {
                Focus::Show(id, row) => {
                    // Once the list has laid out its rows.
                    let weak = w.as_weak();
                    slint::Timer::single_shot(Duration::from_millis(30), move || {
                        if let Some(w) = weak.upgrade() {
                            w.invoke_show_row(row as i32);
                            w.global::<Find>().set_highlighted(id.clone().into());
                            let weak = w.as_weak();
                            slint::Timer::single_shot(Duration::from_millis(1600), move || {
                                if let Some(w) = weak.upgrade()
                                    && w.global::<Find>().get_highlighted() == id.as_str()
                                {
                                    w.global::<Find>().set_highlighted("".into());
                                }
                            });
                        }
                    });
                }
                Focus::Older => c.load_older(),
                Focus::None | Focus::Wait => {}
            }
            if scroll {
                w.invoke_scroll_to_end();
                // Again once the list has laid out its new rows.
                let weak = w.as_weak();
                slint::Timer::single_shot(Duration::from_millis(30), move || {
                    if let Some(w) = weak.upgrade() {
                        w.invoke_scroll_to_end();
                    }
                });
            }
            c.load_pictures(to_load);
        });
    }

    // --- sending ---

    /// A message's content for the chat: with the group's current key, or
    /// for the other member (or for oneself, in Saved messages).
    fn encrypt_for(&self, chat: &Chat, id: &str, text: &str) -> Result<String, String> {
        let s = self.state.lock().unwrap();
        let me = s.me().ok_or("not signed in")?;
        ostrich_core::show::encrypt_for(&me, chat, id, text)
    }

    /// The server refused a group message: the key changed, or someone left
    /// and the next key is due. Fetches the keys (making the next one if
    /// needed) and encrypts the text again.
    async fn encrypt_again(&self, acc: &Account, chat_id: &str, id: &str, text: &str) -> Result<String, String> {
        let (mut keys, mut known) = {
            let s = self.state.lock().unwrap();
            (s.group_keys.get(chat_id).cloned().unwrap_or_default(), s.known.clone())
        };
        let me = ostrich_core::groups::Me {
            id: &acc.user_id,
            private_key: &acc.private_key,
        };
        let (chat, epoch) = acc
            .client
            .key_to_send(me, chat_id, &mut keys, &mut known)
            .await
            .map_err(|e| error_text(&e))?;
        let content = group_crypto::encrypt_group_message(text, id, &acc.user_id, &keys[&epoch], epoch, chat_id);
        {
            let mut s = self.state.lock().unwrap();
            s.group_keys.insert(chat_id.to_owned(), keys);
            s.known = known;
            if let Some(c) = s.chats.iter_mut().find(|c| c.id == chat_id) {
                *c = chat;
            }
        }
        self.save_known();
        Ok(content)
    }

    fn send(&self) {
        self.alive();
        let Some(w) = self.window.upgrade() else { return };
        let text = w.get_draft().to_string();
        let text = text.trim_end_matches(['\n', '\r']).to_owned();
        let Some(acc) = self.client() else { return };
        let (chat, editing, key_changed, has_files, uploading) = {
            let s = self.state.lock().unwrap();
            let Some(chat) = s.open_chat().cloned() else {
                return;
            };
            let changed = chat.kind == "direct" && s.known.changed(&chat.user_id, &chat.public_key, &chat.signing_key);
            (chat, s.editing.clone(), changed, !s.picked.is_empty(), s.uploading)
        };
        if key_changed || uploading || (text.trim().is_empty() && (editing.is_some() || !has_files)) {
            return;
        }

        if let Some(id) = editing {
            // The message keeps its files, forwarding and the rest: only the text changes.
            let mut payload = {
                let s = self.state.lock().unwrap();
                let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
                let Some(p) = s.messages.iter().find(|m| m.id == id).and_then(|m| view::payload_of(&me, chat, m)) else {
                    return;
                };
                p
            };
            payload.text = text;
            let plain = payload::encode_payload(&payload);
            let content = match self.encrypt_for(&chat, &id, &plain) {
                Ok(c) => c,
                Err(e) => return w.set_status(e.into()),
            };
            w.set_draft(self.draft_of(&chat.id).into());
            w.set_editing("".into());
            self.state.lock().unwrap().editing = None;
            let group = chat.kind == "group";
            let c = self.clone();
            self.rt.spawn(async move {
                let mut result = acc.client.edit_message(&chat.id, &id, &content).await;
                if group && is_group_key_error(&result) {
                    match c.encrypt_again(&acc, &chat.id, &id, &plain).await {
                        Ok(again) => result = acc.client.edit_message(&chat.id, &id, &again).await,
                        Err(e) => return c.ui(move |w| w.set_status(e.into())),
                    }
                }
                match result {
                    Ok(updated) => c.upsert(updated),
                    Err(e) => {
                        let t = error_text(&e);
                        c.ui(move |w| w.set_status(t.into()));
                    }
                }
            });
            return;
        }

        match self.seal_asked() {
            Ok(seal) => self.state.lock().unwrap().seal = seal,
            Err(e) => return w.set_status(e.into()),
        }
        w.global::<crate::Talk>().set_sealing(false);
        w.set_draft("".into());
        self.drop_draft(&chat.id);
        let reply_to = self.state.lock().unwrap().replying.take();
        w.global::<crate::Talk>().set_replying("".into());
        if has_files {
            return self.send_files(acc, chat, text, reply_to);
        }
        self.send_payload(
            acc,
            chat,
            Payload {
                text,
                ..Default::default()
            },
            reply_to,
        );
    }

    /// Encrypts a new message for the open chat and sends it, showing it as
    /// sending until the server has it.
    fn send_payload(&self, acc: Arc<Account>, chat: Chat, payload: Payload, reply_to: Option<String>) {
        let id = crypto::new_message_id();
        // Sealed: the payload goes time-locked inside the one sent.
        let seal = self.state.lock().unwrap().seal.take();
        let (sent, deliver_at) = match seal {
            Some(seal) => match Self::seal_payload(&payload, seal) {
                Ok(sealed) => sealed,
                Err(e) => return self.ui(move |w| w.set_status(e.into())),
            },
            None => (payload.clone(), None),
        };
        let plain = payload::encode_payload(&sent);
        // A look's photo is the message's file too.
        let look_photo = payload.look.as_ref().and_then(|l| l.photo.as_ref());
        let attachments: Vec<String> = payload.attachments.iter().chain(look_photo).map(|a| a.id.clone()).collect();
        let content = match self.encrypt_for(&chat, &id, &plain) {
            Ok(c) => c,
            Err(e) => return self.ui(move |w| w.set_status(e.into())),
        };
        let group = chat.kind == "group";
        let mentions = if group {
            self.mentions_in(&chat.id, &payload.text)
        } else {
            Vec::new()
        };
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let quoted = {
            let s = self.state.lock().unwrap();
            // Shown at once in its chat, with the quote, until the server has it.
            reply_to
                .as_ref()
                .and_then(|r| s.messages.iter().find(|m| &m.id == r))
                .map(|m| api::ReplyPreview {
                    id: m.id.clone(),
                    sender_id: m.sender_id.clone(),
                    sender_username: m.sender_username.clone(),
                    content: m.content.clone(),
                })
        };
        self.enqueue(outbox::Outgoing {
            id,
            chat_id: chat.id.clone(),
            sender_id: chat.own_id(&acc.user_id).to_owned(),
            content,
            reply_to: quoted,
            attachments,
            mentions,
            deliver_at,
            created_at: now,
            state: "sending".into(),
            error: None,
            plain: Some(plain),
        });
    }

    /// A message new or changed (from this device or the websocket).
    fn upsert(&self, message: Message) {
        let is_open = {
            let mut s = self.state.lock().unwrap();
            if let Some(chat) = s.chats.iter_mut().find(|c| c.id == message.chat_id) {
                let newer = chat.last_message.as_ref().is_none_or(|l| l.created_at <= message.created_at);
                if newer {
                    chat.last_message = Some(api::LastMessage {
                        id: message.id.clone(),
                        sender_id: message.sender_id.clone(),
                        sender_username: message.sender_username.clone(),
                        kind: message.kind.clone(),
                        content: message.content.clone(),
                        created_at: message.created_at.clone(),
                    });
                }
            }
            let open = s.open.as_deref() == Some(message.chat_id.as_str());
            if open {
                match s.messages.iter_mut().find(|m| m.id == message.id) {
                    Some(m) => *m = message,
                    None => s.messages.push(message),
                }
            }
            open
        };
        self.render_chats();
        if is_open {
            self.render_messages(true);
        }
    }

    fn message_action(&self, action: String, id: String) {
        let Some(w) = self.window.upgrade() else { return };
        let text = {
            let s = self.state.lock().unwrap();
            w.get_messages()
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.text.to_string())
                .filter(|_| s.open.is_some())
        };
        match action.as_str() {
            "link" => {
                drop(text);
                if let Some(name) = id.strip_prefix(crate::rich::MENTION) {
                    self.open_link(invites::Link::User(name.to_owned()));
                } else if let Some(link) = invites::parse_link(&id) {
                    self.open_link(link);
                } else if id.starts_with("https://") || id.starts_with("http://") {
                    let _ = open::that_detached(&id);
                }
            }
            "look" => {
                drop(text);
                self.show_look();
            }
            "Send again" => self.retry_outgoing(&id),
            "Remove" => self.discard_outgoing(&id),
            "Edit" => {
                // The text as written, without the lines the bubble adds.
                let text = {
                    let s = self.state.lock().unwrap();
                    let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
                    s.messages
                        .iter()
                        .find(|m| m.id == id)
                        .and_then(|m| view::payload_of(&me, chat, m))
                        .map(|p| p.text)
                };
                if let Some(text) = text {
                    self.state.lock().unwrap().editing = Some(id.clone());
                    w.set_editing(id.into());
                    w.global::<crate::Talk>()
                        .set_editing_text(text.split_whitespace().collect::<Vec<_>>().join(" ").into());
                    w.set_draft(text.into());
                }
            }
            "Delete" => {
                let (Some(acc), Some(chat)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
                    return;
                };
                let c = self.clone();
                self.rt.spawn(async move {
                    if acc.client.delete_message(&chat, &id).await.is_ok() {
                        c.remove_message(&id);
                    }
                });
            }
            "Copy" => {
                if let Some(text) = text {
                    self.copy(text);
                }
            }
            "Reply" => self.reply_to(&id),
            "Pin" => self.pin(Some(id)),
            "Unpin" => self.pin(None),
            "Forward" => self.choose_forward(vec![id]),
            "Select" => self.toggle_chosen(&id),
            "Server view" => self.open_server_view(Some(id)),
            "Report" => self.report(&id),
            other => {
                if let Some(emoji) = other.strip_prefix("React:") {
                    self.react(&id, emoji);
                }
            }
        }
    }

    fn remove_message(&self, id: &str) {
        self.state.lock().unwrap().messages.retain(|m| m.id != id);
        self.render_messages(false);
        // The chat list shows the last message, which may have been this one.
        let c = self.clone();
        self.rt.spawn(async move { c.reload_chats().await });
    }

    fn cancel_edit(&self) {
        let draft = {
            let mut s = self.state.lock().unwrap();
            s.editing = None;
            s.open.as_ref().and_then(|o| s.drafts.get(o).cloned()).unwrap_or_default()
        };
        self.ui(move |w| {
            w.set_editing("".into());
            w.set_draft(draft.into());
        });
    }

    fn typed(&self) {
        if let Some(w) = self.window.upgrade() {
            let text = w.get_draft().to_string();
            self.suggest_mentions(&text);
            self.keep_draft(text);
        }
        let s = self.state.lock().unwrap();
        if let (Some(tx), Some(open)) = (&s.realtime, &s.open) {
            let _ = tx.send(Command::Typing(open.clone()));
        }
    }

    // --- the websocket ---

    fn stop_realtime(&self) {
        self.state.lock().unwrap().realtime = None;
    }

    /// Keeps the websocket open while signed in: opened again after a drop,
    /// waiting longer each time (up to a minute).
    fn start_realtime(&self) {
        let (tx, mut rx) = mpsc::unbounded_channel::<Command>();
        {
            let mut s = self.state.lock().unwrap();
            s.realtime = Some(tx.clone());
        }
        let c = self.clone();
        self.rt.spawn(async move {
            let mut backoff = Duration::from_secs(1);
            let mut last_typing = std::time::Instant::now() - Duration::from_secs(10);
            loop {
                if tx.is_closed() || c.state.lock().unwrap().realtime.as_ref().is_none_or(|t| !t.same_channel(&tx)) {
                    return;
                }
                let Some(acc) = c.client() else { return };
                let mut conn = match Connection::open(&acc.client).await {
                    Ok(conn) => conn,
                    Err(ApiError::SessionExpired) => {
                        c.logout();
                        return;
                    }
                    Err(_) => {
                        c.ui(|w| {
                            w.set_status("Connecting…".into());
                            w.set_connected(false);
                        });
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(60));
                        continue;
                    }
                };
                backoff = Duration::from_secs(1);
                {
                    let mut s = c.state.lock().unwrap();
                    s.online = true;
                    s.server_offset_ms = conn.server_offset_ms();
                }
                c.calls_online();
                c.finish_move();
                c.ui(|w| {
                    w.set_status("".into());
                    w.set_connected(true);
                });
                let open = c.state.lock().unwrap().open.clone();
                if let Some(open) = open {
                    let _ = conn.join(&open).await;
                    // Messages that came while away.
                    c.open_chat(open);
                }
                c.reload_chats().await;
                // Back online: what waited goes, and what changed elsewhere comes.
                c.flush_outbox();
                c.sync_now();
                loop {
                    tokio::select! {
                        event = conn.next_event() => match event {
                            Some(event) => c.handle(event).await,
                            None => {
                                c.state.lock().unwrap().online = false;
                                c.ui(|w| w.set_connected(false));
                                break;
                            }
                        },
                        cmd = rx.recv() => match cmd {
                            None => {
                                c.state.lock().unwrap().online = false;
                                conn.close().await;
                                return;
                            }
                            Some(Command::Call(v)) => { let _ = conn.send(&v).await; }
                            Some(Command::Join(id)) => { let _ = conn.join(&id).await; }
                            Some(Command::Leave(id)) => { let _ = conn.leave(&id).await; }
                            Some(Command::Typing(id)) => {
                                if last_typing.elapsed() > Duration::from_secs(3) {
                                    last_typing = std::time::Instant::now();
                                    let _ = conn.typing(&id).await;
                                }
                            }
                        },
                    }
                    if c.state.lock().unwrap().realtime.as_ref().is_none_or(|t| !t.same_channel(&tx)) {
                        conn.close().await;
                        return;
                    }
                }
            }
        });
    }

    async fn handle(&self, event: Event) {
        match event {
            Event::Typing { chat_id, user_id } => {
                let open = {
                    let mut s = self.state.lock().unwrap();
                    if s.account.as_ref().is_some_and(|a| a.user_id == user_id) {
                        return;
                    }
                    s.typing
                        .insert((chat_id.clone(), user_id), std::time::Instant::now() + TYPING_SHOWN);
                    s.open.as_deref() == Some(&chat_id)
                };
                if open {
                    self.render_header();
                    // It ends by itself.
                    let c = self.clone();
                    self.rt.spawn(async move {
                        tokio::time::sleep(TYPING_SHOWN + Duration::from_millis(100)).await;
                        let now = std::time::Instant::now();
                        c.state.lock().unwrap().typing.retain(|_, until| *until > now);
                        c.render_header();
                    });
                }
            }
            Event::Message { chat_id, message } => {
                // The message ends its sender's "typing…".
                let ended = self
                    .state
                    .lock()
                    .unwrap()
                    .typing
                    .remove(&(chat_id.clone(), message.sender_id.clone()))
                    .is_some();
                if ended {
                    self.render_header();
                }
                let (notify_on, previews) = self.notify_settings();
                let (open, own, known) = {
                    let s = self.state.lock().unwrap();
                    let chat = s.chats.iter().find(|c| c.id == chat_id);
                    let own = s
                        .account
                        .as_ref()
                        .is_some_and(|a| chat.map_or(a.user_id.as_str(), |c| c.own_id(&a.user_id)) == message.sender_id);
                    (s.open.as_deref() == Some(&chat_id), own, chat.is_some())
                };
                if !known {
                    self.reload_chats().await;
                }
                if !open && !own {
                    // A freshly loaded chat already counts this message.
                    if known && let Some(chat) = self.state.lock().unwrap().chats.iter_mut().find(|c| c.id == chat_id) {
                        chat.unread_count += 1;
                    }
                    // Opened with the duress PIN, hidden chats stay silent.
                    let hidden = self.shown_filter().is_some_and(|d| !d.shows(&chat_id));
                    if let (true, false, Some((title, body))) = (notify_on, hidden, self.notice(&chat_id, &message, previews)) {
                        notify(title, body);
                    }
                }
                if !open {
                    self.cache_message(&chat_id, (*message).clone());
                }
                self.upsert(*message);
                if open && !own {
                    self.mark_read(&chat_id).await;
                }
            }
            Event::MessageUpdated { chat_id, message } => {
                if self.state.lock().unwrap().open.as_deref() != Some(&chat_id) {
                    self.cache_message(&chat_id, (*message).clone());
                }
                self.upsert(*message)
            }
            Event::MessageDeleted { chat_id, message_id } => {
                let pinned = self
                    .state
                    .lock()
                    .unwrap()
                    .chats
                    .iter()
                    .any(|c| c.id == chat_id && c.pinned_message.as_ref().is_some_and(|m| m.id == message_id));
                if pinned {
                    self.set_pinned(&chat_id, None);
                }
                if self.state.lock().unwrap().open.as_deref() != Some(&chat_id) {
                    self.uncache_message(&chat_id, &message_id);
                }
                self.remove_message(&message_id)
            }
            Event::PinnedMessage { chat_id, message } => self.set_pinned(&chat_id, message),
            Event::Read {
                chat_id,
                last_read_at,
                user_id,
            } => {
                let changed = {
                    let mut s = self.state.lock().unwrap();
                    let own = s.account.as_ref().is_some_and(|a| a.user_id == user_id);
                    if !own && s.open.as_deref() == Some(&chat_id) {
                        s.peer_read_at = last_read_at;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.render_messages(false);
                }
            }
            Event::Presence {
                user_id,
                online,
                last_seen_at,
            } => {
                {
                    let mut s = self.state.lock().unwrap();
                    for chat in s.chats.iter_mut().filter(|c| c.user_id == user_id) {
                        chat.online = online;
                        if last_seen_at.is_some() {
                            chat.last_seen_at = last_seen_at.clone();
                        }
                    }
                }
                self.render_chats();
                self.render_header();
            }
            Event::Reactions {
                chat_id,
                message_id,
                reactions,
            } => self.set_reactions(&chat_id, &message_id, reactions),
            Event::ChatDeleted { chat_id } => self.chat_gone(&chat_id).await,
            Event::ChatsChanged => {
                self.reload_chats().await;
                self.invites_changed();
            }
            Event::Call(event) => self.call_event(event).await,
            Event::Disappear => self.load_disappear(),
            Event::Recovery => self.load_recovery(),
            Event::SettingsChanged { version } => self.settings_changed(version).await,
            Event::Profile {
                user_id,
                username,
                avatar_id,
            } => self.profile_changed(&user_id, username, avatar_id),
            _ => {}
        }
    }
}

/// The server refused a group message because of its key.
/// What the open chat does about a message found by the search.
enum Focus {
    None,
    /// Shows it: its row.
    Show(String, usize),
    /// Its chat's newest messages have not come yet.
    Wait,
    /// Fetches older messages, it may be there.
    Older,
}

/// How many pages of older messages are fetched to find a message.
const MAX_FOCUS_PAGES: u8 = 20;

fn is_group_key_error<T>(result: &Result<T, ApiError>) -> bool {
    matches!(result, Err(ApiError::Server { code, .. }) if code == "group_key_changed" || code == "group_key_rotation_needed")
}

fn show_theme(w: &AppWindow, mode: &str) {
    w.global::<Theme>().set_mode(mode.into());
    set_dark(
        w,
        match mode {
            "light" => false,
            "dark" => true,
            _ => crate::system_theme::dark(),
        },
    );
}

fn set_dark(w: &AppWindow, dark: bool) {
    w.global::<Theme>().set_dark(dark);
    w.global::<Palette>()
        .set_color_scheme(if dark { ColorScheme::Dark } else { ColorScheme::Light });
}

/// A call coming in, also when the window is hidden.
fn notify_call(from: &str, video: bool) {
    let summary = format!("@{from} is {}calling", if video { "video " } else { "" });
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Ostrich")
            .summary(&summary)
            .body("Open Ostrich to answer")
            .show();
    });
}

/// A system notification of a new message: the chat, and its text or only
/// "New message" (Settings → Notifications).
fn notify(title: String, body: String) {
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Ostrich")
            .summary(&title)
            .body(&body)
            .show();
    });
}

/// A wait before the next PIN, as the web app writes it: "45 s" or "2:05".
fn wait_text(ms: u64) -> String {
    let seconds = ms.div_ceil(1000).max(1);
    let minutes = seconds / 60;
    if minutes > 0 {
        format!("{minutes}:{:02}", seconds % 60)
    } else {
        format!("{seconds} s")
    }
}
