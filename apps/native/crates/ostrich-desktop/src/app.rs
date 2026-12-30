//! The app's logic: signing in, the chats, the open chat, sending, the live
//! websocket and the app lock. The window only shows what this gives it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ostrich_core::api::{self, ApiError, Chat, Client, ClientConfig, Message, NewMessage};
use ostrich_core::crypto::{self, PrivateKey};
use ostrich_core::lock::{AppLock, PinResult};
use ostrich_core::realtime::{Connection, Event};
use ostrich_core::store::{LocalStore, new_device_key};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::secrets::{Secrets, StoredSession};
use crate::view::{self, Me};
use crate::{AppTray, AppWindow, ChatItem, MessageItem, Palette, Theme};
use slint::language::ColorScheme;

const CLIENT_NAME: &str = "desktop";
const THEME_KEY: &str = "ostrich-theme";

struct Account {
    client: Client,
    user_id: String,
    private_key: PrivateKey,
}

/// An own message not confirmed by the server yet.
struct Pending {
    message: Message,
    failed: bool,
}

#[derive(Default)]
struct State {
    account: Option<Arc<Account>>,
    chats: Vec<Chat>,
    open: Option<String>,
    messages: Vec<Message>,
    pending: Vec<Pending>,
    has_more: bool,
    peer_read_at: Option<String>,
    editing: Option<String>,
    new_ostrich_id: Option<Zeroizing<String>>,
    realtime: Option<mpsc::UnboundedSender<Command>>,
}

enum Command {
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
    server: String,
}

