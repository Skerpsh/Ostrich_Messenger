//! Files of messages: choosing them, encrypting and uploading them with a
//! message, showing pictures in the chat and saving files. The server only
//! ever has ciphertext; the key and the hash travel inside the message.

use std::sync::Arc;

use ostrich_core::api::Chat;
use ostrich_core::payload::{Attachment, Payload};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::{Account, Controller, error_text};
use crate::view::{self, Picture};
use crate::{AppWindow, Files, Groups, PickedItem};

pub use ostrich_core::files::{MAX_FILE_BYTES, MAX_FILES};
use ostrich_core::files::{mime_of, safe_name};
/// Decrypted pictures kept for the chat.
const KEPT_PICTURES: usize = 40;
/// Pictures in the chat are at most 320 points wide: twice that covers
/// screens at 200 %.
const THUMB_SIDE: u32 = 640;
const VIEWER_SIDE: u32 = 2560;

/// A file chosen to go with the next message.
pub struct Picked {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Files chosen on disk, read to go with a message (with what was wrong
/// with any left out).
pub(super) fn read_files(paths: Vec<std::path::PathBuf>) -> (Vec<Picked>, Option<String>) {
    let mut picked = Vec::new();
    let mut problem = None;
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_FILE_BYTES => {
                problem = Some(format!("{name} is larger than 25 MB"));
                continue;
            }
            Err(e) => {
                problem = Some(format!("{name}: {e}"));
                continue;
            }
            Ok(_) => {}
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                problem = Some(format!("{name}: {e}"));
                continue;
            }
        };
        let mime = mime_of(&path);
        let (width, height) = if view::is_image(&mime) {
            image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        picked.push(Picked {
            name,
            mime,
            bytes,
            width,
            height,
        });
    }
    (picked, problem)
}

/// A picture, turned upright and scaled to fit in a square of `side`.
pub(super) fn decode_picture(bytes: &[u8], side: u32) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    use image::ImageDecoder;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|_| "This picture cannot be shown".to_owned())?;
    let orientation = decoder.orientation().ok();
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(|_| "This picture cannot be shown".to_owned())?;
    if let Some(o) = orientation {
        picture.apply_orientation(o);
    }
    if picture.width() > side || picture.height() > side {
        picture = picture.resize(side, side, image::imageops::FilterType::Triangle);
    }
    let rgba = picture.into_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

impl Controller {
    pub(super) fn wire_files(&self, w: &AppWindow) {
        let f = w.global::<Files>();
        let c = self.clone();
        f.on_attach(move || c.attach());
        let c = self.clone();
        f.on_remove(move |index| {
            if let Ok(i) = usize::try_from(index) {
                let mut s = c.state.lock().unwrap();
                if i < s.picked.len() && !s.uploading {
                    s.picked.remove(i);
                }
            }
            c.render_picked();
        });
        let c = self.clone();
        f.on_open(move |message, file| c.open_file(message.to_string(), file.to_string()));
        let c = self.clone();
        f.on_save(move |message, file| c.save_file(message.to_string(), file.to_string()));
        let c = self.clone();
        f.on_step_photo(move |file, step| c.step_photo(&file, step));
    }

    /// Files leave with the chat they were chosen for.
    pub(super) fn forget_picked(&self) {
        let mut s = self.state.lock().unwrap();
        if !s.uploading {
            s.picked.clear();
        }
        drop(s);
        self.render_picked();
    }

    pub(super) fn render_picked(&self) {
        let (items, uploading) = {
            let s = self.state.lock().unwrap();
            let items: Vec<(String, String)> = s
                .picked
                .iter()
                .map(|p| (p.name.clone(), view::format_size(p.bytes.len() as i64)))
                .collect();
            (items, s.uploading)
        };
        self.ui(move |w| {
            let rows: Vec<PickedItem> = items
                .into_iter()
                .map(|(name, detail)| PickedItem {
                    name: name.into(),
                    detail: detail.into(),
                })
                .collect();
            let f = w.global::<Files>();
            f.set_picked(ModelRc::new(VecModel::from(rows)));
            f.set_uploading(uploading);
        });
    }

