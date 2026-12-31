//! One-to-one audio and video calls in direct chats, as in the apps
//! (mobile-web features/calls/calls.ts): the server passes the signals
//! between the two devices, encrypted for the other member (the core's
//! calls.rs), and the call itself goes straight between them (rtc.rs).
//!
//! A call runs as its own task: the window's buttons, the server's events
//! and the connection's news come to it in order, so its state needs no
//! lock. One call at a time; the server says "busy" to other callers.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How a video call shows both videos: "pip" or "split".
const LAYOUT_KEY: &str = "ostrich-call-layout";

use ostrich_core::api::Chat;
use ostrich_core::calls::{self, CallCommand, CallEvent, Candidate, Phrase, Signal};
use ostrich_core::payload::{CallEntry, CallOutcome, Payload};
use ostrich_core::realtime;
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use tokio::sync::mpsc;

use super::{Account, Command, Controller};
use crate::camera::{Capture, Picture};
use crate::rtc::{self, Connection, Link, LinkState};
use crate::{AppWindow, Call as CallUi, PhraseItem};

/// An ended call stays on screen this long, saying how it ended.
const ENDED_SHOWN: Duration = Duration::from_millis(1800);
/// A short message (e.g. that the camera can't be used) shows this long.
const NOTICE_SHOWN: Duration = Duration::from_secs(4);

/// Calls this device has seen, so an offer sent again cannot ring again.
static SEEN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// What the call's task is told.
pub(super) enum Input {
    /// Answer; with this side's camera on.
    Accept(bool),
    Decline,
    HangUp,
    ToggleMute,
    ToggleCamera,
    /// The handshake: which of the choices is the other's sentence (none).
    Pick(Option<usize>),
    /// The websocket is back: this device's new socket takes its place.
    Resume,
    /// Signed out: the call ends, writing nothing.
    Gone,
    Server(CallEvent),
    /// This side's camera has a new picture.
    Local(Picture),
    /// The other side's video has a new picture.
    Remote(Picture),
}

/// The call of this device, for the rest of the app.
pub(super) struct Current {
    pub id: String,
    pub tx: mpsc::UnboundedSender<Input>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Outgoing,
    Incoming,
    Connecting,
    Active,
    Reconnecting,
    Ended,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Outgoing => "outgoing",
            Phase::Incoming => "incoming",
            Phase::Connecting => "connecting",
            Phase::Active => "active",
            Phase::Reconnecting => "reconnecting",
            Phase::Ended => "ended",
        }
    }
}

enum Handshake {
    /// The caller's nonce did not match what its offer committed to.
    Broken,
    Ready {
        mine: Phrase,
        choices: Vec<Phrase>,
        heard: Option<bool>,
        peer_heard: Option<bool>,
    },
}

struct Session {
    c: Controller,
    acc: Arc<Account>,
    chat: Chat,
    id: String,
    outgoing: bool,
    phase: Phase,
    /// Started as a video call.
    video: bool,
    muted: bool,
    peer_muted: bool,
    peer_camera: bool,
    connected_at: Option<Instant>,
    nonce: String,
    /// Incoming: the caller's offer (its description and commitment).
    offer: Option<(String, String)>,
    peer_nonce: Option<String>,
    /// Answered: signals can go to the other side.
    answered: bool,
    conn: Option<Connection>,
    link: mpsc::UnboundedSender<Link>,
    to_self: mpsc::UnboundedSender<Input>,
    camera: Option<Capture>,
    has_remote: bool,
    candidates: Vec<Candidate>,
    handshake: Option<Handshake>,
    notice: String,
    end_text: String,
    tone: Option<crate::tones::Tone>,
    // Timers: when each is due.
    ring_at: Option<Instant>,
    keepalive_at: Option<Instant>,
    flush_at: Option<Instant>,
    restart_at: Option<Instant>,
    lost_at: Option<Instant>,
    notice_until: Option<Instant>,
}

/// A call that waits for "Call anyway" or "Answer anyway" in Tor mode;
/// `video`: with the camera on.
#[derive(Clone, Copy)]
enum Ask {
    Call(bool),
    Answer(bool),
}

/// The call asked about, and for an answer the incoming call's id.
static TOR_ASK: std::sync::Mutex<Option<(Ask, Option<String>)>> = std::sync::Mutex::new(None);