fn data_dir() -> std::path::PathBuf {
    directories::ProjectDirs::from("com", "Ostrich", "Ostrich")
        .map(|d| d.data_local_dir().to_owned())
        .unwrap_or_else(|| std::env::temp_dir().join("ostrich-desktop"))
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
            store,
            server,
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
        set_dark(w, self.store.read_string(THEME_KEY).as_deref() != Some("light"));
        w.set_version(env!("CARGO_PKG_VERSION").into());

        let c = self.clone();
        w.on_login(move || c.login());
        let c = self.clone();
        w.on_register(move || c.register());
        let c = self.clone();
        w.on_id_saved(move || c.id_saved());
        let c = self.clone();
        w.on_copy_id(move || c.copy_id());
        let c = self.clone();
        w.on_unlock(move || c.unlock());
        let c = self.clone();
        w.on_open_chat(move |id| c.open_chat(id.to_string()));
        let c = self.clone();
        w.on_send(move || c.send());
        let c = self.clone();
        w.on_new_chat(move |name| c.new_chat(name.to_string()));
        let c = self.clone();
        w.on_load_older(move || c.load_older());
        let c = self.clone();
        w.on_message_action(move |action, id| c.message_action(action.to_string(), id.to_string()));
        let c = self.clone();
        w.on_cancel_edit(move || c.cancel_edit());
        let c = self.clone();
        w.on_typed(move || c.typed());
        let c = self.clone();
        w.on_toggle_theme(move || c.toggle_theme());
        let c = self.clone();
        w.on_logout(move || c.logout());
        let c = self.clone();
        w.on_lock(move || c.lock_now());
    }

    fn lock(&self) -> AppLock<&LocalStore> {
        AppLock::load(self.store.as_ref())
    }

    /// At start: the remembered session, behind the app lock if there is one.
    pub fn start(&self) {
        let Some(saved) = self.secrets.session() else {
            self.ui(|w| w.set_screen("login".into()));
            return;
        };
        let Some(key) = crypto::unb64(&saved.private_key).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
            self.secrets.remove("session");
            self.ui(|w| w.set_screen("login".into()));
            return;
        };
        let client = match Client::new(ClientConfig::new(&saved.server, CLIENT_NAME)) {
            Ok(c) => c.with_token(&saved.token),
            Err(_) => return,
        };
        self.state.lock().unwrap().account = Some(Arc::new(Account {
            client,
            user_id: saved.user_id,
            private_key: Zeroizing::new(key),
        }));
        let locked = self.lock().is_locked();
        self.ui(move |w| {
            w.set_username(saved.username.into());
            w.set_screen(if locked { "lock" } else { "chats" }.into());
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
            let anon = match Client::new(ClientConfig::new(&c.server, CLIENT_NAME)) {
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
        w.set_busy(true);
        w.set_error("".into());
        let c = self.clone();
        self.rt.spawn(async move {
            let anon = match Client::new(ClientConfig::new(&c.server, CLIENT_NAME)) {
                Ok(a) => a,
                Err(e) => return c.fail_login(error_text(&e)),
            };
            match anon.register(username.trim(), &password).await {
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
            w.set_login_ostrich_id("".into());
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
        self.ui(|w| {
            w.set_new_ostrich_id("".into());
            w.set_screen("chats".into());
        });
    }

    fn copy_id(&self) {
        if let Some(w) = self.window.upgrade() {
            self.copy(w.get_new_ostrich_id().to_string());
        }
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
        w.set_pin("".into());
        let result = self.lock().enter_pin(&pin, now_ms());
        match result {
            Ok(PinResult::Unlock) | Ok(PinResult::Duress) => {
                w.set_error("".into());
                w.set_screen("chats".into());
                self.signed_in();
            }
            Ok(PinResult::Wipe) => self.wipe(),
            Ok(PinResult::Wrong { failures, wait_until }) => {
                let wait = wait_until.saturating_sub(now_ms()) / 1000;
                w.set_error(
                    if wait > 0 {
                        format!("Wrong PIN ({failures}). Wait {wait} s.")
                    } else {
                        format!("Wrong PIN ({failures})")
                    }
                    .into(),
                );
            }
            Ok(PinResult::Wait { wait_until }) => {
                w.set_error(format!("Wait {} s", wait_until.saturating_sub(now_ms()) / 1000).into());
            }
            Err(e) => w.set_error(e.to_string().into()),
        }
    }

    fn lock_now(&self) {
        let mut lock = self.lock();
        if lock.config().is_none() {
            // A first PIN is set in Settings (next stage); until then "Lock"
            // without a PIN does nothing.
            self.ui(|w| w.set_status("Set a PIN in Settings to lock the app".into()));
            return;
        }
        lock.lock_now();
        self.stop_realtime();
        self.ui(|w| {
            w.set_messages(ModelRc::default());
            w.set_screen("lock".into());
        });
    }

    /// The wipe PIN or too many wrong PINs: the session ends on the server,
    /// then everything of Ostrich on this device goes.
    fn wipe(&self) {
        let acc = self.client();
        self.stop_realtime();
        *self.state.lock().unwrap() = State::default();
        self.secrets.remove("session");
        self.secrets.remove("device-key");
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
        let acc = self.client();
        self.stop_realtime();
        *self.state.lock().unwrap() = State::default();
        self.secrets.remove("session");
        if let Some(acc) = acc {
            self.rt.spawn(async move {
                let _ = acc.client.logout().await;
            });
        }
        self.ui(|w| {
            w.set_chats(ModelRc::default());
            w.set_messages(ModelRc::default());
            w.set_selected_chat("".into());
            w.set_screen("login".into());
        });
    }

    fn toggle_theme(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let dark = !w.global::<Theme>().get_dark();
        set_dark(&w, dark);
        let _ = self.store.write(THEME_KEY, if dark { b"dark" } else { b"light" });
    }

    // --- chats ---

    async fn reload_chats(&self) {
        let Some(acc) = self.client() else { return };
        match acc.client.chats().await {
            Ok(chats) => {
                let chats: Vec<Chat> = chats.into_iter().filter(|c| c.kind != "room").collect();
                self.state.lock().unwrap().chats = chats;
                self.render_chats();
            }
            Err(ApiError::SessionExpired) => self.logout(),
            Err(e) => {
                let text = error_text(&e);
                self.ui(move |w| w.set_status(text.into()));
            }
        }
    }

    fn render_chats(&self) {
        let (items, total) = {
            let s = self.state.lock().unwrap();
            let Some(acc) = &s.account else { return };
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            let mut chats: Vec<&Chat> = s.chats.iter().collect();
            chats.sort_by(|a, b| {
                let at = |c: &Chat| {
                    c.last_message
                        .as_ref()
                        .map(|m| m.created_at.clone())
                        .unwrap_or_else(|| c.updated_at.clone())
                };
                b.pinned.cmp(&a.pinned).then_with(|| at(b).cmp(&at(a)))
            });
            let items: Vec<ChatItem> = chats.iter().map(|c| view::chat_item(&me, c)).collect();
            let total: u32 = s.chats.iter().filter(|c| !c.muted).map(|c| c.unread_count).sum();
            (items, total)
        };
        if let Some(tray) = &self.tray {
            let _ = tray.upgrade_in_event_loop(move |t| t.set_unread(total as i32));
        }
        self.ui(move |w| {
            w.set_chats(ModelRc::new(VecModel::from(items)));
            w.set_unread_total(total as i32);
            w.set_status("".into());
        });
    }

    fn new_chat(&self, name: String) {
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
                    if let Some(id) = v.pointer("/chat/id").and_then(|v| v.as_str()) {
                        c.open_chat(id.to_owned());
                    }
                }
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| w.set_status(text.into()));
                }
            }
        });
    }

    fn open_chat(&self, id: String) {
        let previous = {
            let mut s = self.state.lock().unwrap();
            let previous = s.open.replace(id.clone());
            s.messages.clear();
            s.pending.clear();
            s.editing = None;
            s.has_more = false;
            s.peer_read_at = None;
            if let Some(chat) = s.chats.iter_mut().find(|c| c.id == id) {
                chat.unread_count = 0;
            }
            previous
        };
        if let Some(tx) = &self.state.lock().unwrap().realtime {
            if let Some(p) = previous.filter(|p| *p != id) {
                let _ = tx.send(Command::Leave(p));
            }
            let _ = tx.send(Command::Join(id.clone()));
        }
        self.render_chats();
        self.render_header();
        let idc = id.clone();
        self.ui(move |w| {
            w.set_selected_chat(idc.into());
            w.set_editing("".into());
            w.set_draft("".into());
            w.set_messages(ModelRc::default());
        });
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
        let (title, subtitle) = {
            let s = self.state.lock().unwrap();
            let Some(chat) = s.open.as_ref().and_then(|id| s.chats.iter().find(|c| &c.id == id)) else {
                return;
            };
            let subtitle = if chat.kind == "group" {
                format!("{} members", chat.member_count)
            } else if chat.kind == "saved" {
                String::new()
            } else if chat.online {
                "online".into()
            } else if chat.public_key.is_empty() {
                "has not set up encryption yet".into()
            } else {
                chat.last_seen_at
                    .as_deref()
                    .map(|t| format!("last seen {}", view::short_time(t)))
                    .unwrap_or_default()
            };
            (view::chat_title(chat), subtitle)
        };
        self.ui(move |w| {
            w.set_chat_title(title.into());
            w.set_chat_subtitle(subtitle.into());
        });
    }

    fn render_messages(&self, scroll: bool) {
        let (items, has_more) = {
            let s = self.state.lock().unwrap();
            let (Some(acc), Some(open)) = (&s.account, &s.open) else { return };
            let Some(chat) = s.chats.iter().find(|c| &c.id == open) else {
                return;
            };
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            let mut items: Vec<MessageItem> = s
                .messages
                .iter()
                .map(|m| view::message_item(&me, chat, m, s.peer_read_at.as_deref(), None))
                .collect();
            items.extend(
                s.pending
                    .iter()
                    .map(|p| view::message_item(&me, chat, &p.message, None, Some(if p.failed { "failed" } else { "sending" }))),
            );
            (items, s.has_more)
        };
        self.ui(move |w| {
            w.set_messages(ModelRc::new(VecModel::from(items)));
            w.set_has_more(has_more);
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
        });
    }

    // --- sending ---

    fn send(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let text = w.get_draft().to_string();
        let text = text.trim_end_matches(['\n', '\r']).to_owned();
        if text.trim().is_empty() {
            return;
        }
        let Some(acc) = self.client() else { return };
        let (chat, editing) = {
            let s = self.state.lock().unwrap();
            let Some(chat) = s.open.as_ref().and_then(|id| s.chats.iter().find(|c| &c.id == id)).cloned() else {
                return;
            };
            (chat, s.editing.clone())
        };
        if chat.kind == "group" {
            w.set_status("Groups come with the next stage of this app".into());
            return;
        }
        let peer_key = if chat.kind == "saved" {
            crypto::public_key_of(&acc.private_key)
        } else {
            chat.public_key.clone()
        };
        w.set_draft("".into());
        w.set_editing("".into());

        if let Some(id) = editing {
            self.state.lock().unwrap().editing = None;
            let c = self.clone();
            self.rt.spawn(async move {
                let Ok(content) = crypto::encrypt_message(&text, &id, &acc.user_id, &acc.private_key, &peer_key, &chat.id) else {
                    return;
                };
                match acc.client.edit_message(&chat.id, &id, &content).await {
                    Ok(updated) => c.upsert(updated),
                    Err(e) => {
                        let t = error_text(&e);
                        c.ui(move |w| w.set_status(t.into()));
                    }
                }
            });
            return;
        }

        let id = crypto::new_message_id();
        let content = match crypto::encrypt_message(&text, &id, &acc.user_id, &acc.private_key, &peer_key, &chat.id) {
            Ok(c) => c,
            Err(e) => {
                w.set_status(e.to_string().into());
                w.set_draft(text.into());
                return;
            }
        };
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let message = Message {
            id: id.clone(),
            chat_id: chat.id.clone(),
            sender_id: acc.user_id.clone(),
            content: content.clone(),
            created_at: now,
            ..Default::default()
        };
        self.state.lock().unwrap().pending.push(Pending { message, failed: false });
        self.render_messages(true);

        let c = self.clone();
        self.rt.spawn(async move {
            let result = acc
                .client
                .send_message(
                    &chat.id,
                    &NewMessage {
                        id: id.clone(),
                        content,
                        ..Default::default()
                    },
                )
                .await;
            match result {
                Ok(sent) => {
                    c.state.lock().unwrap().pending.retain(|p| p.message.id != id);
                    c.upsert(sent);
                }
                Err(_) => {
                    if let Some(p) = c.state.lock().unwrap().pending.iter_mut().find(|p| p.message.id == id) {
                        p.failed = true;
                    }
                    c.render_messages(false);
                }
            }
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
                s.pending.retain(|p| p.message.id != message.id);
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
            "Edit" => {
                if let Some(text) = text {
                    self.state.lock().unwrap().editing = Some(id.clone());
                    w.set_editing(id.into());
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
            _ => {}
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
        self.state.lock().unwrap().editing = None;
        self.ui(|w| {
            w.set_editing("".into());
            w.set_draft("".into());
        });
    }

    fn typed(&self) {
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
                        c.ui(|w| w.set_status("Connecting…".into()));
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(60));
                        continue;
                    }
                };
                backoff = Duration::from_secs(1);
                c.ui(|w| w.set_status("".into()));
                let open = c.state.lock().unwrap().open.clone();
                if let Some(open) = open {
                    let _ = conn.join(&open).await;
                    // Messages that came while away.
                    c.open_chat(open);
                }
                c.reload_chats().await;
                loop {
                    tokio::select! {
                        event = conn.next_event() => match event {
                            Some(event) => c.handle(event).await,
                            None => break,
                        },
                        cmd = rx.recv() => match cmd {
                            None => {
                                conn.close().await;
                                return;
                            }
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
            Event::Message { chat_id, message } => {
                let (open, own, known, muted, title) = {
                    let s = self.state.lock().unwrap();
                    let own = s.account.as_ref().is_some_and(|a| a.user_id == message.sender_id);
                    let chat = s.chats.iter().find(|c| c.id == chat_id);
                    (
                        s.open.as_deref() == Some(&chat_id),
                        own,
                        chat.is_some(),
                        chat.is_some_and(|c| c.muted),
                        chat.map(view::chat_title),
                    )
                };
                if !known {
                    self.reload_chats().await;
                }
                if !open && !own {
                    // A freshly loaded chat already counts this message.
                    if known && let Some(chat) = self.state.lock().unwrap().chats.iter_mut().find(|c| c.id == chat_id) {
                        chat.unread_count += 1;
                    }
                    if !muted {
                        notify(&title.unwrap_or_else(|| "Ostrich".into()));
                    }
                }
                self.upsert(*message);
                if open && !own {
                    self.mark_read(&chat_id).await;
                }
            }
            Event::MessageUpdated { message, .. } => self.upsert(*message),
            Event::MessageDeleted { message_id, .. } => self.remove_message(&message_id),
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
            Event::ChatsChanged | Event::ChatDeleted { .. } => self.reload_chats().await,
            _ => {}
        }
    }
}

fn set_dark(w: &AppWindow, dark: bool) {
    w.global::<Theme>().set_dark(dark);
    w.global::<Palette>()
        .set_color_scheme(if dark { ColorScheme::Dark } else { ColorScheme::Light });
}

/// A system notification that says who wrote, never what: the text stays in
/// the app (like the apps' default of no previews).
fn notify(from: &str) {
    let from = from.to_owned();
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Ostrich")
            .summary(&from)
            .body("New message")
            .show();
    });
}
