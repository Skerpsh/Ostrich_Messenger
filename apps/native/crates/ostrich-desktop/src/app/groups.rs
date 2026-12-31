//! Groups in the app: their keys, their signed members, the group's panel,
//! making a group, and the safety code of a direct chat.

use std::sync::Arc;

use ostrich_core::api::{ApiError, Chat};
use ostrich_core::chain::Role;
use ostrich_core::groups::{FoundUser, MAX_MEMBERS, Me, unwrap_keys};
use ostrich_core::known::KnownKeys;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Account, Controller, error_text};
use crate::view;
use crate::{AppWindow, Groups, MemberItem};

pub(super) fn known_record(user_id: &str) -> String {
    format!("known-keys-{user_id}")
}

impl Controller {
    pub(super) fn wire_groups(&self, w: &AppWindow) {
        let g = w.global::<Groups>();
        let c = self.clone();
        g.on_open_info(move || c.open_info());
        let c = self.clone();
        g.on_create_group(move |name, people| c.create_group(name.to_string(), people.to_string()));
        let c = self.clone();
        g.on_add_member(move |name| c.add_member(name.to_string()));
        let c = self.clone();
        g.on_member_action(move |action, id| c.member_action(action.to_string(), id.to_string()));
        let c = self.clone();
        g.on_rename(move |name| c.rename_group(name.to_string()));
        let c = self.clone();
        g.on_leave(move || c.leave_group());
        let c = self.clone();
        g.on_new_key(move || c.new_key());
        let c = self.clone();
        g.on_change_photo(move || c.change_group_photo());
        let c = self.clone();
        g.on_remove_photo(move || c.set_group_photo(None));
        let c = self.clone();
        g.on_delete_group(move || {
            let id = c.state.lock().unwrap().open.clone();
            if let Some(id) = id {
                c.ui(|w| w.global::<Groups>().set_overlay("".into()));
                c.chat_action("Delete".into(), id, false);
            }
        });
        let c = self.clone();
        g.on_message_member(move |name| {
            c.ui(|w| w.global::<Groups>().set_overlay("".into()));
            c.new_chat(name.to_string());
        });
    }

    // --- known keys ---

    pub(super) fn load_known(&self, user_id: &str) -> KnownKeys {
        self.store
            .read_string(&known_record(user_id))
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub(super) fn save_known(&self) {
        let (user_id, json) = {
            let s = self.state.lock().unwrap();
            let Some(acc) = &s.account else { return };
            (acc.user_id.clone(), serde_json::to_string(&s.known).unwrap_or_default())
        };
        let _ = self.store.write(&known_record(&user_id), json.as_bytes());
    }

    // --- keys ---

    /// Fetches the keys of the groups whose current key is missing.
    pub(super) fn load_group_keys(&self) {
        let Some(acc) = self.client() else { return };
        let wanted: Vec<String> = {
            let mut s = self.state.lock().unwrap();
            let ids: Vec<String> = s
                .chats
                .iter()
                .filter(|c| c.kind == "group")
                .filter(|c| !s.group_keys.get(&c.id).is_some_and(|k| k.contains_key(&c.key_epoch)))
                .filter(|c| !s.keys_loading.contains(&c.id))
                .map(|c| c.id.clone())
                .collect();
            s.keys_loading.extend(ids.iter().cloned());
            ids
        };
        for id in wanted {
            let c = self.clone();
            let acc = acc.clone();
            self.rt.spawn(async move { c.fetch_keys(&acc, &id).await });
        }
    }

    async fn fetch_keys(&self, acc: &Account, chat_id: &str) {
        let result = acc.client.group_keys(chat_id).await;
        let changed = {
            let mut s = self.state.lock().unwrap();
            s.keys_loading.remove(chat_id);
            let Ok(wrapped) = result else { return };
            let have = s.group_keys.get(chat_id).cloned().unwrap_or_default();
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            let got = unwrap_keys(chat_id, &wrapped, me, &mut s.known, |e| have.contains_key(&e));
            if got.distrusted {
                s.distrusted.insert(chat_id.to_owned());
            }
            s.group_keys.entry(chat_id.to_owned()).or_default().extend(got.keys);
            got.known_changed
        };
        if changed {
            self.save_known();
        }
        self.render_chats();
        self.render_header();
        if self.state.lock().unwrap().open.as_deref() == Some(chat_id) {
            self.render_messages(false);
            self.render_group_panel();
        }
    }

    /// Checks an open group's signed members in the background (an admin's
    /// app signs a group made before), for the banner and the panel.
    pub(super) fn check_group(&self, chat_id: &str) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        let chat_id = chat_id.to_owned();
        self.rt.spawn(async move {
            let known = c.state.lock().unwrap().known.clone();
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            let (signed, _) = acc.client.signed_members(me, &chat_id, &known).await;
            c.state.lock().unwrap().signed.insert(chat_id.clone(), signed);
            c.render_header();
            if c.state.lock().unwrap().open.as_deref() == Some(chat_id.as_str()) {
                c.render_messages(false);
                c.render_group_panel();
            }
        });
    }