impl Controller {
    pub(super) fn wire_calls(&self, w: &AppWindow) {
        let g = w.global::<CallUi>();
        let c = self.clone();
        g.on_start(move |video| c.ask_outside_tor(Ask::Call(video)));
        let c = self.clone();
        g.on_accept(move |video| c.ask_outside_tor(Ask::Answer(video)));
        let c = self.clone();
        g.on_tor_go(move || c.tor_go());
        let c = self.clone();
        g.on_decline(move || c.to_call(Input::Decline));
        let c = self.clone();
        g.on_hang_up(move || c.to_call(Input::HangUp));
        let c = self.clone();
        g.on_toggle_mute(move || c.to_call(Input::ToggleMute));
        let c = self.clone();
        g.on_toggle_camera(move || c.to_call(Input::ToggleCamera));
        let c = self.clone();
        g.on_pick(move |i| c.to_call(Input::Pick(usize::try_from(i).ok())));
        // Side by side or picture in picture, kept as the apps keep it.
        g.set_split(self.store.read_string(LAYOUT_KEY).as_deref() == Some("split"));
        let c = self.clone();
        g.on_set_split(move |split| {
            let _ = c.store.write(LAYOUT_KEY, if split { b"split" } else { b"pip" });
        });
    }

    /// Tor mode: calls cannot go through Tor (WebRTC sends audio and video
    /// over UDP, which Tor does not carry), so starting or answering one
    /// shows this device's IP address to the other person, or to the call
    /// server when it relays. Each call asks first; nothing of it is set up
    /// before the user agrees (an incoming call's offer is only read until
    /// it is answered). Without Tor mode, straight on.
    fn ask_outside_tor(&self, ask: Ask) {
        if !crate::tor::on() {
            return self.go(ask);
        }
        let (peer, call_id) = {
            let s = self.state.lock().unwrap();
            match ask {
                Ask::Call(_) => (s.open_chat().map(|c| c.username.clone()), None),
                Ask::Answer(_) => (None, s.call.as_ref().map(|c| c.id.clone())),
            }
        };
        if matches!(ask, Ask::Answer(_)) && call_id.is_none() {
            return;
        }
        *TOR_ASK.lock().unwrap() = Some((ask, call_id));
        self.ui(move |w| {
            let g = w.global::<CallUi>();
            let peer = peer.unwrap_or_else(|| g.get_peer().trim_start_matches('@').to_owned());
            let answering = matches!(ask, Ask::Answer(_));
            g.set_tor_title(if answering { "Answer outside Tor?" } else { "Call outside Tor?" }.into());
            g.set_tor_text(
                format!(
                    "Calls can't go through Tor. This call connects without it, and @{peer} or the call server will see your IP address. Your messages keep going through Tor."
                )
                .into(),
            );
            g.set_tor_label(if answering { "Answer anyway" } else { "Call anyway" }.into());
            g.set_tor_ask(if answering { "answer" } else { "call" }.into());
        });
    }

    /// Agreed to the question above: the call goes ahead, if it is still
    /// the one asked about.
    fn tor_go(&self) {
        self.ui(|w| w.global::<CallUi>().set_tor_ask("".into()));
        let Some((ask, call_id)) = TOR_ASK.lock().unwrap().take() else {
            return;
        };
        if let Some(id) = call_id {
            let same = self.state.lock().unwrap().call.as_ref().is_some_and(|c| c.id == id);
            if !same {
                return;
            }
        }
        self.go(ask);
    }

    fn go(&self, ask: Ask) {
        match ask {
            Ask::Call(video) => self.start_call(video),
            Ask::Answer(video) => self.to_call(Input::Accept(video)),
        }
    }

    fn to_call(&self, input: Input) {
        if let Some(call) = &self.state.lock().unwrap().call {
            let _ = call.tx.send(input);
        }
    }

    /// Sends a call's command over the websocket; false when offline.
    fn send_call(&self, command: CallCommand) -> bool {
        let s = self.state.lock().unwrap();
        s.online
            && s.realtime
                .as_ref()
                .is_some_and(|tx| tx.send(Command::Call(command.to_value())).is_ok())
    }

    /// Why a call can't start in this chat, if it can't.
    pub(super) fn call_blocker(chat: &Chat, key_changed: bool) -> Option<String> {
        if chat.kind != "direct" {
            return Some("Calls are only in direct chats".into());
        }
        if chat.blocked_by_me {
            return Some(format!("Unblock @{} to call them", chat.username));
        }
        if chat.blocked {
            return Some(format!("You can't call @{}", chat.username));
        }
        if chat.public_key.is_empty() {
            return Some(format!("@{} has not set up end-to-end encryption yet", chat.username));
        }
        if key_changed {
            return Some(format!(
                "@{}'s security key has changed: compare the safety code in the chat menu first",
                chat.username
            ));
        }
        None
    }

