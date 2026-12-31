//! Devices: logging this device in with a QR code another device of the
//! account approves, the account's sessions, and approving another device's
//! code (pasted as text, or read from a picture of it: this app does not
//! use the camera).

use std::time::Duration;

use ostrich_core::api::{self, ApiError, Client, LinkAnswer};
use ostrich_core::crypto;
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::{Controller, client_config, error_text};
use crate::{DeviceItem, Devices};

const POLL: Duration = Duration::from_secs(2);

/// A QR code as a picture: black modules on white, with the quiet zone.
pub(super) fn qr_image(text: &str) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let (scale, quiet) = (6usize, 4usize);
    let side = (width + 2 * quiet) * scale;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side as u32, side as u32);
    let pixels = buffer.make_mut_slice();
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (i % side / scale, i / side / scale);
        let dark = x >= quiet
            && y >= quiet
            && x < width + quiet
            && y < width + quiet
            && colors[(y - quiet) * width + (x - quiet)] == qrcode::Color::Dark;
        let v = if dark { 0 } else { 255 };
        *pixel = Rgba8Pixel { r: v, g: v, b: v, a: 255 };
    }
    Some(buffer)
}

/// The text of the first QR code in a picture.
fn read_qr(path: &std::path::Path) -> Option<String> {
    let picture = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(picture);
    prepared
        .detect_grids()
        .into_iter()
        .find_map(|g| g.decode().ok().map(|(_, text)| text))
}

/// As the other apps name them (features/devices/devices.tsx).
fn client_label(client: &str) -> String {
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
    .into()
}

fn client_icon(client: &str) -> &'static str {
    match client {
        "web" => "globe-outline",
        "ios" | "android" => "phone-portrait-outline",
        "macos" | "windows" => "laptop-outline",
        "desktop" => "desktop-outline",
        "cli" => "terminal-outline",
        _ => "help-circle-outline",
    }
}

impl Controller {
    pub(super) fn wire_devices(&self, w: &crate::AppWindow) {
        let d = w.global::<Devices>();
        let c = self.clone();
        d.on_start_qr(move || c.start_qr_login());
        let c = self.clone();
        d.on_stop_qr(move || c.stop_qr_login());
        let c = self.clone();
        d.on_refresh(move || c.load_sessions());
        let c = self.clone();
        d.on_end(move |id| c.end_session(id.to_string()));
        let c = self.clone();
        d.on_check_code(move |text| c.check_code(text.to_string()));
        let c = self.clone();
        d.on_read_picture(move || c.read_code_picture());
        let c = self.clone();
        d.on_scan(move || c.start_scan());
        let c = self.clone();
        d.on_stop_scan(move || c.stop_scan());
        let c = self.clone();
        d.on_approve(move || c.approve_code());
        let c = self.clone();
        d.on_open_link(move || c.open_device_link());
        let c = self.clone();
        d.on_close_link(move || c.close_device_link());
    }

    // --- this device, logged in by another ---

    fn start_qr_login(&self) {
        let round = {
            let mut s = self.state.lock().unwrap();
            s.qr_round += 1;
            s.qr_round
        };
        self.ui(|w| {
            w.set_error("".into());
            w.global::<Devices>().set_qr(Image::default());
            w.set_screen("qr-login".into());
        });
        let c = self.clone();
        self.rt.spawn(async move { c.qr_login(round).await });
    }

    fn stop_qr_login(&self) {
        self.state.lock().unwrap().qr_round += 1;
        self.ui(|w| {
            w.global::<Devices>().set_qr(Image::default());
            w.set_screen("login".into());
        });
    }

    fn qr_current(&self, round: u64) -> bool {
        self.state.lock().unwrap().qr_round == round
    }

