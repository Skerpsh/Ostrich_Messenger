//! Voice messages in the window: recording one and sending it, playing the
//! ones in the chat.

use ostrich_core::payload::{Attachment, Payload};
use slint::{ComponentHandle, Weak};

use super::{Controller, error_text};
use crate::voice::{Player, Playing, Recorder};
use crate::{AppWindow, Files};

/// The player, reporting to the window.
pub(super) fn player(window: Weak<AppWindow>) -> Player {
    Player::new(move |now: Playing| {
        let _ = window.upgrade_in_event_loop(move |w| {
            let f = w.global::<Files>();
            f.set_playing(now.id.into());
            f.set_paused(now.paused);
            f.set_play_ms(i32::try_from(now.position_ms).unwrap_or(i32::MAX));
            if !now.error.is_empty() {
                w.set_status(now.error.into());
            }
        });
    })
}

/// "0:07".
fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

impl Controller {
    pub(super) fn wire_voice(&self, w: &AppWindow) {
        let f = w.global::<Files>();
        let c = self.clone();
        f.on_play(move |message, file| c.play_voice(message.to_string(), file.to_string()));
        let c = self.clone();
        f.on_record(move || c.start_recording());
        let c = self.clone();
        f.on_stop_record(move |send| c.stop_recording(send));
    }

    /// Stops playing and throws away a recording (locking, another chat).
    pub(super) fn stop_audio(&self) {
        self.player.stop();
        if let Some(r) = self.state.lock().unwrap().recorder.take() {
            r.cancel();
        }
        self.ui(|w| w.global::<Files>().set_recording(false));
    }

    fn play_voice(&self, message_id: String, file_id: String) {
        let Some(w) = self.window.upgrade() else { return };
        if w.global::<Files>().get_playing() == file_id.as_str() {
            return self.player.toggle();
        }
        let Some(a) = self.attachment_of(&message_id, &file_id) else {
            return;
        };
        let Some(acc) = self.client() else { return };
        let player = self.player.clone();
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.download_attachment(&a.id, &a.key, &a.hash).await {
                Ok(bytes) => player.play(a.id, bytes, a.mime),
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.set_status(t.into()));
                }
            }
        });
    }

    fn start_recording(&self) {
        {
            let s = self.state.lock().unwrap();
            if s.open.is_none() || s.recorder.is_some() || s.uploading {
                return;
            }
        }
        self.player.stop();
        let window = self.window.clone();
        let c = self.clone();
        self.ui(|w| {
            let f = w.global::<Files>();
            f.set_recording(true);
            f.set_record_time("0:00".into());
            f.set_record_level(0.0);
        });
        // Opening the microphone can take a moment.
        self.rt.spawn_blocking(move || {
            let started = Recorder::start(move |ms, level| {
                let _ = window.upgrade_in_event_loop(move |w| {
                    let f = w.global::<Files>();
                    f.set_record_time(clock(ms).into());
                    f.set_record_level(level);
                });
            });
            match started {
                Ok(r) => {
                    let mut s = c.state.lock().unwrap();
                    if s.open.is_some() && s.recorder.is_none() {
                        s.recorder = Some(r);
                    } else {
                        r.cancel();
                    }
                }
                Err(e) => c.ui(move |w| {
                    w.global::<Files>().set_recording(false);
                    w.set_status(e.into());
                }),
            }
        });
    }

    /// Ends the recording: sends it, or throws it away.
    fn stop_recording(&self, send: bool) {
        let recorder = self.state.lock().unwrap().recorder.take();
        self.ui(|w| w.global::<Files>().set_recording(false));
        let Some(recorder) = recorder else { return };
        if !send {
            return recorder.cancel();
        }
        let (Some(acc), Some(chat)) = (self.client(), self.state.lock().unwrap().open_chat().cloned()) else {
            return recorder.cancel();
        };
        let c = self.clone();
        self.rt.spawn(async move {
            let recording = match tokio::task::spawn_blocking(move || recorder.finish()).await {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => return c.ui(move |w| w.set_status(e.into())),
                Err(_) => return,
            };
            c.ui(|w| w.global::<Files>().set_progress("Encrypting and sending the voice message…".into()));
            let up = acc.client.upload_attachment(&recording.m4a).await;
            c.ui(|w| w.global::<Files>().set_progress("".into()));
            let up = match up {
                Ok(up) => up,
                Err(e) => {
                    let t = error_text(&e);
                    return c.ui(move |w| w.set_status(t.into()));
                }
            };
            let stamp = time::OffsetDateTime::now_utc();
            let name = format!(
                "voice-{:04}{:02}{:02}{:02}{:02}{:02}.m4a",
                stamp.year(),
                u8::from(stamp.month()),
                stamp.day(),
                stamp.hour(),
                stamp.minute(),
                stamp.second()
            );
            let attachment = Attachment {
                id: up.id,
                key: up.key,
                hash: up.hash,
                name,
                mime: "audio/mp4".into(),
                size: recording.m4a.len() as i64,
                duration: Some(recording.duration_ms),
                waveform: recording.waveform,
                ..Default::default()
            };
            c.send_payload(
                acc,
                chat,
                Payload {
                    attachments: vec![attachment],
                    ..Default::default()
                },
                None,
            );
        });
    }
}