    // --- the panel ---

    fn open_info(&self) {
        let kind = {
            let s = self.state.lock().unwrap();
            s.open_chat().map(|c| c.kind.clone())
        };
        let overlay = match kind.as_deref() {
            Some("group" | "room") => "group",
            Some("direct") => "safety",
            _ => return,
        };
        if overlay == "safety" {
            return self.show_safety(None);
        }
        let room = kind.as_deref() == Some("room");
        self.ui(move |w| {
            let g = w.global::<Groups>();
            g.set_error("".into());
            g.set_room(room);
            g.set_overlay(overlay.into());
        });
        if room {
            return self.render_room_panel();
        }
        if overlay == "group" {
            self.render_group_panel();
            self.load_invites();
            let id = self.state.lock().unwrap().open.clone();
            if let Some(id) = id {
                self.check_group(&id);
            }
        }
    }

    pub(super) fn render_group_panel(&self) {
        let (name, members, can_manage, owner, photo) = {
            let s = self.state.lock().unwrap();
            let (Some(me), Some(chat)) = (s.me(), s.open_chat()) else { return };
            if chat.kind != "group" {
                return;
            }
            let listed = s.signed.get(&chat.id).map(|g| g.listed.clone()).unwrap_or_default();
            let members: Vec<MemberItem> = listed
                .iter()
                .map(|m| MemberItem {
                    id: m.user.id.clone().into(),
                    name: m.user.username.clone().into(),
                    role: m.role.clone().into(),
                    me: m.user.id == me.id,
                    online: m.online,
                    initial: view::initial_of(&m.user.username).into(),
                    avatar_id: m.user.avatar_id.clone().into(),
                    has_key: !m.user.public_key.is_empty(),
                })
                .collect();
            let owner = chat.role == "owner";
            let photo = view::group_info(&me, chat)
                .and_then(|i| i.photo)
                .map(|p| view::group_photo_id(&p))
                .unwrap_or_default();
            (view::chat_title(&me, chat), members, owner || chat.role == "admin", owner, photo)
        };
        self.ui(move |w| {
            let g = w.global::<Groups>();
            g.set_group_name(name.into());
            g.set_members(ModelRc::new(VecModel::from(members)));
            g.set_can_manage(can_manage);
            g.set_owner(owner);
            g.set_photo_id(photo.into());
        });
    }

    /// Runs a change of the group in the background, then reloads the
    /// chats and the group's members.
    pub(super) fn group_change<F, Fut>(&self, work: F)
    where
        F: FnOnce(Arc<Account>, Chat, KnownKeys) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Option<(u32, ostrich_core::group::GroupKey)>, ApiError>> + Send,
    {
        let (Some(acc), Some(chat), known) = ({
            let s = self.state.lock().unwrap();
            (s.account.clone(), s.open_chat().cloned(), s.known.clone())
        }) else {
            return;
        };
        self.ui(|w| {
            let g = w.global::<Groups>();
            g.set_busy(true);
            g.set_error("".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let id = chat.id.clone();
            let result = work(acc, chat, known).await;
            if let Ok(Some((epoch, key))) = &result {
                c.state
                    .lock()
                    .unwrap()
                    .group_keys
                    .entry(id.clone())
                    .or_default()
                    .insert(*epoch, key.clone());
            }
            let error = result.err().map(|e| error_text(&e)).unwrap_or_default();
            c.ui(move |w| {
                let g = w.global::<Groups>();
                g.set_busy(false);
                g.set_error(error.into());
            });
            c.reload_chats().await;
            c.check_group(&id);
        });
    }

    /// The group's key and name as this device has them.
    pub(super) fn key_and_info(&self) -> Option<(ostrich_core::group::GroupKey, ostrich_core::group::GroupInfo)> {
        let s = self.state.lock().unwrap();
        let (me, chat) = (s.me()?, s.open_chat()?);
        let key = s.group_keys.get(&chat.id)?.get(&chat.key_epoch)?.clone();
        Some((key, view::group_info(&me, chat)?))
    }

    pub(super) fn missing_key(&self) {
        self.ui(|w| {
            w.global::<Groups>()
                .set_error("The group's key has not reached this device yet".into())
        });
    }

    fn add_member(&self, username: String) {
        let username = username.trim().trim_start_matches('@').to_owned();
        if username.is_empty() {
            return;
        }
        let Some((key, _)) = self.key_and_info() else {
            return self.missing_key();
        };
        self.group_change(move |acc, chat, known| async move {
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            let user = acc.client.find_user(&username).await?;
            acc.client.add_member(me, &chat, &key, &user, &known).await?;
            Ok(None)
        });
    }

    fn member_action(&self, action: String, member_id: String) {
        let Some((_, info)) = self.key_and_info() else {
            return self.missing_key();
        };
        self.group_change(move |acc, chat, known| async move {
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            match action.as_str() {
                "remove" => Ok(Some(acc.client.remove_member(me, &chat, &info, &member_id, &known).await?)),
                "admin" | "member" => {
                    let role = if action == "admin" { Role::Admin } else { Role::Member };
                    acc.client.set_member_role(me, &chat.id, &member_id, role, &known).await?;
                    Ok(None)
                }
                _ => Ok(None),
            }
        });
    }

    fn rename_group(&self, name: String) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let Some((key, info)) = self.key_and_info() else {
            return self.missing_key();
        };
        self.group_change(move |acc, chat, _| async move {
            acc.client.rename_group(&chat, &key, &info, &name).await?;
            Ok(None)
        });
    }