    /// Calls the open chat's other member; `video`: with the camera on.
    fn start_call(&self, video: bool) {
        let (acc, chat, busy, online, key_changed) = {
            let s = self.state.lock().unwrap();
            let chat = s.open_chat().cloned();
            let key_changed = chat
                .as_ref()
                .is_some_and(|c| s.known.changed(&c.user_id, &c.public_key, &c.signing_key));
            (s.account.clone(), chat, s.call.is_some(), s.online, key_changed)
        };
        let (Some(acc), Some(chat)) = (acc, chat) else { return };
        let problem = Self::call_blocker(&chat, key_changed)
            .or_else(|| busy.then(|| "You are already in a call".to_owned()))
            .or_else(|| (!online).then(|| "You're offline".to_owned()));
        if let Some(problem) = problem {
            return self.ui(move |w| w.set_status(problem.into()));
        }
        let id = ostrich_core::crypto::new_message_id();
        self.begin(Session::new(self.clone(), acc, chat, id, true, video), None);
    }

    /// The server's news about a call.
    pub(super) async fn call_event(&self, event: CallEvent) {
        let CallEvent::Incoming {
            call_id,
            chat_id,
            caller_id,
            data,
        } = event
        else {
            return self.to_call_by_id(event);
        };
        if self.state.lock().unwrap().call.is_some() || SEEN.lock().unwrap().contains(&call_id) {
            return;
        }
        let find = |c: &Controller| c.state.lock().unwrap().chats.iter().find(|ch| ch.id == chat_id).cloned();
        let chat = match find(self) {
            Some(chat) => Some(chat),
            None => {
                self.reload_chats().await;
                find(self)
            }
        };
        let Some(chat) = chat else { return };
        let Some(acc) = self.client() else { return };
        // Under the duress PIN, a hidden chat's call does not ring.
        if self.shown_filter().is_some_and(|f| !f.shows(&chat.id)) {
            return;
        }
        if chat.kind != "direct" || chat.public_key.is_empty() || chat.user_id != caller_id {
            return;
        }
        let Some(Signal::Offer { sdp, commit, t, video }) =
            Signal::open(&data, &chat.id, &call_id, &caller_id, &acc.private_key, &chat.public_key)
        else {
            return;
        };
        let server_now = realtime::now_ms() + self.state.lock().unwrap().server_offset_ms;
        if (server_now - t).abs() > calls::OFFER_MAX_AGE_MS {
            return;
        }
        let name = chat.username.clone();
        let session = Session::new(self.clone(), acc, chat, call_id, false, video);
        self.begin(session, Some((sdp, commit)));
        super::notify_call(&name, video);
        self.ui(|w| {
            let _ = w.show();
        });
    }

    fn to_call_by_id(&self, event: CallEvent) {
        if let Some(call) = &self.state.lock().unwrap().call
            && call.id == event.call_id()
        {
            let _ = call.tx.send(Input::Server(event));
        }
    }

    /// The websocket is back (a call goes on through the new socket), or
    /// signed out (the call ends).
    pub(super) fn calls_online(&self) {
        self.to_call(Input::Resume);
    }

    /// Signing out or wiping: the call ends now, while the websocket is
    /// still there.
    pub(super) fn end_call(&self) {
        let call = self.state.lock().unwrap().call.as_ref().map(|c| (c.id.clone(), c.tx.clone()));
        if let Some((id, tx)) = call {
            self.send_call(CallCommand::Hangup { call_id: &id });
            let _ = tx.send(Input::Gone);
        }
    }

    fn begin(&self, mut session: Session, offer: Option<(String, String)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        session.to_self = tx.clone();
        session.offer = offer;
        SEEN.lock().unwrap().insert(session.id.clone());
        {
            let mut s = self.state.lock().unwrap();
            if s.call.is_some() {
                return;
            }
            s.call = Some(Current {
                id: session.id.clone(),
                tx,
            });
        }
        self.ui(|w| {
            let g = w.global::<CallUi>();
            g.set_minimized(false);
            g.set_handshake_open(false);
        });
        self.rt.spawn(session.run(rx));
    }

    /// The call is over and its screen gone.
    fn call_over(&self, id: &str) {
        let mut s = self.state.lock().unwrap();
        if s.call.as_ref().is_some_and(|c| c.id == id) {
            s.call = None;
            drop(s);
            self.ui(|w| {
                let g = w.global::<CallUi>();
                g.set_phase("".into());
                g.set_remote(Image::default());
                g.set_local(Image::default());
            });
        }
    }
}

pub(super) fn image_of((w, h, rgba): Picture) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    (rgba.len() == (w * h * 4) as usize).then(|| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h))
}

