//! A call's connection (WebRTC, through Google's libwebrtc), the same as
//! the apps' (mobile-web features/calls/call-connection.ts): the devices
//! talk directly, or through the TURN server when they cannot; either way
//! the audio and video are encrypted between them (DTLS-SRTP) with
//! certificates whose fingerprints the encrypted offer and answer carry.
//! Every call has a video line from the start, so a camera turned on or off
//! later only changes what it sends (no new offer).
//!
//! The microphone and the speakers are the system's (libwebrtc's audio
//! device module, with its echo cancelling, noise suppression and gain
//! control); the camera's frames come from `camera.rs`.

use std::sync::OnceLock;

use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::{AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState, TrackEvent};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{
    ContinualGatheringPolicy, IceServer as RtcIceServer, IceTransportsType, PeerConnectionFactory, RtcConfiguration,
};
use libwebrtc::prelude::*;
use libwebrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_track::RtcVideoTrack;
use ostrich_core::calls::{self, Candidate, IceServer};
use tokio::sync::mpsc::UnboundedSender;

/// What the connection tells the call.
pub enum Link {
    /// A network address of this device, for the other side.
    Candidate(Candidate),
    State(LinkState),
    /// The other side's video (shown only while it says its camera is on).
    RemoteVideo(RtcVideoTrack),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Connected,
    Disconnected,
    Failed,
    Closed,
}

/// One factory for the app: its threads and the audio device module.
fn factory() -> &'static PeerConnectionFactory {
    static FACTORY: OnceLock<PeerConnectionFactory> = OnceLock::new();
    FACTORY.get_or_init(PeerConnectionFactory::default)
}

/// A call's audio as the call screen shows it under the name.
#[derive(Debug, Default, Clone)]
pub struct Quality {
    /// "direct", or "relay" through the TURN server.
    pub route: Option<&'static str>,
    pub protocol: Option<&'static str>,
    /// There and back, in ms.
    pub round_trip: Option<u32>,
    /// How long received audio waits before it plays, in ms.
    pub buffer: Option<u32>,
    /// Loudness, 0 to 1.
    pub mic_level: Option<f64>,
    pub peer_level: Option<f64>,
}