    /// A picture chosen, made smaller (JPEG), uploaded encrypted and set as
    /// the group's photo.
    fn change_group_photo(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Group photo")
                .add_filter("Pictures", &["jpg", "jpeg", "png", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let error = |e: String| c.ui(move |w| w.global::<Groups>().set_error(e.into()));
            let bytes = match tokio::task::spawn_blocking(move || super::looks::prepare_photo(path)).await {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => return error(e),
                Err(_) => return,
            };
            c.ui(|w| w.global::<Groups>().set_busy(true));
            match acc.client.upload_attachment(&bytes).await {
                Ok(up) => c.set_group_photo(Some(ostrich_core::group::GroupPhoto {
                    id: up.id,
                    key: up.key,
                    mime: "image/jpeg".into(),
                })),
                Err(e) => {
                    c.ui(|w| w.global::<Groups>().set_busy(false));
                    error(error_text(&e));
                }
            }
        });
    }

    fn set_group_photo(&self, photo: Option<ostrich_core::group::GroupPhoto>) {
        let Some((key, info)) = self.key_and_info() else {
            return self.missing_key();
        };
        self.group_change(move |acc, chat, _| async move {
            acc.client.set_group_photo(&chat, &key, &info, photo).await?;
            Ok(None)
        });
    }

    fn new_key(&self) {
        let Some((_, info)) = self.key_and_info() else {
            return self.missing_key();
        };
        self.group_change(move |acc, chat, known| async move {
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            Ok(Some(acc.client.rotate_key(me, &chat, &info, &known).await?))
        });
    }

    fn leave_group(&self) {
        if self.state.lock().unwrap().open_chat().is_some_and(|c| c.kind == "room") {
            return self.leave_room();
        }
        let (Some(acc), Some(id)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            match acc.client.leave_group(me, &id).await {
                Ok(()) => {
                    c.close_chat();
                    c.reload_chats().await;
                }
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Groups>().set_error(t.into()));
                }
            }
        });
    }

    // --- a new group ---

    fn create_group(&self, name: String, people: String) {
        let name = name.trim().to_owned();
        let names: Vec<String> = people
            .split([',', ' ', '\n'])
            .map(|n| n.trim().trim_start_matches('@').to_owned())
            .filter(|n| !n.is_empty())
            .collect();
        let error = if name.is_empty() {
            Some("Give the group a name")
        } else if names.is_empty() {
            Some("Add at least one member")
        } else if names.len() >= MAX_MEMBERS {
            Some("A group has at most 50 members")
        } else {
            None
        };
        if let Some(e) = error {
            return self.ui(move |w| w.global::<Groups>().set_error(e.into()));
        }
        let Some(acc) = self.client() else { return };
        self.ui(|w| {
            let g = w.global::<Groups>();
            g.set_busy(true);
            g.set_error("".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            let result = c.make_group(&acc, &name, &names).await;
            let error = match result {
                Ok(id) => {
                    c.reload_chats().await;
                    c.ui(|w| w.global::<Groups>().set_overlay("".into()));
                    c.open_chat(id);
                    String::new()
                }
                Err(e) => e,
            };
            c.ui(move |w| {
                let g = w.global::<Groups>();
                g.set_busy(false);
                g.set_error(error.into());
            });
        });
    }

    async fn make_group(&self, acc: &Account, name: &str, names: &[String]) -> Result<String, String> {
        let mut users: Vec<FoundUser> = Vec::new();
        for n in names {
            let user = acc.client.find_user(n).await.map_err(|e| format!("@{n}: {}", error_text(&e)))?;
            if user.id == acc.user_id || users.iter().any(|u| u.id == user.id) {
                continue;
            }
            users.push(user);
        }
        {
            let mut s = self.state.lock().unwrap();
            if let Some(u) = users.iter().find(|u| s.known.changed(&u.id, &u.public_key, &u.signing_key)) {
                return Err(format!("@{}'s security key has changed: compare safety codes first", u.username));
            }
            for u in &users {
                s.known.remember(&u.id, &u.public_key, &u.signing_key);
            }
        }
        self.save_known();
        let me = Me {
            id: &acc.user_id,
            private_key: &acc.private_key,
        };
        let (id, key) = acc.client.create_group(me, name, &users).await.map_err(|e| error_text(&e))?;
        self.state.lock().unwrap().group_keys.entry(id.clone()).or_default().insert(1, key);
        Ok(id)
    }
}