impl Session {
    fn new(c: Controller, acc: Arc<Account>, chat: Chat, id: String, outgoing: bool, video: bool) -> Session {
        let (link, _) = mpsc::unbounded_channel();
        let (to_self, _) = mpsc::unbounded_channel();
        Session {
            c,
            acc,
            chat,
            id,
            outgoing,
            phase: if outgoing { Phase::Outgoing } else { Phase::Incoming },
            video,
            muted: false,
            peer_muted: false,
            peer_camera: video && !outgoing,
            connected_at: None,
            nonce: calls::new_nonce(),
            offer: None,
            peer_nonce: None,
            answered: false,
            conn: None,
            link,
            to_self,
            camera: None,
            has_remote: false,
            candidates: Vec::new(),
            handshake: None,
            notice: String::new(),
            end_text: String::new(),
            tone: None,
            ring_at: None,
            keepalive_at: None,
            flush_at: None,
            restart_at: None,
            lost_at: None,
            notice_until: None,
        }
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Input>) {
        let (link_tx, mut link_rx) = mpsc::unbounded_channel();
        self.link = link_tx;
        if self.outgoing {
            self.call().await;
        } else {
            self.tone = crate::tones::ringing();
            // A video call: this side's camera, to see before answering with it.
            if self.video {
                self.start_camera();
            }
        }
        self.show();
        let mut second = tokio::time::interval(Duration::from_secs(1));
        // The meters and the route under the name, four times a second.
        let mut quarter = tokio::time::interval(Duration::from_millis(250));
        while self.phase != Phase::Ended {
            let due = self.next_due();
            tokio::select! {
                input = rx.recv() => match input {
                    Some(input) => self.input(input).await,
                    None => self.hang_up(),
                },
                Some(link) = link_rx.recv() => self.link(link).await,
                () = tokio::time::sleep_until(due.into()) => self.timers().await,
                _ = second.tick() => {
                    if self.phase == Phase::Active {
                        self.show();
                    }
                }
                _ = quarter.tick() => self.show_quality().await,
            }
        }
        self.show();
        tokio::time::sleep(ENDED_SHOWN).await;
        self.c.call_over(&self.id);
    }

    async fn show_quality(&self) {
        let live = matches!(self.phase, Phase::Active | Phase::Reconnecting);
        let q = match (&self.conn, live) {
            (Some(conn), true) => Some(conn.quality().await),
            _ => None,
        };
        let muted = self.muted;
        self.c.ui(move |w| {
            let g = w.global::<CallUi>();
            let Some(q) = q else {
                g.set_quality(false);
                return;
            };
            g.set_quality(true);
            g.set_mic_bars(q.mic_level.map_or(-1, |l| if muted { 0 } else { rtc::bars(l) }));
            g.set_peer_bars(q.peer_level.map_or(-1, rtc::bars));
            g.set_route(q.route_text().into());
        });
    }