    fn attach(&self) {
        if self.state.lock().unwrap().open.is_none() {
            return;
        }
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(handles) = rfd::AsyncFileDialog::new().set_title("Send files").pick_files().await else {
                return;
            };
            let paths: Vec<_> = handles.iter().map(|h| h.path().to_path_buf()).collect();
            c.add_files(paths).await;
        });
    }

    /// Files dropped on the window: they go with the next message of the
    /// open chat, as picked ones do.
    pub(crate) fn drop_files(&self, paths: Vec<std::path::PathBuf>) {
        if self.state.lock().unwrap().open.is_none() {
            return;
        }
        let c = self.clone();
        self.rt.spawn(async move { c.add_files(paths).await });
    }

    async fn add_files(&self, paths: Vec<std::path::PathBuf>) {
        let read = tokio::task::spawn_blocking(move || read_files(paths)).await;
        let Ok((picked, mut problem)) = read else { return };
        {
            let mut s = self.state.lock().unwrap();
            if s.uploading {
                return;
            }
            for p in picked {
                if s.picked.len() >= MAX_FILES {
                    problem = Some(format!("Up to {MAX_FILES} files go with one message"));
                    break;
                }
                s.picked.push(p);
            }
        }
        self.render_picked();
        if let Some(p) = problem {
            self.ui(move |w| w.set_status(p.into()));
        }
    }

    /// Encrypts and uploads the chosen files, then sends them with the text.
    pub(super) fn send_files(&self, acc: Arc<Account>, chat: Chat, text: String, reply_to: Option<String>) {
        let picked = {
            let mut s = self.state.lock().unwrap();
            s.uploading = true;
            std::mem::take(&mut s.picked)
        };
        self.render_picked();
        let total = picked.len();
        let c = self.clone();
        self.rt.spawn(async move {
            let mut attachments = Vec::with_capacity(total);
            for (i, p) in picked.iter().enumerate() {
                let line = format!("Encrypting and sending file {} of {total}…", i + 1);
                c.ui(move |w| w.global::<Files>().set_progress(line.into()));
                match acc.client.upload_attachment(&p.bytes).await {
                    Ok(up) => attachments.push(Attachment {
                        id: up.id,
                        key: up.key,
                        hash: up.hash,
                        name: p.name.clone(),
                        mime: p.mime.clone(),
                        size: p.bytes.len() as i64,
                        width: p.width,
                        height: p.height,
                        ..Default::default()
                    }),
                    Err(e) => {
                        // The files stay chosen, so sending can be tried again.
                        {
                            let mut s = c.state.lock().unwrap();
                            s.uploading = false;
                            s.picked = picked;
                        }
                        let t = error_text(&e);
                        c.ui(move |w| {
                            w.global::<Files>().set_progress("".into());
                            w.set_status(t.into());
                            if w.get_draft().is_empty() {
                                w.set_draft(text.into());
                            }
                        });
                        c.render_picked();
                        return;
                    }
                }
            }
            c.state.lock().unwrap().uploading = false;
            c.ui(|w| w.global::<Files>().set_progress("".into()));
            c.render_picked();
            c.send_payload(
                acc,
                chat,
                Payload {
                    text,
                    attachments,
                    ..Default::default()
                },
                reply_to,
            );
        });
    }

    /// Downloads, checks and decrypts pictures of the chat in the background.
    pub(super) fn load_pictures(&self, list: Vec<Attachment>) {
        let Some(acc) = self.client() else { return };
        for a in list {
            {
                let mut s = self.state.lock().unwrap();
                if s.files.contains_key(&a.id) {
                    continue;
                }
                s.files.insert(a.id.clone(), Picture::Loading);
                s.file_order.push_back(a.id.clone());
                while s.file_order.len() > KEPT_PICTURES {
                    if let Some(old) = s.file_order.pop_front() {
                        s.files.remove(&old);
                    }
                }
            }
            let acc = acc.clone();
            let c = self.clone();
            self.rt.spawn(async move {
                let picture = match acc.client.download_attachment(&a.id, &a.key, &a.hash).await {
                    Ok(bytes) => match tokio::task::spawn_blocking(move || decode_picture(&bytes, THUMB_SIDE)).await {
                        Ok(Ok(buffer)) => Picture::Ready(buffer),
                        Ok(Err(e)) => Picture::Failed(e),
                        Err(_) => Picture::Failed("This picture cannot be shown".into()),
                    },
                    Err(e) => Picture::Failed(error_text(&e)),
                };
                {
                    let mut s = c.state.lock().unwrap();
                    // Not forgotten in the meantime (logging out, too many pictures).
                    if let Some(slot) = s.files.get_mut(&a.id) {
                        *slot = picture;
                    }
                }
                c.render_messages(false);
            });
        }
    }

    /// Forgets the decrypted pictures (locking, logging out).
    pub(super) fn forget_pictures(&self) {
        let mut s = self.state.lock().unwrap();
        s.files.clear();
        s.file_order.clear();
        drop(s);
        self.ui(|w| w.global::<Files>().set_viewer(Image::default()));
    }

    pub(super) fn attachment_of(&self, message_id: &str, file_id: &str) -> Option<Attachment> {
        let s = self.state.lock().unwrap();
        let (me, chat) = (s.me()?, s.open_chat()?);
        let m = s.messages.iter().find(|m| m.id == message_id)?;
        view::payload_of(&me, chat, m)?.attachments.into_iter().find(|a| a.id == file_id)
    }

    /// A picture opens large; other files are saved.
    fn open_file(&self, message_id: String, file_id: String) {
        let Some(a) = self.attachment_of(&message_id, &file_id) else {
            return;
        };
        if !view::is_image(&a.mime) {
            return self.save_file(message_id, file_id);
        }
        self.show_photo(message_id, a);
    }

    /// The open chat's pictures, oldest first, with their messages' ids.
    fn chat_photos(&self) -> Vec<(String, Attachment)> {
        let s = self.state.lock().unwrap();
        let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else {
            return Vec::new();
        };
        s.messages
            .iter()
            .filter_map(|m| view::payload_of(&me, chat, m).map(|p| (m.id.clone(), p.attachments)))
            .flat_map(|(id, list)| list.into_iter().filter(|a| view::is_image(&a.mime)).map(move |a| (id.clone(), a)))
            .collect()
    }

    /// The viewer's previous (-1) or next (1) picture of the chat.
    fn step_photo(&self, current: &str, step: i32) {
        let photos = self.chat_photos();
        let Some(i) = photos.iter().position(|(_, a)| a.id == current) else {
            return;
        };
        let Some((message_id, a)) = i.checked_add_signed(step as isize).and_then(|j| photos.get(j)).cloned() else {
            return;
        };
        self.show_photo(message_id, a);
    }

    fn show_photo(&self, message_id: String, a: Attachment) {
        let Some(acc) = self.client() else { return };
        let photos = self.chat_photos();
        let index = photos.iter().position(|(_, p)| p.id == a.id).unwrap_or(0);
        let count = photos.len().max(1);
        let name = a.name.clone();
        let file_id = a.id.clone();
        self.ui(move |w| {
            let f = w.global::<Files>();
            f.set_viewer(Image::default());
            f.set_viewer_name(name.into());
            f.set_viewer_index(index as i32);
            f.set_viewer_count(count as i32);
            f.set_viewer_message(message_id.into());
            f.set_viewer_file(file_id.into());
            f.set_viewer_error("".into());
            w.global::<Groups>().set_overlay("photo".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let shown = match acc.client.download_attachment(&a.id, &a.key, &a.hash).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || decode_picture(&bytes, VIEWER_SIDE))
                    .await
                    .unwrap_or_else(|_| Err("This picture cannot be shown".into())),
                Err(e) => Err(error_text(&e)),
            };
            c.ui(move |w| {
                let f = w.global::<Files>();
                if f.get_viewer_file() != a.id.as_str() {
                    return;
                }
                match shown {
                    Ok(buffer) => f.set_viewer(Image::from_rgba8(buffer)),
                    Err(e) => f.set_viewer_error(e.into()),
                }
            });
        });
    }

    /// Asks where to save a file, then downloads, checks and decrypts it there.
    fn save_file(&self, message_id: String, file_id: String) {
        let Some(a) = self.attachment_of(&message_id, &file_id) else {
            return;
        };
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(target) = rfd::AsyncFileDialog::new()
                .set_title("Save file")
                .set_file_name(safe_name(&a.name))
                .save_file()
                .await
            else {
                return;
            };
            let path = target.path().to_path_buf();
            let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            c.ui(move |w| w.set_status(format!("Saving {shown}…").into()));
            let result = match acc.client.download_attachment(&a.id, &a.key, &a.hash).await {
                Ok(bytes) => tokio::fs::write(&path, bytes).await.map_err(|e| e.to_string()),
                Err(e) => Err(error_text(&e)),
            };
            let line = match result {
                Ok(()) => format!("Saved to {}", path.display()),
                Err(e) => format!("Not saved: {e}"),
            };
            c.ui(move |w| w.set_status(line.into()));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fit() {
        let mut png = Vec::new();
        image::RgbaImage::new(2000, 1000)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let b = decode_picture(&png, THUMB_SIDE).unwrap();
        assert_eq!((b.width(), b.height()), (640, 320));
        assert!(decode_picture(b"not a picture", THUMB_SIDE).is_err());
    }
}
