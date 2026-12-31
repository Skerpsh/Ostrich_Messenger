//! Profile pictures and group photos: the contacts' in the chats list, loaded once each and
//! kept in memory (on the UI thread), and the account's own, changed or
//! removed in Settings.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{ComponentHandle, Image};

use super::files::decode_picture;
use super::{Controller, error_text};
use crate::Avatars;

/// Side of the decoded pictures, in pixels (shown at up to 56).
const SIDE: u32 = 112;

thread_local! {
    static LOADED: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

impl Controller {
    pub(super) fn wire_avatars(&self, w: &crate::AppWindow) {
        let a = w.global::<Avatars>();
        let c = self.clone();
        a.on_image_of(move |id, _| {
            let id = id.to_string();
            let found = LOADED.with(|l| l.borrow().get(&id).cloned());
            found.unwrap_or_else(|| {
                c.load_avatar(id);
                Image::default()
            })
        });
        let c = self.clone();
        a.on_change(move || c.change_avatar());
        let c = self.clone();
        a.on_remove(move || c.remove_avatar());
    }

    /// Fetched once; shown when it has come.
    fn load_avatar(&self, id: String) {
        if !self.state.lock().unwrap().avatars_asked.insert(id.clone()) {
            return;
        }
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let fetched = match id.strip_prefix(crate::view::GROUP_PHOTO).and_then(|r| r.split_once(':')) {
                Some((photo, key)) => acc.client.download_attachment(photo, key, "").await,
                None => acc.client.avatar(&id).await,
            };
            let Ok(bytes) = fetched else {
                // Asked again next time it is shown.
                c.state.lock().unwrap().avatars_asked.remove(&id);
                return;
            };
            let Ok(Ok(buffer)) = tokio::task::spawn_blocking(move || decode_picture(&bytes, SIDE)).await else {
                return;
            };
            c.ui(move |w| {
                LOADED.with(|l| l.borrow_mut().insert(id, Image::from_rgba8(buffer)));
                let a = w.global::<Avatars>();
                a.set_generation(a.get_generation() + 1);
            });
        });
    }

    /// The account's own picture, as the server has it.
    pub(super) fn load_own_avatar(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            if let Ok(me) = acc.client.me().await {
                c.show_own_avatar(me.avatar_id.unwrap_or_default(), String::new());
            }
        });
    }

    fn show_own_avatar(&self, id: String, notice: String) {
        self.ui(move |w| {
            let a = w.global::<Avatars>();
            a.set_own(id.into());
            a.set_notice(notice.into());
        });
    }

    fn change_avatar(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Profile photo")
                .add_filter("Pictures", &["jpg", "jpeg", "png", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let mime = match path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
                Some("png") => "image/png",
                Some("webp") => "image/webp",
                _ => "image/jpeg",
            };
            let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || std::fs::read(path)).await else {
                return c.show_own_avatar(String::new(), "The picture could not be read".into());
            };
            c.show_own_avatar(String::new(), "Uploading…".into());
            match acc.client.set_avatar(&bytes, mime).await {
                Ok(me) => c.show_own_avatar(me.avatar_id.unwrap_or_default(), String::new()),
                Err(e) => {
                    c.load_own_avatar();
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Avatars>().set_notice(t.into()));
                }
            }
        });
    }

    fn remove_avatar(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.remove_avatar().await {
                Ok(_) => c.show_own_avatar(String::new(), String::new()),
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Avatars>().set_notice(t.into()));
                }
            }
        });
    }

    /// A contact's new picture or name.
    pub(super) fn profile_changed(&self, user_id: &str, username: String, avatar_id: Option<String>) {
        {
            let mut s = self.state.lock().unwrap();
            for chat in s.chats.iter_mut().filter(|c| c.kind == "direct" && c.user_id == user_id) {
                chat.avatar_id = avatar_id.clone();
                if !username.is_empty() {
                    chat.username = username.clone();
                }
            }
        }
        self.render_chats();
        self.render_header();
    }
}