impl Quality {
    /// What it says under the meters: "Direct · UDP · ping 12 ms · buffer 60 ms".
    pub fn route_text(&self) -> String {
        let parts = [
            self.route.map(|r| {
                if r == "relay" {
                    "Through the Ostrich server".to_owned()
                } else {
                    "Direct".to_owned()
                }
            }),
            self.protocol.map(str::to_uppercase),
            self.round_trip.map(|t| format!("ping {t} ms")),
            self.buffer.map(|b| format!("buffer {b} ms")),
        ];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// How many of a meter's five bars a loudness lights: from -60 dB
/// (silence) to -10 dB (loud speech), as the apps' Meter.
pub fn bars(level: f64) -> i32 {
    let db = 20.0 * level.max(1e-6).log10();
    (((db + 60.0) / 50.0).clamp(0.0, 1.0) * 5.0).round() as i32
}

pub struct Connection {
    pc: PeerConnection,
    mic: RtcAudioTrack,
    camera: NativeVideoSource,
    camera_track: RtcVideoTrack,
    /// The video line is there (the callee: the caller's app has one).
    video: bool,
    /// The other side's addresses that came before its description.
    early: Vec<Candidate>,
    closed: bool,
}

impl Connection {
    /// Opens the microphone and the speakers; an error to show if there is
    /// no microphone.
    pub fn open(servers: &[IceServer], events: UnboundedSender<Link>) -> Result<Connection, String> {
        let f = factory();
        if !f.acquire_platform_adm() {
            return Err("Couldn't open the microphone and speakers".into());
        }
        if f.recording_devices() <= 0 {
            f.release_platform_adm();
            return Err("No microphone found".into());
        }
        f.set_adm_recording_enabled(true);
        f.set_adm_playout_enabled(true);

        let mut config = RtcConfiguration::default();
        config.ice_servers = servers
            .iter()
            .map(|s| RtcIceServer {
                urls: s.urls.clone(),
                username: s.username.clone().unwrap_or_default(),
                password: s.credential.clone().unwrap_or_default(),
            })
            .collect();
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherContinually;
        config.ice_transport_type = IceTransportsType::All;
        let pc = match f.create_peer_connection(config) {
            Ok(pc) => pc,
            Err(_) => {
                f.release_platform_adm();
                return Err("Couldn't start the call".into());
            }
        };

        let mic = f.create_device_audio_track("microphone");
        if pc.add_track(MediaStreamTrack::Audio(mic.clone()), &["call"]).is_err() {
            pc.close();
            f.release_platform_adm();
            return Err("Couldn't start the call".into());
        }
        let camera = NativeVideoSource::new(VideoResolution { width: 1280, height: 720 }, false);
        let camera_track = f.create_video_track("camera", camera.clone());

        let tx = events.clone();
        pc.on_ice_candidate(Some(Box::new(move |c: IceCandidate| {
            let _ = tx.send(Link::Candidate(Candidate {
                candidate: c.candidate(),
                sdp_mid: Some(c.sdp_mid()),
                sdp_mline_index: Some(i64::from(c.sdp_mline_index())),
            }));
        })));
        let tx = events.clone();
        pc.on_track(Some(Box::new(move |e: TrackEvent| {
            if let MediaStreamTrack::Video(track) = e.track {
                let _ = tx.send(Link::RemoteVideo(track));
            }
        })));
        pc.on_connection_state_change(Some(Box::new(move |s| {
            let state = match s {
                PeerConnectionState::New | PeerConnectionState::Connecting => LinkState::Connecting,
                PeerConnectionState::Connected => LinkState::Connected,
                PeerConnectionState::Disconnected => LinkState::Disconnected,
                PeerConnectionState::Failed => LinkState::Failed,
                PeerConnectionState::Closed => LinkState::Closed,
            };
            let _ = events.send(Link::State(state));
        })));

        Ok(Connection {
            pc,
            mic,
            camera,
            camera_track,
            video: false,
            early: Vec::new(),
            closed: false,
        })
    }

    /// Where the camera's frames go (nothing is sent while none come).
    pub fn camera(&self) -> NativeVideoSource {
        self.camera.clone()
    }

    /// The caller: a new offer (again with new addresses after a network
    /// change: `ice_restart`), set as this side's description.
    pub async fn offer(&mut self, ice_restart: bool) -> Result<String, String> {
        if !self.video {
            let init = RtpTransceiverInit {
                direction: RtpTransceiverDirection::SendRecv,
                stream_ids: vec!["call".into()],
                send_encodings: Vec::new(),
            };
            self.pc
                .add_transceiver(MediaStreamTrack::Video(self.camera_track.clone()), init)
                .map_err(|e| e.to_string())?;
            self.video = true;
        }
        let options = OfferOptions {
            ice_restart,
            offer_to_receive_audio: None,
            offer_to_receive_video: None,
        };
        let offer = self.pc.create_offer(options).await.map_err(|e| e.to_string())?;
        let sdp = offer.to_string();
        self.pc.set_local_description(offer).await.map_err(|e| e.to_string())?;
        Ok(sdp)
    }

    /// The callee: the answer to the caller's offer.
    pub async fn answer(&mut self, offer: &str) -> Result<String, String> {
        self.set_remote(offer, SdpType::Offer).await?;
        // The caller's video line, to send this side's camera on too (none:
        // an older app without video). The track takes that line.
        if !self.video && offer.contains("\nm=video") {
            self.pc
                .add_track(MediaStreamTrack::Video(self.camera_track.clone()), &["call"])
                .map_err(|e| e.to_string())?;
            self.video = true;
        }
        let answer = self.pc.create_answer(AnswerOptions::default()).await.map_err(|e| e.to_string())?;
        let sdp = answer.to_string();
        self.pc.set_local_description(answer).await.map_err(|e| e.to_string())?;
        Ok(sdp)
    }

    /// The caller: the callee's answer.
    pub async fn accept(&mut self, answer: &str) -> Result<(), String> {
        self.set_remote(answer, SdpType::Answer).await
    }

    async fn set_remote(&mut self, sdp: &str, kind: SdpType) -> Result<(), String> {
        let description = SessionDescription::parse(sdp, kind).map_err(|e| e.to_string())?;
        self.pc.set_remote_description(description).await.map_err(|e| e.to_string())?;
        for c in std::mem::take(&mut self.early) {
            self.add_candidate(c).await;
        }
        Ok(())
    }

    pub async fn add_candidate(&mut self, c: Candidate) {
        if self.pc.current_remote_description().is_none() {
            self.early.push(c);
            return;
        }
        let mid = c.sdp_mid.unwrap_or_default();
        let index = c.sdp_mline_index.and_then(|i| i32::try_from(i).ok()).unwrap_or(0);
        // One bad address must not end the call.
        if let Ok(candidate) = IceCandidate::parse(&mid, index, &c.candidate) {
            let _ = self.pc.add_ice_candidate(candidate).await;
        }
    }

    /// The certificate fingerprints of this side and of the other, from the
    /// descriptions in use (the handshake).
    pub fn fingerprints(&self) -> (Option<String>, Option<String>) {
        let of = |d: Option<SessionDescription>| d.and_then(|d| calls::fingerprint_of(&d.to_string()));
        (of(self.pc.current_local_description()), of(self.pc.current_remote_description()))
    }

    /// How loud each side is and how the audio goes, read from the
    /// connection's statistics as the apps do (call-connection.ts stats()).
    pub async fn quality(&self) -> Quality {
        let mut q = Quality::default();
        let Ok(report) = self.pc.get_stats().await else { return q };
        let finite = |v: f64| v.is_finite().then_some(v);
        let mut selected = None;
        let mut round_trip = None;
        for stat in &report {
            if let libwebrtc::stats::RtcStats::Transport(t) = stat
                && !t.transport.selected_candidate_pair_id.is_empty()
            {
                selected = Some(t.transport.selected_candidate_pair_id.clone());
            }
        }
        let mut pair = None;
        for stat in &report {
            match stat {
                libwebrtc::stats::RtcStats::CandidatePair(p) if Some(&p.rtc.id) == selected.as_ref() => pair = Some(p),
                libwebrtc::stats::RtcStats::InboundRtp(r) if r.stream.kind == "audio" => {
                    let emitted = r.inbound.jitter_buffer_emitted_count;
                    if emitted > 0 {
                        q.buffer = Some((r.inbound.jitter_buffer_delay / emitted as f64 * 1000.0).round() as u32);
                    }
                    q.peer_level = finite(r.inbound.audio_level);
                }
                libwebrtc::stats::RtcStats::MediaSource(m) if m.source.kind == "audio" => {
                    q.mic_level = q.mic_level.or(finite(m.audio.audio_level));
                }
                libwebrtc::stats::RtcStats::RemoteInboundRtp(r) => {
                    round_trip = round_trip.or(finite(r.remote_inbound.round_trip_time).filter(|t| *t > 0.0));
                }
                _ => {}
            }
        }
        if let Some(pair) = pair {
            let candidate = |id: &str| {
                report.iter().find_map(|s| match s {
                    libwebrtc::stats::RtcStats::LocalCandidate(c) if c.rtc.id == id => Some(&c.local_candidate),
                    libwebrtc::stats::RtcStats::RemoteCandidate(c) if c.rtc.id == id => Some(&c.remote_candidate),
                    _ => None,
                })
            };
            let local = candidate(&pair.candidate_pair.local_candidate_id);
            let remote = candidate(&pair.candidate_pair.remote_candidate_id);
            let relay = |c: Option<&libwebrtc::stats::dictionaries::IceCandidateStats>| {
                c.is_some_and(|c| c.candidate_type == Some(libwebrtc::stats::IceCandidateType::Relay))
            };
            let relayed = relay(local) || relay(remote);
            let protocol = if relayed && relay(local) {
                local.and_then(|c| c.relay_protocol).map(|p| match p {
                    libwebrtc::stats::IceServerTransportProtocol::Udp => "udp",
                    libwebrtc::stats::IceServerTransportProtocol::Tcp => "tcp",
                    libwebrtc::stats::IceServerTransportProtocol::Tls => "tls",
                })
            } else {
                local.map(|c| {
                    if c.protocol == "tcp" {
                        "tcp"
                    } else if c.protocol == "udp" {
                        "udp"
                    } else {
                        ""
                    }
                })
            };
            q.route = Some(if relayed { "relay" } else { "direct" });
            q.protocol = protocol.filter(|p| *p == "udp" || *p == "tcp");
            round_trip = finite(pair.candidate_pair.current_round_trip_time)
                .filter(|t| *t > 0.0)
                .or(round_trip);
        }
        q.round_trip = round_trip.map(|t| (t * 1000.0).round() as u32);
        q
    }

    pub fn set_muted(&self, muted: bool) {
        self.mic.set_enabled(!muted);
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.pc.close();
        factory().release_platform_adm();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

/// The other side's video, as pictures for the screen, until the call
/// ends; `show` gets each (or as many as the screen keeps up with).
pub fn watch(track: RtcVideoTrack, show: impl Fn(crate::camera::Picture) + Send + 'static) {
    use futures_util::StreamExt;
    use libwebrtc::video_stream::native::NativeVideoStream;
    tokio::spawn(async move {
        let mut stream = NativeVideoStream::new(track);
        while let Some(frame) = stream.next().await {
            show(picture(&frame));
        }
    });
}

fn picture(frame: &libwebrtc::video_frame::BoxVideoFrame) -> crate::camera::Picture {
    use libwebrtc::video_frame::{VideoFormatType, VideoRotation};
    let b = &frame.buffer;
    let (w, h) = (b.width(), b.height());
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    // libyuv's "ABGR" is RGBA in memory.
    b.to_argb(VideoFormatType::ABGR, &mut rgba, w * 4, w as i32, h as i32);
    match frame.rotation {
        VideoRotation::VideoRotation0 => (w, h, rgba),
        VideoRotation::VideoRotation90 => (h, w, rotate(&rgba, w, h, 1)),
        VideoRotation::VideoRotation180 => (w, h, rotate(&rgba, w, h, 2)),
        VideoRotation::VideoRotation270 => (h, w, rotate(&rgba, w, h, 3)),
    }
}

/// Turned clockwise by `quarters` quarter turns.
fn rotate(rgba: &[u8], w: u32, h: u32, quarters: u8) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny, nw) = match quarters {
                1 => (h - 1 - y, x, h),
                2 => (w - 1 - x, h - 1 - y, w),
                _ => (y, w - 1 - x, h),
            };
            let (from, to) = ((y * w + x) * 4, (ny * nw + nx) * 4);
            out[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn quarter_turns() {
        // 2×1: A B → turned once, 1×2: A over B.
        let px = [1, 1, 1, 1, 2, 2, 2, 2];
        assert_eq!(super::rotate(&px, 2, 1, 1), px);
        assert_eq!(super::rotate(&px, 2, 1, 2), [2, 2, 2, 2, 1, 1, 1, 1]);
        assert_eq!(super::rotate(&px, 2, 1, 3), [2, 2, 2, 2, 1, 1, 1, 1]);
    }
}
