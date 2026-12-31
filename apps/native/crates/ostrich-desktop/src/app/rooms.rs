//! Anonymous rooms (core rooms.rs): the list, entering under a name, who is
//! in the open room, leaving it, and reporting a message. Inside, a room is
//! a chat like a group's, where the user is their persona.

use ostrich_core::rooms::persona_tag;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Controller, error_text};
use crate::{Groups, MemberItem, RoomItem, Rooms};

impl Controller {
    pub(super) fn wire_rooms(&self, w: &crate::AppWindow) {
        let r = w.global::<Rooms>();
        let c = self.clone();
        r.on_open(move || c.load_rooms());
        let c = self.clone();
        r.on_reroll(move || c.reroll_nickname());
        let c = self.clone();
        r.on_join(move |id, nickname| c.join_room(id.to_string(), nickname.to_string()));
    }

    fn rooms_error(&self, text: String) {
        self.ui(move |w| {
            let r = w.global::<Rooms>();
            r.set_error(text.into());
            r.set_busy(false);
        });
    }

    fn load_rooms(&self) {
        let Some(acc) = self.client() else { return };
        self.ui(|w| {
            let r = w.global::<Rooms>();
            r.set_error("".into());
            r.set_entering("".into());
        });
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.rooms().await {
                Ok(list) => {
                    let items: Vec<RoomItem> = list
                        .rooms
                        .iter()
                        .map(|r| RoomItem {
                            id: r.id.clone().into(),
                            name: if r.name.is_empty() {
                                format!("room_{:02}", r.room_number)
                            } else {
                                r.name.clone()
                            }
                            .into(),
                            count: format!("{}/{}", r.member_count, r.capacity).into(),
                            fill: if r.capacity > 0 {
                                r.member_count as f32 / r.capacity as f32
                            } else {
                                0.0
                            },
                            joined: r.joined,
                            full: r.full(),
                        })
                        .collect();
                    let nickname = if list.last_nickname.is_empty() {
                        list.random_nickname
                    } else {
                        list.last_nickname
                    };
                    c.ui(move |w| {
                        let r = w.global::<Rooms>();
                        r.set_list(ModelRc::new(VecModel::from(items)));
                        r.set_nickname(nickname.into());
                    });
                }
                Err(e) => c.rooms_error(error_text(&e)),
            }
        });
    }

    fn reroll_nickname(&self) {
        let Some(acc) = self.client() else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.random_nickname().await {
                Ok(name) => c.ui(move |w| w.global::<Rooms>().set_nickname(name.into())),
                Err(e) => c.rooms_error(error_text(&e)),
            }
        });
    }

    fn join_room(&self, room_id: String, nickname: String) {
        let Some(acc) = self.client() else { return };
        // Already in it: opened.
        let joined = self.state.lock().unwrap().chats.iter().any(|c| c.id == room_id);
        if joined {
            self.ui(|w| w.global::<Groups>().set_overlay("".into()));
            return self.open_chat(room_id);
        }
        self.ui(|w| {
            let r = w.global::<Rooms>();
            r.set_error("".into());
            r.set_busy(true);
        });
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.join_room(&room_id, nickname.trim()).await {
                Ok(joined) => {
                    c.reload_chats().await;
                    // Entered while opened with the duress PIN: it stays shown then.
                    c.show_in_duress(&joined.chat_id);
                    c.ui(|w| {
                        w.global::<Rooms>().set_busy(false);
                        w.global::<Groups>().set_overlay("".into());
                    });
                    c.open_chat(joined.chat_id);
                }
                Err(e) => c.rooms_error(error_text(&e)),
            }
        });
    }

    /// The room's panel: who is in it (names and tags).
    pub(super) fn render_room_panel(&self) {
        let (Some(acc), Some(chat)) = (self.client(), self.state.lock().unwrap().open_chat().cloned()) else {
            return;
        };
        let c = self.clone();
        self.ui({
            let name = chat.room_name();
            move |w| {
                let g = w.global::<Groups>();
                g.set_group_name(name.into());
                g.set_members(ModelRc::default());
                g.set_can_manage(false);
            }
        });
        self.rt.spawn(async move {
            match acc.client.group_members(&chat.id).await {
                Ok(list) => {
                    let me = chat.own_id(&acc.user_id).to_owned();
                    let items: Vec<MemberItem> = list
                        .iter()
                        .map(|m| MemberItem {
                            id: m.user.id.clone().into(),
                            name: format!("{} #{}", m.user.username, persona_tag(&m.user.id)).into(),
                            role: "member".into(),
                            me: m.user.id == me,
                            online: m.online,
                            initial: crate::view::initial_of(&m.user.username).into(),
                            ..Default::default()
                        })
                        .collect();
                    c.ui(move |w| w.global::<Groups>().set_members(ModelRc::new(VecModel::from(items))));
                }
                Err(e) => {
                    let t = error_text(&e);
                    c.ui(move |w| w.global::<Groups>().set_error(t.into()));
                }
            }
        });
    }

    /// What the user wrote stays, under the name they had.
    pub(super) fn leave_room(&self) {
        let (Some(acc), Some(id)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.leave_room(&id).await {
                Ok(()) => {
                    c.ui(|w| w.global::<Groups>().set_overlay("".into()));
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

    /// Someone else's message in a room; three reports remove it.
    pub(super) fn report(&self, message_id: &str) {
        let (Some(acc), Some(id)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
            return;
        };
        let message_id = message_id.to_owned();
        let c = self.clone();
        self.rt.spawn(async move {
            let text = match acc.client.report_room_message(&id, &message_id).await {
                Ok(true) => "Reported: the message was removed".to_owned(),
                Ok(false) => "Reported. Three reports remove a message".to_owned(),
                Err(e) => error_text(&e),
            };
            c.ui(move |w| w.set_status(text.into()));
        });
    }
}