    fn next_due(&self) -> Instant {
        [
            self.ring_at,
            self.keepalive_at,
            self.flush_at,
            self.restart_at,
            self.lost_at,
            self.notice_until,
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))
    }

    async fn timers(&mut self) {
        let now = Instant::now();
        let due = |t: &mut Option<Instant>| {
            if t.is_some_and(|t| t <= now) {
                *t = None;
                true
            } else {
                false
            }
        };
        if due(&mut self.ring_at) {
            self.hang_up();
        }
        if due(&mut self.keepalive_at) {
            self.c.send_call(CallCommand::Keepalive { call_id: &self.id });
            self.keepalive_at = Some(now + Duration::from_millis(calls::KEEPALIVE_MS));
        }
        if due(&mut self.flush_at) {
            self.flush_candidates();
        }
        if due(&mut self.restart_at) {
            self.restart_ice().await;
        }
        if due(&mut self.lost_at) {
            self.c.send_call(CallCommand::Hangup { call_id: &self.id });
            let outcome = self.outgoing.then_some(CallOutcome::Answered(0));
            self.finish("Connection lost", outcome);
        }
        if due(&mut self.notice_until) {
            self.notice.clear();
            self.show();
        }
    }

    fn notify(&mut self, notice: String) {
        self.notice = notice;
        self.notice_until = Some(Instant::now() + NOTICE_SHOWN);
        self.show();
    }

    fn seal(&self, signal: &Signal) -> Option<String> {
        signal
            .seal(
                &self.chat.id,
                &self.id,
                &self.acc.user_id,
                &self.acc.private_key,
                &self.chat.public_key,
            )
            .ok()
    }

    fn open(&self, data: &str) -> Option<Signal> {
        Signal::open(
            data,
            &self.chat.id,
            &self.id,
            &self.chat.user_id,
            &self.acc.private_key,
            &self.chat.public_key,
        )
    }

    fn signal(&self, signal: &Signal) {
        if self.answered
            && self.phase != Phase::Ended
            && let Some(data) = self.seal(signal)
        {
            self.c.send_call(CallCommand::Signal {
                call_id: &self.id,
                data: &data,
            });
        }
    }

    async fn connect(&mut self) -> Result<(), String> {
        // Direct connections only if the TURN server's list can't be had.
        let servers = self.acc.client.ice_servers().await.unwrap_or_default();
        let conn = Connection::open(&servers, self.link.clone())?;
        if let Some(cam) = &self.camera {
            cam.send_to(conn.camera());
        }
        self.conn = Some(conn);
        Ok(())
    }

    /// Turns this side's camera on.
    fn start_camera(&mut self) {
        if self.camera.is_some() {
            return;
        }
        let tx = self.to_self.clone();
        match Capture::start(move |p| {
            let _ = tx.send(Input::Local(p));
        }) {
            Ok(cam) => {
                if let Some(conn) = &self.conn {
                    cam.send_to(conn.camera());
                }
                self.camera = Some(cam);
                self.signal(&Signal::Camera(true));
                self.show();
            }
            Err(e) => self.notify(e),
        }
    }

    fn stop_camera(&mut self) {
        if self.camera.take().is_some() {
            self.signal(&Signal::Camera(false));
            self.c.ui(|w| w.global::<CallUi>().set_local(Image::default()));
            self.show();
        }
    }

    async fn call(&mut self) {
        self.tone = crate::tones::calling();
        if self.video {
            self.start_camera();
        }
        let sdp = match self.connect().await {
            Ok(()) => match self.conn.as_mut().expect("connected").offer(false).await {
                Ok(sdp) => sdp,
                Err(_) => return self.finish("Couldn't start the call", None),
            },
            Err(e) => return self.finish(&e, None),
        };
        let t = realtime::now_ms() + self.c.state.lock().unwrap().server_offset_ms;
        let offer = Signal::Offer {
            sdp,
            commit: calls::commitment(&self.nonce),
            t,
            video: self.video,
        };
        let Some(data) = self.seal(&offer) else {
            return self.finish("Couldn't start the call", None);
        };
        let start = CallCommand::Start {
            chat_id: &self.chat.id,
            call_id: &self.id,
            data: &data,
        };
        if !self.c.send_call(start) {
            return self.finish("You're offline", None);
        }
        self.ring_at = Some(Instant::now() + Duration::from_millis(calls::RING_MS));
    }

    async fn accept(&mut self, video: bool) {
        if self.outgoing || self.phase != Phase::Incoming {
            return;
        }
        let Some((offer, _)) = self.offer.clone() else { return };
        self.tone = None;
        self.phase = Phase::Connecting;
        if !video {
            self.stop_camera();
        } else {
            self.start_camera();
        }
        self.show();
        let answer = match self.connect().await {
            Ok(()) => self.conn.as_mut().expect("connected").answer(&offer).await,
            Err(e) => Err(e),
        };
        let sdp = match answer {
            Ok(sdp) => sdp,
            Err(e) => {
                self.c.send_call(CallCommand::Decline { call_id: &self.id });
                let text = if e.starts_with("No microphone") {
                    e
                } else {
                    "Couldn't start the call".into()
                };
                return self.finish(&text, None);
            }
        };
        let Some(data) = self.seal(&Signal::Answer {
            sdp,
            nonce: self.nonce.clone(),
        }) else {
            return self.finish("Couldn't start the call", None);
        };
        if !self.c.send_call(CallCommand::Answer {
            call_id: &self.id,
            data: &data,
        }) {
            return self.finish("You're offline", None);
        }
        self.became_answered();
        self.signal(&Signal::Camera(self.camera.is_some()));
    }

    fn hang_up(&mut self) {
        if self.phase == Phase::Ended {
            return;
        }
        if self.phase == Phase::Incoming {
            self.c.send_call(CallCommand::Decline { call_id: &self.id });
            return self.finish("Declined", None);
        }
        self.c.send_call(CallCommand::Hangup { call_id: &self.id });
        if self.outgoing && !self.answered {
            self.finish("No answer", Some(CallOutcome::Missed));
        } else {
            self.finish("Call ended", Some(CallOutcome::Answered(0)));
        }
    }

    async fn input(&mut self, input: Input) {
        match input {
            Input::Accept(video) => self.accept(video).await,
            Input::Decline => {
                if self.phase == Phase::Incoming {
                    self.hang_up();
                }
            }
            Input::HangUp => self.hang_up(),
            Input::Gone => self.finish("Call ended", None),
            Input::ToggleMute => {
                self.muted = !self.muted;
                if let Some(conn) = &self.conn {
                    conn.set_muted(self.muted);
                }
                self.signal(&Signal::Mute(self.muted));
                self.show();
            }
            Input::ToggleCamera => {
                if self.camera.is_some() {
                    self.stop_camera();
                } else {
                    self.start_camera();
                }
            }
            Input::Pick(choice) => self.pick(choice),
            Input::Resume => {
                if self.phase != Phase::Incoming && self.phase != Phase::Ended {
                    self.c.send_call(CallCommand::Resume { call_id: &self.id });
                }
            }
            Input::Server(event) => self.server(event).await,
            Input::Local(p) => {
                if self.camera.is_some()
                    && let Some(buffer) = image_of(p)
                {
                    self.c.ui(move |w| w.global::<CallUi>().set_local(Image::from_rgba8(buffer)));
                }
            }
            Input::Remote(p) => {
                if let Some(buffer) = image_of(p) {
                    self.c.ui(move |w| w.global::<CallUi>().set_remote(Image::from_rgba8(buffer)));
                }
                if !self.has_remote {
                    self.has_remote = true;
                    self.show();
                }
            }
        }
    }

    async fn server(&mut self, event: CallEvent) {
        match event {
            CallEvent::Answered { data, .. } => {
                let Some(Signal::Answer { sdp, nonce }) = self.open(&data) else {
                    return;
                };
                if !self.outgoing || self.answered || self.conn.is_none() {
                    return;
                }
                self.peer_nonce = Some(nonce);
                self.became_answered();
                self.tone = None;
                self.phase = Phase::Connecting;
                self.show();
                if self.conn.as_mut().expect("connected").accept(&sdp).await.is_err() {
                    return self.hang_up();
                }
                self.signal(&Signal::Reveal { nonce: self.nonce.clone() });
                self.signal(&Signal::Camera(self.camera.is_some()));
                self.try_handshake();
            }
            CallEvent::Signal { data, .. } => {
                if let Some(signal) = self.open(&data) {
                    self.on_signal(signal).await;
                }
            }
            CallEvent::Ended { reason, .. } => self.server_ended(&reason),
            CallEvent::Error { error, code, .. } => {
                let outcome = (self.outgoing && (code == "busy" || code == "unavailable")).then_some(CallOutcome::Missed);
                let text = if error.is_empty() { "Call ended".to_owned() } else { error };
                self.finish(&text, outcome);
            }
            CallEvent::Incoming { .. } => {}
        }
    }

    async fn on_signal(&mut self, signal: Signal) {
        let Some(conn) = self.conn.as_mut() else { return };
        match signal {
            Signal::Ice(candidates) => {
                for c in candidates {
                    conn.add_candidate(c).await;
                }
            }
            Signal::Reveal { nonce } => {
                if !self.outgoing && self.peer_nonce.is_none() {
                    let Some((_, commit)) = &self.offer else { return };
                    let broken = calls::commitment(&nonce) != *commit;
                    self.peer_nonce = Some(nonce);
                    if broken {
                        self.handshake = Some(Handshake::Broken);
                        self.show();
                    } else {
                        self.try_handshake();
                    }
                }
            }
            Signal::Mute(on) => {
                self.peer_muted = on;
                self.show();
            }
            Signal::Camera(on) => {
                self.peer_camera = on;
                self.show();
            }
            Signal::Heard(ok) => {
                if let Some(Handshake::Ready { peer_heard, .. }) = &mut self.handshake {
                    *peer_heard = Some(ok);
                    self.show();
                }
            }
            Signal::Reoffer(sdp) => {
                if !self.outgoing {
                    // The caller tries again if this fails.
                    if let Ok(answer) = conn.answer(&sdp).await {
                        self.signal(&Signal::Reanswer(answer));
                    }
                }
            }
            Signal::Reanswer(sdp) => {
                if self.outgoing {
                    let _ = conn.accept(&sdp).await;
                }
            }
            Signal::Offer { .. } | Signal::Answer { .. } => {}
        }
    }

    fn server_ended(&mut self, reason: &str) {
        let out = self.outgoing;
        let so_far = if self.answered {
            CallOutcome::Answered(0)
        } else {
            CallOutcome::Missed
        };
        match reason {
            // This device answered: the event is for the callee's others.
            "answered_elsewhere" => {
                if self.phase == Phase::Incoming {
                    self.finish("Answered on another device", None);
                }
            }
            "declined" => self.finish("Declined", out.then_some(CallOutcome::Declined)),
            "cancelled" | "timeout" => {
                let text = if out { "No answer" } else { "Missed call" };
                self.finish(text, out.then_some(CallOutcome::Missed));
            }
            "disconnected" => self.finish("Connection lost", out.then_some(so_far)),
            _ => self.finish("Call ended", out.then_some(so_far)),
        }
    }

    fn became_answered(&mut self) {
        self.answered = true;
        self.ring_at = None;
        self.flush_candidates();
        self.keepalive_at = Some(Instant::now() + Duration::from_millis(calls::KEEPALIVE_MS));
    }

    async fn link(&mut self, link: Link) {
        match link {
            Link::Candidate(c) => {
                self.candidates.push(c);
                if self.answered && self.flush_at.is_none() {
                    self.flush_at = Some(Instant::now() + Duration::from_millis(calls::CANDIDATES_MS));
                }
            }
            Link::RemoteVideo(track) => {
                let tx = self.to_self.clone();
                rtc::watch(track, move |p| {
                    let _ = tx.send(Input::Remote(p));
                });
            }
            Link::State(state) => self.link_changed(state),
        }
    }

    fn flush_candidates(&mut self) {
        self.flush_at = None;
        if self.candidates.is_empty() || !self.answered {
            return;
        }
        let n = self.candidates.len().min(20);
        let batch: Vec<Candidate> = self.candidates.drain(..n).collect();
        self.signal(&Signal::Ice(batch));
        if !self.candidates.is_empty() {
            self.flush_at = Some(Instant::now() + Duration::from_millis(calls::CANDIDATES_MS));
        }
    }

    fn link_changed(&mut self, state: LinkState) {
        if self.phase == Phase::Ended || !self.answered {
            return;
        }
        if state == LinkState::Connected {
            self.restart_at = None;
            self.lost_at = None;
            self.phase = Phase::Active;
            self.connected_at.get_or_insert_with(Instant::now);
            self.try_handshake();
            self.show();
            return;
        }
        if state != LinkState::Disconnected && state != LinkState::Failed {
            return;
        }
        if self.phase == Phase::Active {
            self.phase = Phase::Reconnecting;
            self.show();
        }
        self.lost_at.get_or_insert(Instant::now() + Duration::from_millis(calls::LOST_MS));
        // The caller looks for new addresses (e.g. after the network changed).
        if self.outgoing && self.restart_at.is_none() {
            let wait = if state == LinkState::Failed { 0 } else { calls::RESTART_MS };
            self.restart_at = Some(Instant::now() + Duration::from_millis(wait));
        }
    }

    async fn restart_ice(&mut self) {
        if self.phase == Phase::Ended || self.phase == Phase::Active {
            return;
        }
        let Some(conn) = self.conn.as_mut() else { return };
        // Tried again on the next change of the connection.
        if let Ok(sdp) = conn.offer(true).await {
            self.signal(&Signal::Reoffer(sdp));
        }
    }

    fn phrases(&self) -> Option<(Phrase, Phrase)> {
        let (local, remote) = self.conn.as_ref()?.fingerprints();
        let (local, remote, peer_nonce) = (local?, remote?, self.peer_nonce.as_deref()?);
        let (caller_fp, callee_fp, caller_nonce, callee_nonce) = if self.outgoing {
            (&local, &remote, self.nonce.as_str(), peer_nonce)
        } else {
            (&remote, &local, peer_nonce, self.nonce.as_str())
        };
        Some(calls::handshake_phrases(&calls::HandshakeInput {
            call_id: &self.id,
            caller_fingerprint: caller_fp,
            callee_fingerprint: callee_fp,
            caller_nonce,
            callee_nonce,
        }))
    }

    fn their_phrase(&self) -> Option<Phrase> {
        let (caller, callee) = self.phrases()?;
        Some(if self.outgoing { callee } else { caller })
    }

    fn try_handshake(&mut self) {
        if self.handshake.is_some() {
            return;
        }
        let Some((caller, callee)) = self.phrases() else { return };
        let (mine, theirs) = if self.outgoing { (caller, callee) } else { (callee, caller) };
        self.handshake = Some(Handshake::Ready {
            mine,
            choices: calls::phrase_choices(theirs),
            heard: None,
            peer_heard: None,
        });
        self.show();
    }

    fn pick(&mut self, choice: Option<usize>) {
        let theirs = self.their_phrase();
        let Some(Handshake::Ready { choices, heard, .. }) = &mut self.handshake else {
            return;
        };
        if heard.is_some() {
            return;
        }
        let ok = choice.and_then(|i| choices.get(i)).is_some_and(|p| Some(*p) == theirs);
        *heard = Some(ok);
        self.signal(&Signal::Heard(ok));
        self.show();
    }

    /// Ends the call on this device; the caller writes it in the chat.
    fn finish(&mut self, end_text: &str, outcome: Option<CallOutcome>) {
        if self.phase == Phase::Ended {
            return;
        }
        self.phase = Phase::Ended;
        self.end_text = end_text.to_owned();
        self.tone = None;
        self.camera = None;
        if let Some(mut conn) = self.conn.take() {
            conn.close();
        }
        self.ring_at = None;
        self.keepalive_at = None;
        self.flush_at = None;
        self.restart_at = None;
        self.lost_at = None;
        self.notice_until = None;
        self.notice.clear();
        if let (true, Some(outcome)) = (self.outgoing, outcome) {
            let outcome = match outcome {
                CallOutcome::Answered(_) => CallOutcome::Answered(self.connected_at.map_or(0, |t| t.elapsed().as_millis() as i64)),
                other => other,
            };
            let entry = CallEntry {
                id: self.id.clone(),
                outcome,
                video: self.video,
            };
            let payload = Payload {
                text: entry_fallback(&entry),
                call: Some(entry),
                ..Default::default()
            };
            self.c.send_payload(self.acc.clone(), self.chat.clone(), payload, None);
        }
    }

    /// The call screen.
    fn show(&self) {
        let phase = self.phase;
        let status = match phase {
            Phase::Outgoing => "Calling…".to_owned(),
            Phase::Incoming => if self.video { "Incoming video call" } else { "Incoming call" }.to_owned(),
            Phase::Connecting => "Connecting…".to_owned(),
            Phase::Active => crate::view::format_duration(self.connected_at.map_or(0, |t| t.elapsed().as_millis() as i64)),
            Phase::Reconnecting => "Reconnecting…".to_owned(),
            Phase::Ended => self.end_text.clone(),
        };
        let peer = self.chat.username.clone();
        let initial = crate::view::initial_of(&peer);
        let avatar_id = self.chat.avatar_id.clone().unwrap_or_default();
        let (video, muted, peer_muted, camera) = (self.video, self.muted, self.peer_muted, self.camera.is_some());
        let peer_camera = self.peer_camera && self.has_remote && phase != Phase::Ended;
        let notice = self.notice.clone();
        let (handshake, mine, choices, heard, peer_heard) = match &self.handshake {
            None => ("", PhraseItem::default(), Vec::new(), "", ""),
            Some(Handshake::Broken) => ("broken", PhraseItem::default(), Vec::new(), "", ""),
            Some(Handshake::Ready {
                mine,
                choices,
                heard,
                peer_heard,
            }) => {
                let verdict = |v: &Option<bool>| match v {
                    None => "",
                    Some(true) => "right",
                    Some(false) => "wrong",
                };
                let mine = PhraseItem {
                    emoji: emoji_pair(*mine).into(),
                    text: calls::phrase_text(*mine).into(),
                };
                let choices = choices.iter().map(|p| (emoji_pair(*p), calls::phrase_text(*p))).collect();
                ("ready", mine, choices, verdict(heard), verdict(peer_heard))
            }
        };
        self.c.ui(move |w| {
            let g = w.global::<CallUi>();
            g.set_phase(phase.name().into());
            g.set_status(status.into());
            g.set_peer(peer.into());
            g.set_video(video);
            g.set_muted(muted);
            g.set_peer_muted(peer_muted);
            g.set_camera(camera);
            g.set_peer_camera(peer_camera);
            g.set_notice(notice.into());
            g.set_handshake(handshake.into());
            g.set_mine(mine);
            g.set_initial(initial.into());
            g.set_avatar_id(avatar_id.into());
            let items: Vec<PhraseItem> = choices
                .into_iter()
                .map(|(emoji, text)| PhraseItem {
                    emoji: emoji.into(),
                    text: text.into(),
                })
                .collect();
            g.set_choices(ModelRc::new(VecModel::from(items)));
            g.set_heard(heard.into());
            g.set_peer_heard(peer_heard.into());
            if phase == Phase::Ended {
                g.set_remote(Image::default());
                g.set_local(Image::default());
            }
        });
    }
}

