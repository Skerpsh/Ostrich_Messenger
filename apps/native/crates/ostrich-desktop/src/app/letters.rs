//! Sealed letters: a message whose payload is time-locked to a drand round
//! (ostrich-core sealed.rs). Received ones open by themselves when the
//! round comes, with its signature passed on by the server (checked against
//! drand's key); what they held is kept on this device. Sending seals the
//! next message until a chosen time, as a surprise or not.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use ostrich_core::payload::{self, Payload, SealedLetter};
use ostrich_core::sealed;
use slint::ComponentHandle;
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

use super::Controller;
use crate::{Talk, view};

/// When the next message opens, and whether the server keeps it from the
/// others until then.
#[derive(Clone, Copy)]
pub(super) struct Seal {
    pub at: SystemTime,
    pub surprise: bool,
}

const RETRY: Duration = Duration::from_secs(30);

fn key(user: &str) -> String {
    format!("letters-{user}")
}

/// "2027-01-31 18:00" in this computer's time zone.
fn parse_local(text: &str) -> Option<SystemTime> {
    let format = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]");
    let local = PrimitiveDateTime::parse(text.trim(), &format).ok()?;
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    Some(local.assume_offset(offset).into())
}

fn format_local(t: SystemTime) -> String {
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let t = OffsetDateTime::from(t).to_offset(offset);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

/// The text older apps show instead, as the apps write it.
fn fallback(opens: SystemTime) -> String {
    let format = time::macros::format_description!("[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT");
    let when = OffsetDateTime::from(opens).format(&format).unwrap_or_default();
    format!("🔒 {}: it opens on {when}", sealed::SEALED_FALLBACK)
}

impl Controller {
    pub(super) fn wire_letters(&self, w: &crate::AppWindow) {
        let c = self.clone();
        w.global::<Talk>().on_start_seal(move || {
            let tomorrow = format_local(SystemTime::now() + Duration::from_secs(24 * 3600));
            c.ui(move |w| {
                let t = w.global::<Talk>();
                t.set_seal_at(tomorrow.into());
                t.set_surprise(false);
                t.set_sealing(true);
            });
        });
    }

    /// The seal the composer asks for, checked; `Err` says what is wrong.
    pub(super) fn seal_asked(&self) -> Result<Option<Seal>, String> {
        let Some(w) = self.window.upgrade() else { return Ok(None) };
        let t = w.global::<Talk>();
        if !t.get_sealing() {
            return Ok(None);
        }
        let Some(at) = parse_local(&t.get_seal_at()) else {
            return Err("Write when it opens as 2027-01-31 18:00".into());
        };
        let now = SystemTime::now();
        if at < now + Duration::from_secs(60) {
            return Err("A letter opens a minute from now at the earliest".into());
        }
        if at > now + Duration::from_secs(u64::from(sealed::MAX_SEAL_YEARS) * 365 * 24 * 3600) {
            return Err(format!("A letter can be sealed for {} years at most", sealed::MAX_SEAL_YEARS));
        }
        Ok(Some(Seal {
            at,
            surprise: t.get_surprise(),
        }))
    }

    /// The payload sent for a sealed one, and when the server delivers it
    /// (a surprise: only then).
    pub(super) fn seal_payload(inner: &Payload, seal: Seal) -> Result<(Payload, Option<String>), String> {
        let round = sealed::round_at(seal.at);
        let r#box = sealed::seal_letter(&payload::encode_payload(inner), round).map_err(|e| e.to_string())?;
        let opens = sealed::opening_time(round);
        let deliver_at = seal.surprise.then(|| {
            OffsetDateTime::from(opens)
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        });
        Ok((
            Payload {
                text: fallback(opens),
                sealed: Some(SealedLetter {
                    round,
                    r#box,
                    surprise: seal.surprise,
                }),
                ..Default::default()
            },
            deliver_at,
        ))
    }

    pub(super) fn load_letters(&self, user: &str) {
        let saved: HashMap<String, String> = self
            .store
            .read(&key(user))
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        self.state.lock().unwrap().letters = saved
            .iter()
            .map(|(id, inner)| (id.clone(), payload::decode_payload(inner)))
            .collect();
        self.state.lock().unwrap().opened_raw = saved;
    }

    /// Opens the open chat's letters whose time has come, and waits for the
    /// next one.
    pub(super) fn open_letters(&self) {
        let now = SystemTime::now();
        let (due, next) = {
            let mut s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            let mut due: Vec<(String, SealedLetter)> = Vec::new();
            let mut next: Option<SystemTime> = None;
            for m in &s.messages {
                if s.letters.contains_key(&m.id) || s.letters_asked.contains(&m.id) {
                    continue;
                }
                let Some(letter) = view::payload_of(&me, chat, m).and_then(|p| p.sealed) else {
                    continue;
                };
                let opens = sealed::opening_time(letter.round);
                if opens <= now {
                    due.push((m.id.clone(), letter));
                } else {
                    next = Some(next.map_or(opens, |n| n.min(opens)));
                }
            }
            for (id, _) in &due {
                s.letters_asked.insert(id.clone());
            }
            s.letters_generation += 1;
            (due, next.map(|n| (n, s.letters_generation)))
        };
        let Some(acc) = self.client() else { return };
        for (id, letter) in due {
            let c = self.clone();
            let acc = acc.clone();
            self.rt.spawn(async move {
                let opened = match acc.client.drand_signature(letter.round).await {
                    Ok(signature) => sealed::open_letter(&letter.r#box, letter.round, &signature).map_err(|e| e.to_string()),
                    Err(e) => Err(super::error_text(&e)),
                };
                match opened {
                    Ok(inner) => c.letter_opened(&acc.user_id, id, inner),
                    // Not published yet, or the server could not get it: asked
                    // again in a while.
                    Err(_) => {
                        tokio::time::sleep(RETRY).await;
                        c.state.lock().unwrap().letters_asked.remove(&id);
                        c.open_letters();
                    }
                }
            });
        }
        if let Some((at, generation)) = next {
            let c = self.clone();
            let wait = at.duration_since(now).unwrap_or_default() + Duration::from_millis(500);
            self.rt.spawn(async move {
                tokio::time::sleep(wait).await;
                if c.state.lock().unwrap().letters_generation == generation {
                    c.open_letters();
                }
            });
        }
    }

    fn letter_opened(&self, user: &str, id: String, inner: String) {
        let data = {
            let mut s = self.state.lock().unwrap();
            s.letters.insert(id.clone(), payload::decode_payload(&inner));
            s.opened_raw.insert(id, inner);
            serde_json::to_vec(&s.opened_raw).unwrap_or_default()
        };
        let _ = self.store.write(&key(user), &data);
        self.render_messages(false);
        let c = self.clone();
        self.rt.spawn(async move { c.reload_chats().await });
    }

    pub(super) fn forget_letters(&self, user: &str) {
        let _ = self.store.remove(&key(user));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_times_read_back() {
        let at = parse_local("2027-01-31 18:00").unwrap();
        assert_eq!(format_local(at), "2027-01-31 18:00");
        assert!(parse_local("tomorrow").is_none());
        let opens = sealed::opening_time(sealed::round_at(at));
        assert!(
            fallback(opens).starts_with("🔒 A sealed letter: it opens on Sun, 31 Jan 2027"),
            "{}",
            fallback(opens)
        );
    }
}