    /// Shows a code and asks every two seconds whether a device approved
    /// it; an expired code is replaced by a new one.
    async fn qr_login(&self, round: u64) {
        let anon = match Client::new(client_config(&self.server)) {
            Ok(a) => a,
            Err(e) => return self.qr_failed(round, error_text(&e)),
        };
        'codes: loop {
            let (link_private, link_public) = crypto::new_link_keys();
            let link = match anon.create_device_link().await {
                Ok(l) => l,
                Err(e) => return self.qr_failed(round, error_text(&e)),
            };
            if !self.qr_current(round) {
                return;
            }
            let Some(buffer) = qr_image(&api::login_qr(&link.id, &link_public)) else {
                return self.qr_failed(round, "The code could not be made".into());
            };
            self.ui(move |w| w.global::<Devices>().set_qr(Image::from_rgba8(buffer)));
            loop {
                tokio::time::sleep(POLL).await;
                if !self.qr_current(round) {
                    return;
                }
                match anon.device_link_session(&link, &link_private).await {
                    Ok(LinkAnswer::Pending) => {}
                    Ok(LinkAnswer::Approved(session)) => {
                        if self.qr_current(round) {
                            self.state.lock().unwrap().qr_round += 1;
                            self.ui(|w| w.global::<Devices>().set_qr(Image::default()));
                            self.accept_session(anon, session);
                        }
                        return;
                    }
                    Err(ApiError::Server { status: 404, .. }) => continue 'codes,
                    // Offline for a moment: asked again.
                    Err(ApiError::Network(_)) => {}
                    Err(e) => return self.qr_failed(round, error_text(&e)),
                }
            }
        }
    }

    fn qr_failed(&self, round: u64, text: String) {
        if self.qr_current(round) {
            self.ui(move |w| {
                w.global::<Devices>().set_qr(Image::default());
                w.set_error(text.into());
            });
        }
    }

    // --- the account's devices ---

    pub(super) fn load_sessions(&self) {
        let Some(acc) = self.client() else { return };
        // Opened with the duress PIN: this device as it is, the others made up.
        let fake = self.fake();
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.sessions().await.map(|list| match &fake {
                Some(fake) => fake.sessions(&list),
                None => list,
            }) {
                Ok(list) => {
                    let items: Vec<DeviceItem> = list
                        .iter()
                        .map(|s| DeviceItem {
                            id: s.id.clone().into(),
                            name: client_label(&s.client).into(),
                            icon: crate::icons::glyph(client_icon(&s.client)).into(),
                            detail: if s.current {
                                "This device".into()
                            } else {
                                format!(
                                    "Active {} · since {}",
                                    crate::view::short_time(&s.last_used_at),
                                    ostrich_core::show::numeric_date(&s.created_at)
                                )
                                .into()
                            },
                            current: s.current,
                        })
                        .collect();
                    c.ui(move |w| w.global::<Devices>().set_list(ModelRc::new(VecModel::from(items))));
                }
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Devices>().set_notice(t.into()));
                }
            }
        });
    }

    fn end_session(&self, id: String) {
        if self.change_fake(|fake| fake.devices.retain(|d| d.id != id)).is_some() {
            return self.load_sessions();
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.end_session(&id).await {
                Ok(()) => c.load_sessions(),
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Devices>().set_notice(t.into()));
                }
            }
        });
    }

    // --- approving another device ---

    /// "Link a device": the dialog opens on the camera, if there is one.
    fn open_device_link(&self) {
        self.state.lock().unwrap().scanned = None;
        self.ui(|w| {
            let d = w.global::<Devices>();
            d.set_link_code("".into());
            d.set_link_client("".into());
            d.set_link_error("".into());
            d.set_notice("".into());
            d.set_link_step("scan".into());
            d.set_linking(true);
        });
        self.start_scan();
    }

    fn close_device_link(&self) {
        self.stop_scan();
        self.state.lock().unwrap().scanned = None;
        self.ui(|w| {
            let d = w.global::<Devices>();
            d.set_linking(false);
            d.set_link_code("".into());
            d.set_link_client("".into());
            d.set_link_error("".into());
            d.set_notice("".into());
        });
    }

    /// The dialog's next step, with an error to show in it.
    fn link_step(&self, step: &'static str, error: String) {
        self.ui(move |w| {
            let d = w.global::<Devices>();
            d.set_link_error(error.into());
            d.set_link_step(step.into());
        });
    }

    fn check_code(&self, text: String) {
        let Some(acc) = self.client() else { return };
        let Some((id, public)) = api::parse_login_qr(&text) else {
            self.stop_scan();
            self.link_step("failed", "This is not a login code from Ostrich".into());
            return;
        };
        self.stop_scan();
        self.state.lock().unwrap().scanned = Some((id.clone(), public));
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.device_link_client(&id).await {
                Ok(client) => {
                    let client = client_label(&client);
                    c.ui(move |w| w.global::<Devices>().set_link_client(client.into()));
                    c.link_step("confirm", String::new());
                }
                Err(e) => c.link_step("failed", error_text(&e)),
            }
        });
    }

    fn read_code_picture(&self) {
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("A picture of the login code")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "webp", "gif"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_owned();
            let text = tokio::task::spawn_blocking(move || read_qr(&path)).await.ok().flatten();
            match text {
                Some(text) => {
                    let shown = text.clone();
                    c.ui(move |w| w.global::<Devices>().set_link_code(shown.into()));
                    c.check_code(text);
                }
                None => c.link_step("failed", "No QR code was found in the picture".into()),
            }
        });
    }

    /// Reads the code with the camera, its picture shown meanwhile; stops
    /// once a code is read, or when Settings close.
    fn start_scan(&self) {
        let round = {
            let mut s = self.state.lock().unwrap();
            if s.scanner.is_some() {
                return;
            }
            s.scan_round += 1;
            s.scan_round
        };
        self.ui(|w| {
            let d = w.global::<Devices>();
            d.set_notice("".into());
            d.set_camera(Image::default());
            d.set_scanning(true);
        });
        let c = self.clone();
        self.rt.spawn_blocking(move || {
            let (shown, found) = (c.clone(), c.clone());
            let started = crate::camera::Capture::scan(
                move |picture| {
                    let Some(buffer) = super::calls::image_of(picture) else { return };
                    let c = shown.clone();
                    shown.ui(move |w| {
                        if w.global::<crate::Groups>().get_overlay() != "settings" || !w.global::<Devices>().get_linking() {
                            return c.stop_scan();
                        }
                        w.global::<Devices>().set_camera(Image::from_rgba8(buffer));
                    });
                },
                move |text| {
                    found.stop_scan();
                    let shown = text.clone();
                    found.ui(move |w| w.global::<Devices>().set_link_code(shown.into()));
                    found.check_code(text);
                    true
                },
            );
            match started {
                Ok(capture) => {
                    let mut s = c.state.lock().unwrap();
                    if s.scan_round == round {
                        s.scanner = Some(capture);
                    } else {
                        // Stopped meanwhile.
                        drop(s);
                        drop(capture);
                    }
                }
                Err(e) => c.ui(move |w| {
                    let d = w.global::<Devices>();
                    d.set_scanning(false);
                    d.set_notice(e.into());
                }),
            }
        });
    }

    fn stop_scan(&self) {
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
            let d = w.global::<Devices>();
            d.set_scanning(false);
            d.set_camera(Image::default());
        });
    }

    fn approve_code(&self) {
        let Some(acc) = self.client() else { return };
        let Some((id, public)) = self.state.lock().unwrap().scanned.take() else {
            return;
        };
        let duress = self.state.lock().unwrap().duress;
        self.ui(|w| w.global::<Devices>().set_link_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            // Opened with the duress PIN: the account's key never goes to a
            // new device; it looks as if the code had expired, as in the apps.
            let result = if duress {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                Err("This code has expired: show a new one on the other device and try again".to_owned())
            } else {
                acc.client
                    .approve_device_link(&id, &public, &acc.private_key)
                    .await
                    .map_err(|e| error_text(&e))
            };
            c.ui(|w| w.global::<Devices>().set_link_busy(false));
            match result {
                Ok(()) => c.link_step("done", String::new()),
                Err(e) => c.link_step("failed", e),
            }
            // Its session is listed once it has picked it up.
            tokio::time::sleep(Duration::from_secs(4)).await;
            c.load_sessions();
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_made_code_reads_back() {
        let text = ostrich_core::api::login_qr("0b6c3f3e-8a4f-4a39-9d36-1c2f6b0e9a11", &format!("{}=", "A".repeat(43)));
        assert!(ostrich_core::api::parse_login_qr(&text).is_some());
        let buffer = super::qr_image(&text).unwrap();
        let (w, h) = (buffer.width(), buffer.height());
        let luma: Vec<u8> = buffer.as_slice().iter().map(|p| p.r).collect();
        let picture = image::GrayImage::from_raw(w, h, luma).unwrap();
        let dir = std::env::temp_dir().join(format!("ostrich-qr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("code.png");
        picture.save(&path).unwrap();
        assert_eq!(super::read_qr(&path).as_deref(), Some(text.as_str()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
