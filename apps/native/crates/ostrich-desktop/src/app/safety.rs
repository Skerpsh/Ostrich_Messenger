//! Safety codes (features/chat/safety-code.tsx): of the open direct chat or
//! of a group's member, as digits or a QR code, and checked against the
//! other's QR code read with the camera.

use ostrich_core::crypto;
use slint::{ComponentHandle as _, Image, ModelRc, SharedString, VecModel};

use super::Controller;
use crate::{AppWindow, Groups, Safety};

/// What the QR code of a safety code says (api/links.ts).
const QR_PREFIX: &str = "ostrich-safety:";

/// The code's groups of digits, or `None` without the other's key.
fn code_groups(own_private: &[u8; 32], public_key: &str, signing_key: &str) -> Option<Vec<String>> {
    if public_key.is_empty() {
        return None;
    }
    let own_public = crypto::public_key_of(own_private);
    if signing_key.is_empty() {
        crypto::safety_code(&own_public, public_key)
    } else {
        crypto::safety_code_v2(&own_public, &crypto::signing_key_of(own_private), public_key, signing_key)
    }
    .ok()
}

/// Whose code is shown.
struct Shown {
    member: String,
    user_id: String,
    username: String,
    public_key: String,
    signing_key: String,
    code: Vec<String>,
}

impl Controller {
    pub(super) fn wire_safety(&self, w: &AppWindow) {
        let s = w.global::<Safety>();
        let c = self.clone();
        s.on_scan(move || c.start_safety_scan());
        let c = self.clone();
        s.on_stop_scan(move || c.stop_safety_scan());
        let c = self.clone();
        s.on_accept(move || c.accept_safety());
        let c = self.clone();
        w.global::<Groups>().on_member_safety(move |id| c.show_safety(Some(id.to_string())));
    }

    /// The person behind the code: the open direct chat's, or a member's.
    fn safety_of(&self, member: Option<&str>) -> Option<Shown> {
        let s = self.state.lock().unwrap();
        let (me, chat) = (s.me()?, s.open_chat()?);
        let (member_id, user_id, username, public_key, signing_key) = match member {
            Some(id) => {
                let m = s.signed.get(&chat.id)?.listed.iter().find(|m| m.user.id == id)?;
                let u = &m.user;
                (
                    id.to_owned(),
                    u.id.clone(),
                    u.username.clone(),
                    u.public_key.clone(),
                    u.signing_key.clone(),
                )
            }
            None if chat.kind == "direct" => (
                String::new(),
                chat.user_id.clone(),
                chat.username.clone(),
                chat.public_key.clone(),
                chat.signing_key.clone(),
            ),
            None => return None,
        };
        let code = code_groups(me.private_key, &public_key, &signing_key)?;
        Some(Shown {
            member: member_id,
            user_id,
            username,
            public_key,
            signing_key,
            code,
        })
    }

    /// Opens the code; a member's is kept if it is the first seen, as the
    /// apps do.
    pub(super) fn show_safety(&self, member: Option<String>) {
        let Some(shown) = self.safety_of(member.as_deref()) else {
            return;
        };
        let changed = {
            let mut s = self.state.lock().unwrap();
            let changed = s.known.changed(&shown.user_id, &shown.public_key, &shown.signing_key);
            let added = member.is_some() && s.known.remember(&shown.user_id, &shown.public_key, &shown.signing_key);
            drop(s);
            if added {
                self.save_known();
            }
            changed
        };
        let lines: Vec<SharedString> = shown.code.chunks(4).map(|row| row.join("  ").into()).collect();
        let qr = super::devices::qr_image(&format!("{QR_PREFIX}{}", shown.code.concat()));
        self.stop_safety_scan();
        self.ui(move |w| {
            let s = w.global::<Safety>();
            s.set_member(shown.member.into());
            s.set_peer(shown.username.into());
            s.set_lines(ModelRc::new(VecModel::from(lines)));
            s.set_qr(qr.map(Image::from_rgba8).unwrap_or_default());
            s.set_qr_shown(false);
            s.set_changed(changed);
            s.set_scanned("".into());
            s.set_notice("".into());
            w.global::<Groups>().set_overlay("safety".into());
        });
    }

    /// The codes were compared: the other's current keys are the ones.
    fn accept_safety(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let member = w.global::<Safety>().get_member().to_string();
        let member = (!member.is_empty()).then_some(member);
        let Some(shown) = self.safety_of(member.as_deref()) else {
            return;
        };
        self.state
            .lock()
            .unwrap()
            .known
            .accept(&shown.user_id, &shown.public_key, &shown.signing_key);
        self.save_known();
        self.stop_safety_scan();
        w.global::<Groups>().set_overlay(if member.is_some() { "group" } else { "" }.into());
        self.render_header();
    }

    /// Reads the other's code with the camera, its picture shown meanwhile;
    /// stops once a code is read, or when the code closes.
    fn start_safety_scan(&self) {
        let round = {
            let mut s = self.state.lock().unwrap();
            if s.scanner.is_some() {
                return;
            }
            s.scan_round += 1;
            s.scan_round
        };
        self.ui(|w| {
            let s = w.global::<Safety>();
            s.set_notice("".into());
            s.set_scanned("".into());
            s.set_camera(Image::default());
            s.set_scanning(true);
        });
        let c = self.clone();
        self.rt.spawn_blocking(move || {
            let (shown, found) = (c.clone(), c.clone());
            let started = crate::camera::Capture::scan(
                move |picture| {
                    let Some(buffer) = super::calls::image_of(picture) else { return };
                    let c = shown.clone();
                    shown.ui(move |w| {
                        if w.global::<Groups>().get_overlay() != "safety" {
                            return c.stop_safety_scan();
                        }
                        w.global::<Safety>().set_camera(Image::from_rgba8(buffer));
                    });
                },
                move |text| {
                    // Another QR code: the camera goes on looking.
                    let Some(digits) = text.strip_prefix(QR_PREFIX).map(str::to_owned) else {
                        return false;
                    };
                    if digits.len() != 40 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                        return false;
                    }
                    found.stop_safety_scan();
                    let c = found.clone();
                    found.ui(move |w| {
                        let s = w.global::<Safety>();
                        let member = s.get_member().to_string();
                        let ours = c
                            .safety_of((!member.is_empty()).then_some(member.as_str()))
                            .map(|shown| shown.code.concat());
                        let same = ours.as_deref() == Some(digits.as_str());
                        s.set_scanned(if same { "same" } else { "different" }.into());
                    });
                    true
                },
            );
            match started {
                Ok(capture) => {
                    let mut s = c.state.lock().unwrap();
                    if s.scan_round == round {
                        s.scanner = Some(capture);
                    } else {
                        drop(s);
                        drop(capture);
                    }
                }
                Err(e) => c.ui(move |w| {
                    let s = w.global::<Safety>();
                    s.set_scanning(false);
                    s.set_notice(e.into());
                }),
            }
        });
    }

    fn stop_safety_scan(&self) {
        let capture = {
            let mut s = self.state.lock().unwrap();
            s.scan_round += 1;
            s.scanner.take()
        };
        // Not on the camera's own thread, which this may be called from.
        if let Some(capture) = capture {
            self.rt.spawn_blocking(move || drop(capture));
        }
        self.ui(|w| {
            let s = w.global::<Safety>();
            s.set_scanning(false);
            s.set_camera(Image::default());
        });
    }
}