/// A sentence's two emoji without the space between them: the emoji font's
/// space is as wide as an emoji, the screen spaces them with letter-spacing.
fn emoji_pair(p: Phrase) -> String {
    calls::phrase_emoji(p).replace(' ', "")
}

/// The entry's text for clients that do not know call entries.
fn entry_fallback(entry: &CallEntry) -> String {
    let (icon, kind) = if entry.video { ("🎥", "video call") } else { ("📞", "call") };
    match entry.outcome {
        CallOutcome::Answered(ms) => {
            let what = if entry.video { "Video call" } else { "Call" };
            format!("{icon} {what}, {}", crate::view::format_duration(ms))
        }
        CallOutcome::Declined => format!("{icon} Declined {kind}"),
        CallOutcome::Missed => format!("{icon} Missed {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_read_as_the_apps_write_them() {
        let entry = |outcome, video| CallEntry {
            id: "x".into(),
            outcome,
            video,
        };
        assert_eq!(entry_fallback(&entry(CallOutcome::Answered(65_000), false)), "📞 Call, 1:05");
        assert_eq!(entry_fallback(&entry(CallOutcome::Missed, true)), "🎥 Missed video call");
        assert_eq!(entry_fallback(&entry(CallOutcome::Declined, false)), "📞 Declined call");
    }
}
