//! The accent color and chat wallpapers: device-wide in Settings →
//! Appearance, and each chat's own in its "Wallpaper & color", for the user
//! only or for everyone in it (a message). The same as the apps'
//! (mobile-web features/chat/chat-looks.tsx): the user's own look of a chat
//! comes first, then the one set for everyone, then the device-wide one. All
//! of it is kept encrypted on this device.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use ostrich_core::look::{self, ChatLook, ChatLooks, PhotoOf, Wallpaper};
use ostrich_core::payload::{Attachment, Payload};
use slint::{Color, ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use zeroize::Zeroizing;

use super::files::decode_picture;
use super::{Controller, error_text, view};
use crate::{AccentChip, AppWindow, Groups, Look, PatternChip, Theme};

pub(super) const ACCENT_KEY: &str = "ostrich-accent";
pub(super) const WALLPAPER_KEY: &str = "ostrich-wallpaper";
const PHOTO_KEY: &str = "ostrich-wallpaper-photo";
/// Photos are kept and sent at up to this side, as JPEG.
const PHOTO_SIDE: u32 = 1600;
/// A photo sent by someone else is not fetched past this size.
const MAX_SHARED_PHOTO: i64 = 10 << 20;

// The patterns: seamless square tiles of white lines on transparent, drawn
// at 3x (the apps' own).
static RUNNING: &[u8] = include_bytes!("../../../../../mobile-web/src/assets/images/wallpapers/running.png");
static HEADS: &[u8] = include_bytes!("../../../../../mobile-web/src/assets/images/wallpapers/heads.png");

type Bytes = Arc<Zeroizing<Vec<u8>>>;
/// A pattern's shape (the alpha of each pixel), by pattern and tile side.
type Masks = HashMap<(&'static str, u32), Arc<Vec<u8>>>;

/// What this device keeps of looks.
#[derive(Default)]
pub(super) struct Kept {
    /// Device-wide: loaded once.
    loaded: bool,
    accent: String,
    wallpaper: Wallpaper,
    /// The signed-in account's chats' looks.
    chats: ChatLooks,
    /// Photos read from this device, by record (`None`: there is none).
    photos: HashMap<String, Option<Bytes>>,
    /// A chat's "Wallpaper & color" being chosen.
    draft: Option<Draft>,
}

impl Kept {
    /// The chats' own looks of the user's, as synced from another device.
    pub(super) fn set_mine(&mut self, mine: std::collections::HashMap<String, ChatLook>) {
        self.chats.mine = mine;
    }

    /// The device's accent and wallpaper and the user's chats' own looks,
    /// as settings sync sends them.
    pub(super) fn synced(&self) -> (&str, &Wallpaper, &std::collections::HashMap<String, ChatLook>) {
        (&self.accent, &self.wallpaper, &self.chats.mine)
    }

    /// The defaults, as after a wipe.
    pub(super) fn wiped() -> Kept {
        Kept {
            loaded: true,
            accent: look::DEFAULT_ACCENT.to_owned(),
            ..Default::default()
        }
    }
}

pub(super) struct Draft {
    chat_id: String,
    everyone: bool,
    look: ChatLook,
    photo: Option<Bytes>,
}

fn looks_key(user: &str) -> String {
    format!("{user}:chat-looks")
}

fn photo_key(user: &str, chat_id: &str, of: PhotoOf) -> String {
    match of {
        PhotoOf::Device => PHOTO_KEY.to_owned(),
        _ => format!("{user}:chat-photo:{chat_id}:{}", of.key()),
    }
}

fn color(rgb: u32) -> Color {
    Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

thread_local! {
    // The patterns' shapes at their sizes, colored tiles, and decoded
    // photos (by their bytes' address), kept on the window's thread.
    static MASKS: RefCell<Masks> = RefCell::new(HashMap::new());
    static TILES: RefCell<HashMap<(String, u32, u32), Image>> = RefCell::new(HashMap::new());
    static PHOTOS: RefCell<HashMap<usize, Image>> = RefCell::new(HashMap::new());
}

/// The pattern's shape, scaled to its tile.
fn mask(pattern: &'static str, side: u32) -> Option<Arc<Vec<u8>>> {
    if let Some(m) = MASKS.with(|m| m.borrow().get(&(pattern, side)).cloned()) {
        return Some(m);
    }
    let bytes = if pattern == "heads" { HEADS } else { RUNNING };
    let picture = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let scaled = picture.resize_exact(side, side, image::imageops::FilterType::Triangle);
    let alpha: Vec<u8> = scaled.into_luma_alpha8().pixels().map(|p| p.0[1]).collect();
    let alpha = Arc::new(alpha);
    MASKS.with(|m| m.borrow_mut().insert((pattern, side), alpha.clone()));
    Some(alpha)
}

/// A tile of the pattern in the color, with its opacity.
fn tile(w: &Wallpaper, rgb: u32, opacity: f32) -> Option<Image> {
    let side = w.tile()?;
    let shape = if w.pattern == "heads" { "heads" } else { "running" };
    let key = (w.pattern.clone(), rgb, opacity.to_bits());
    if let Some(t) = TILES.with(|t| t.borrow().get(&key).cloned()) {
        return Some(t);
    }
    let alpha = mask(shape, side)?;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
    let (r, g, b) = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    for (px, a) in buffer.make_mut_slice().iter_mut().zip(alpha.iter()) {
        *px = Rgba8Pixel {
            r,
            g,
            b,
            a: (f32::from(*a) * opacity).round() as u8,
        };
    }
    let image = Image::from_rgba8(buffer);
    TILES.with(|t| {
        let mut t = t.borrow_mut();
        if t.len() > 8 {
            t.clear();
        }
        t.insert(key, image.clone());
    });
    Some(image)
}

fn photo_image(bytes: &Bytes) -> Image {
    let id = Arc::as_ptr(bytes) as usize;
    if let Some(i) = PHOTOS.with(|p| p.borrow().get(&id).cloned()) {
        return i;
    }
    let image = decode_picture(bytes, PHOTO_SIDE).map(Image::from_rgba8).unwrap_or_default();
    PHOTOS.with(|p| {
        let mut p = p.borrow_mut();
        if p.len() > 4 {
            p.clear();
        }
        p.insert(id, image.clone());
    });
    image
}

/// A chosen picture, upright, scaled to fit and as JPEG.
pub(super) fn prepare_photo(path: std::path::PathBuf) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let buffer = decode_picture(&bytes, PHOTO_SIDE)?;
    let rgb = image::RgbaImage::from_raw(buffer.width(), buffer.height(), buffer.as_bytes().to_vec())
        .map(|i| image::DynamicImage::ImageRgba8(i).into_rgb8())
        .ok_or("This picture cannot be used")?;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// What a wallpaper draws: a tile, or a photo and its opacity.
struct Drawn {
    tile: Option<Image>,
    photo: Option<(Image, f32)>,
}

fn drawn(w: &Wallpaper, accent: u32, photo: Option<&Bytes>, dark: bool) -> Drawn {
    match w.pattern.as_str() {
        "photo" => Drawn {
            tile: None,
            photo: photo.map(|p| (photo_image(p), w.opacity(dark))),
        },
        "none" => Drawn { tile: None, photo: None },
        _ => Drawn {
            tile: tile(w, accent, w.opacity(dark)),
            photo: None,
        },
    }
}

impl Controller {
    pub(super) fn wire_looks(&self, w: &AppWindow) {
        let l = w.global::<Look>();
        let c = self.clone();
        l.on_pick_accent(move |id| c.pick_accent(id.trim().to_lowercase()));
        let c = self.clone();
        l.on_pick_pattern(move |p| c.pick_wallpaper(Some(p.to_string()), None));
        let c = self.clone();
        l.on_pick_brightness(move |b| c.pick_wallpaper(None, Some(b.clamp(1, 3) as u8)));
        let c = self.clone();
        l.on_choose_photo(move || c.choose_photo(false));
        let c = self.clone();
        l.on_show(move || c.show_look());
        let c = self.clone();
        l.on_audience(move |everyone| c.look_audience(everyone));
        let c = self.clone();
        l.on_apply(move || c.apply_chat_look(false));
        let c = self.clone();
        l.on_reset(move || c.apply_chat_look(true));
        self.load_device_look();
        self.apply_look_now(w);
    }

    pub(super) fn load_device_look(&self) {
        let accent = self.store.read_string(ACCENT_KEY).filter(|a| look::is_accent_choice(a));
        let wallpaper = self
            .store
            .read(WALLPAPER_KEY)
            .and_then(|b| serde_json::from_slice::<Wallpaper>(&b).ok())
            .and_then(|w| Wallpaper::read(&w.pattern, w.brightness));
        let mut s = self.state.lock().unwrap();
        s.look.loaded = true;
        s.look.accent = accent.unwrap_or_else(|| look::DEFAULT_ACCENT.to_owned());
        s.look.wallpaper = wallpaper.unwrap_or_default();
    }

    /// Signed in: the account's chats' looks.
    pub(super) fn load_looks(&self, user: &str) {
        let chats = self
            .store
            .read(&looks_key(user))
            .and_then(|b| serde_json::from_slice::<ChatLooks>(&b).ok())
            .unwrap_or_default();
        let mut s = self.state.lock().unwrap();
        s.look.chats = chats;
        s.look.photos.clear();
    }

    /// Logging out: the account's looks and photos leave this device.
    pub(super) fn forget_looks(&self, user: &str) {
        let chats = std::mem::take(&mut self.state.lock().unwrap().look.chats);
        for id in chats.mine.keys().chain(chats.shared.keys()) {
            for of in [PhotoOf::Mine, PhotoOf::Shared] {
                let _ = self.store.remove(&photo_key(user, id, of));
            }
        }
        let _ = self.store.remove(&looks_key(user));
        self.state.lock().unwrap().look.photos.clear();
    }

    pub(super) fn save_looks(&self) {
        let (user, data) = {
            let s = self.state.lock().unwrap();
            let Some(acc) = s.account.as_ref() else { return };
            (acc.user_id.clone(), serde_json::to_vec(&s.look.chats).unwrap_or_default())
        };
        if let Err(e) = self.store.write(&looks_key(&user), &data) {
            let t = e.to_string();
            self.ui(move |w| w.set_status(format!("The chat's look was not saved: {t}").into()));
        }
    }

    /// Whether this device has a photo for the photo wallpaper.
    pub(super) fn has_device_photo(&self) -> bool {
        self.photo(PHOTO_KEY).is_some()
    }

    /// A photo of this device's (read once).
    fn photo(&self, key: &str) -> Option<Bytes> {
        if let Some(known) = self.state.lock().unwrap().look.photos.get(key) {
            return known.clone();
        }
        let read = self.store.read(key).map(Arc::new);
        self.state.lock().unwrap().look.photos.insert(key.to_owned(), read.clone());
        read
    }

    fn keep_photo(&self, key: &str, bytes: Option<Bytes>) {
        let result = match &bytes {
            Some(b) => self.store.write(key, b),
            None => self.store.remove(key),
        };
        if let Err(e) = result {
            let t = e.to_string();
            self.ui(move |w| w.set_status(format!("The photo was not saved: {t}").into()));
        }
        self.state.lock().unwrap().look.photos.insert(key.to_owned(), bytes);
    }

    /// Redraws the accent and the wallpaper (the theme changed, a chat was
    /// opened, a look was chosen).
    pub(super) fn apply_look(&self) {
        let c = self.clone();
        self.ui(move |w| c.apply_look_now(w));
    }

    pub(super) fn apply_look_now(&self, w: &AppWindow) {
        let dark = w.global::<Theme>().get_dark();
        let (device_accent, chat, user) = {
            let s = self.state.lock().unwrap();
            if !s.look.loaded {
                return;
            }
            (
                s.look.accent.clone(),
                s.open.clone(),
                s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default(),
            )
        };
        let resolved = {
            let chat_id = chat.clone().unwrap_or_default();
            let has = |of: PhotoOf| self.photo(&photo_key(&user, &chat_id, of)).is_some();
            // Lock again: has() reads photos.
            let (chats, device) = {
                let s = self.state.lock().unwrap();
                (s.look.chats.clone(), s.look.wallpaper.clone())
            };
            if chat.is_some() {
                chats.resolve(&chat_id, &device, has)
            } else {
                look::Resolved {
                    accent: None,
                    wallpaper: device,
                    photo: PhotoOf::Device,
                }
            }
        };
        let (accent, on_accent) = look::accent_variant(&device_accent, dark);
        let (chat_accent, chat_on) = look::accent_variant(resolved.accent.as_deref().unwrap_or(&device_accent), dark);
        let t = w.global::<Theme>();
        t.set_accent(color(accent));
        t.set_on_accent(color(on_accent));
        t.set_chat_accent(color(chat_accent));
        t.set_chat_on_accent(color(chat_on));

        let photo = self.photo(&photo_key(&user, chat.as_deref().unwrap_or(""), resolved.photo));
        let d = drawn(&resolved.wallpaper, chat_accent, photo.as_ref(), dark);
        let l = w.global::<Look>();
        l.set_tiled(d.tile.is_some());
        l.set_tile(d.tile.unwrap_or_default());
        let (image, opacity) = d.photo.unwrap_or_default();
        l.set_photo(image);
        l.set_photo_opacity(opacity);
        self.render_picker(w);
    }

    /// The picker: the draft of the chat's look, or the device-wide one.
    fn render_picker(&self, w: &AppWindow) {
        let dark = w.global::<Theme>().get_dark();
        let (device_accent, device_wallpaper, draft) = {
            let s = self.state.lock().unwrap();
            (
                s.look.accent.clone(),
                s.look.wallpaper.clone(),
                s.look.draft.as_ref().map(|d| (d.everyone, d.look.clone(), d.photo.clone())),
            )
        };
        let device_photo = || self.photo(PHOTO_KEY);
        let (chosen_accent, wallpaper, photo) = match &draft {
            Some((_, look, photo)) => match &look.wallpaper {
                Some(wp) => (look.accent.clone().unwrap_or_default(), wp.clone(), photo.clone()),
                None => (look.accent.clone().unwrap_or_default(), device_wallpaper, device_photo()),
            },
            None => (device_accent.clone(), device_wallpaper, device_photo()),
        };
        let shown_accent = if chosen_accent.is_empty() { &device_accent } else { &chosen_accent };
        let (rgb, _) = look::accent_variant(shown_accent, dark);
        let d = drawn(&wallpaper, rgb, photo.as_ref(), dark);

        let l = w.global::<Look>();
        let accents: Vec<AccentChip> = look::ACCENTS
            .iter()
            .map(|a| AccentChip {
                id: a.id.into(),
                name: a.name.into(),
                color: color(if dark { a.dark.0 } else { a.light.0 }),
            })
            .collect();
        l.set_accents(ModelRc::new(VecModel::from(accents)));
        let patterns: Vec<PatternChip> = look::PATTERNS
            .iter()
            .map(|(id, name)| PatternChip {
                id: (*id).into(),
                name: (*name).into(),
            })
            .collect();
        l.set_patterns(ModelRc::new(VecModel::from(patterns)));
        l.set_custom(if look::custom_accent(&chosen_accent).is_some() {
            chosen_accent.clone().into()
        } else {
            "".into()
        });
        l.set_accent(chosen_accent.into());
        l.set_pattern(wallpaper.pattern.clone().into());
        l.set_brightness(i32::from(wallpaper.brightness));
        l.set_has_photo(photo.is_some());
        l.set_preview_accent(color(rgb));
        l.set_preview_tiled(d.tile.is_some());
        l.set_preview_tile(d.tile.unwrap_or_default());
        let (image, opacity) = d.photo.unwrap_or_default();
        l.set_preview_photo(image);
        l.set_preview_photo_opacity(opacity);
        l.set_for_everyone(draft.is_some_and(|d| d.0));
    }

    /// Settings were opened: the picker is the device-wide one.
    pub(super) fn look_settings_opened(&self) {
        self.state.lock().unwrap().look.draft = None;
        let c = self.clone();
        self.ui(move |w| {
            w.global::<Look>().set_error("".into());
            c.render_picker(w);
        });
    }

    fn pick_accent(&self, id: String) {
        if !look::is_accent_choice(&id) {
            return self.ui(|w| w.set_status("Type a color as # and six digits or letters a–f, like #3ed6c5".into()));
        }
        let device = {
            let mut s = self.state.lock().unwrap();
            match s.look.draft.as_mut() {
                Some(d) => {
                    d.look.accent = Some(id.clone());
                    false
                }
                None => {
                    s.look.accent = id.clone();
                    true
                }
            }
        };
        if device {
            let _ = self.store.write(ACCENT_KEY, id.as_bytes());
            self.look_changed();
        }
        self.apply_look();
    }

    fn pick_wallpaper(&self, pattern: Option<String>, brightness: Option<u8>) {
        let (current, draft_photo) = {
            let s = self.state.lock().unwrap();
            match &s.look.draft {
                Some(d) => (
                    d.look.wallpaper.clone().unwrap_or_else(|| s.look.wallpaper.clone()),
                    Some(d.photo.is_some()),
                ),
                None => (s.look.wallpaper.clone(), None),
            }
        };
        let has_photo = draft_photo.unwrap_or_else(|| self.photo(PHOTO_KEY).is_some());
        let pattern = pattern.unwrap_or(current.pattern.clone());
        // A photo wallpaper starts with its photo.
        if pattern == "photo" && !has_photo {
            return self.choose_photo(true);
        }
        let Some(next) = Wallpaper::read(&pattern, brightness.unwrap_or(current.brightness)) else {
            return;
        };
        self.set_wallpaper(next);
    }

    fn set_wallpaper(&self, next: Wallpaper) {
        let device = {
            let mut s = self.state.lock().unwrap();
            match s.look.draft.as_mut() {
                Some(d) => {
                    d.look.wallpaper = Some(next.clone());
                    false
                }
                None => {
                    s.look.wallpaper = next.clone();
                    true
                }
            }
        };
        if device {
            let _ = self.store.write(WALLPAPER_KEY, &serde_json::to_vec(&next).unwrap_or_default());
            self.look_changed();
        }
        self.apply_look();
    }

    /// Chooses the photo wallpaper's picture; `then_use`: the wallpaper
    /// becomes the photo.
    fn choose_photo(&self, then_use: bool) {
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Wallpaper photo")
                .add_filter("Pictures", &["jpg", "jpeg", "png", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let prepared = tokio::task::spawn_blocking(move || prepare_photo(path)).await;
            let bytes = match prepared {
                Ok(Ok(b)) => Arc::new(Zeroizing::new(b)),
                Ok(Err(e)) => return c.ui(move |w| w.set_status(e.into())),
                Err(_) => return,
            };
            let (device, brightness) = {
                let mut s = c.state.lock().unwrap();
                let brightness = s
                    .look
                    .draft
                    .as_ref()
                    .and_then(|d| d.look.wallpaper.as_ref())
                    .unwrap_or(&s.look.wallpaper)
                    .brightness;
                match s.look.draft.as_mut() {
                    Some(d) => {
                        d.photo = Some(bytes.clone());
                        (false, brightness)
                    }
                    None => (true, brightness),
                }
            };
            if device {
                c.keep_photo(PHOTO_KEY, Some(bytes));
            }
            let current = {
                let s = c.state.lock().unwrap();
                s.look
                    .draft
                    .as_ref()
                    .and_then(|d| d.look.wallpaper.clone())
                    .unwrap_or_else(|| s.look.wallpaper.clone())
            };
            if then_use || current.pattern == "photo" {
                c.set_wallpaper(Wallpaper {
                    pattern: "photo".into(),
                    brightness,
                });
            } else {
                c.apply_look();
            }
        });
    }

    // --- a chat's "Wallpaper & color" ---

    /// Who may send the chat's look to everyone: not in saved messages or
    /// rooms; in groups, admins.
    fn look_audience_label(chat: &ostrich_core::api::Chat) -> Option<&'static str> {
        match chat.kind.as_str() {
            "saved" | "room" => None,
            "group" if !matches!(chat.role.as_str(), "owner" | "admin") => None,
            "group" => Some("For everyone"),
            _ => Some("For both"),
        }
    }

    pub(super) fn show_look(&self) {
        let Some((chat_id, label)) = ({
            let s = self.state.lock().unwrap();
            s.open_chat().map(|c| (c.id.clone(), Self::look_audience_label(c)))
        }) else {
            return;
        };
        self.start_draft(&chat_id, false);
        self.ui(move |w| {
            let l = w.global::<Look>();
            l.set_can_share(label.is_some());
            l.set_everyone_label(label.unwrap_or_default().into());
            l.set_error("".into());
            l.set_busy(false);
            w.global::<Groups>().set_overlay("look".into());
        });
    }

    fn start_draft(&self, chat_id: &str, everyone: bool) {
        let user = {
            let s = self.state.lock().unwrap();
            s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default()
        };
        let of = if everyone { PhotoOf::Shared } else { PhotoOf::Mine };
        let photo = self.photo(&photo_key(&user, chat_id, of));
        {
            let mut s = self.state.lock().unwrap();
            let look = if everyone {
                s.look.chats.shared_of(chat_id)
            } else {
                s.look.chats.mine_of(chat_id)
            }
            .cloned()
            .unwrap_or_default();
            s.look.draft = Some(Draft {
                chat_id: chat_id.to_owned(),
                everyone,
                look,
                photo,
            });
        }
        self.apply_look();
    }

    fn look_audience(&self, everyone: bool) {
        let chat = self.state.lock().unwrap().look.draft.as_ref().map(|d| d.chat_id.clone());
        if let Some(chat) = chat {
            self.ui(|w| w.global::<Look>().set_error("".into()));
            self.start_draft(&chat, everyone);
        }
    }

    /// Applies the draft (`reset`: no own look) for the user, or sends it.
    fn apply_chat_look(&self, reset: bool) {
        let Some(draft) = self.state.lock().unwrap().look.draft.take() else {
            return;
        };
        let look = if reset {
            None
        } else {
            ChatLook::read(draft.look.accent.as_deref(), draft.look.wallpaper.as_ref())
        };
        let photo = draft.photo.clone().filter(|_| {
            look.as_ref()
                .and_then(|l| l.wallpaper.as_ref())
                .is_some_and(|w| w.pattern == "photo")
        });
        if !draft.everyone {
            let user = {
                let mut s = self.state.lock().unwrap();
                match &look {
                    Some(l) => s.look.chats.mine.insert(draft.chat_id.clone(), l.clone()),
                    None => s.look.chats.mine.remove(&draft.chat_id),
                };
                s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default()
            };
            self.keep_photo(&photo_key(&user, &draft.chat_id, PhotoOf::Mine), photo);
            self.save_looks();
            self.look_changed();
            self.ui(|w| w.global::<Groups>().set_overlay("".into()));
            return self.apply_look();
        }
        let (Some(acc), Some(chat)) = (self.client(), {
            let s = self.state.lock().unwrap();
            s.chats.iter().find(|c| c.id == draft.chat_id).cloned()
        }) else {
            return;
        };
        let chat_id = draft.chat_id.clone();
        self.state.lock().unwrap().look.draft = Some(draft);
        self.ui(|w| {
            let l = w.global::<Look>();
            l.set_busy(true);
            l.set_error("".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let mut attachment = None;
            if let Some(bytes) = &photo {
                match acc.client.upload_attachment(bytes).await {
                    Ok(up) => {
                        let (width, height) = image::load_from_memory(bytes).map(|i| (i.width(), i.height())).unwrap_or_default();
                        attachment = Some(Attachment {
                            id: up.id,
                            key: up.key,
                            hash: up.hash,
                            name: "wallpaper.jpg".into(),
                            mime: "image/jpeg".into(),
                            size: bytes.len() as i64,
                            width,
                            height,
                            ..Default::default()
                        });
                    }
                    Err(e) => {
                        let t = error_text(&e);
                        return c.ui(move |w| {
                            let l = w.global::<Look>();
                            l.set_busy(false);
                            l.set_error(t.into());
                        });
                    }
                }
            }
            let payload = Payload {
                text: look::entry_text(look.is_none()).to_owned(),
                look: Some(ChatLook::entry(look.as_ref(), attachment)),
                ..Default::default()
            };
            // Not sealed, whatever was chosen for the next message.
            let seal = c.state.lock().unwrap().seal.take();
            c.send_payload(acc, chat, payload, None);
            c.state.lock().unwrap().seal = seal;
            {
                let mut s = c.state.lock().unwrap();
                if s.look.draft.as_ref().is_some_and(|d| d.chat_id == chat_id) {
                    s.look.draft = None;
                }
            }
            c.ui(|w| {
                w.global::<Look>().set_busy(false);
                w.global::<Groups>().set_overlay("".into());
            });
        });
    }

    /// The newest look sent for everyone in the open chat (in groups, by an
    /// admin as signed) is the chat's; its photo is fetched once.
    pub(super) fn record_looks(&self) {
        let found = {
            let s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            if chat.kind == "room" {
                return;
            }
            let admins: Option<Vec<String>> = if chat.kind == "group" {
                let Some(signed) = s.signed.get(&chat.id) else { return };
                Some(
                    signed
                        .members
                        .iter()
                        .filter(|m| matches!(m.role, ostrich_core::chain::Role::Owner | ostrich_core::chain::Role::Admin))
                        .map(|m| m.id.clone())
                        .collect(),
                )
            } else {
                None
            };
            let known_at = s.look.chats.shared.get(&chat.id).map(|k| k.at.clone()).unwrap_or_default();
            s.messages
                .iter()
                .rev()
                .take_while(|m| m.created_at > known_at)
                .filter(|m| m.kind != "system" && admins.as_ref().is_none_or(|a| a.contains(&m.sender_id)))
                .find_map(|m| {
                    let p = view::payload_of(&me, chat, m)?;
                    p.look.map(|l| (chat.id.clone(), l, m.id.clone(), m.created_at.clone()))
                })
        };
        let Some((chat_id, entry, message_id, at)) = found else { return };
        let (recorded, user) = {
            let mut s = self.state.lock().unwrap();
            let recorded = s.look.chats.record_shared(&chat_id, &entry, &message_id, &at);
            (recorded, s.account.as_ref().map(|a| a.user_id.clone()).unwrap_or_default())
        };
        if !recorded {
            return;
        }
        self.save_looks();
        let key = photo_key(&user, &chat_id, PhotoOf::Shared);
        let usable = self
            .state
            .lock()
            .unwrap()
            .look
            .chats
            .shared_of(&chat_id)
            .and_then(|l| l.wallpaper.clone());
        match entry
            .photo
            .filter(|p| p.size <= MAX_SHARED_PHOTO && usable.is_some_and(|w| w.pattern == "photo"))
        {
            Some(photo) => {
                let Some(acc) = self.client() else { return };
                let c = self.clone();
                self.rt.spawn(async move {
                    match acc.client.download_attachment(&photo.id, &photo.key, &photo.hash).await {
                        Ok(bytes) => c.keep_photo(&key, Some(Arc::new(Zeroizing::new(bytes.to_vec())))),
                        Err(_) => c.keep_photo(&key, None),
                    }
                    c.apply_look();
                });
            }
            None => self.keep_photo(&key, None),
        }
        self.apply_look();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_colored_and_faded() {
        let w = Wallpaper::default();
        let alpha = mask("running", 600).unwrap();
        assert_eq!(alpha.len(), 600 * 600);
        assert!(alpha.iter().any(|a| *a > 200), "the pattern has lines");
        assert!(tile(&w, 0x3ed6c5, 0.5).is_some());
        assert!(
            tile(
                &Wallpaper {
                    pattern: "none".into(),
                    brightness: 2
                },
                0,
                1.0
            )
            .is_none()
        );
    }
}
