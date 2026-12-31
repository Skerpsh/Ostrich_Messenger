//! Invite links to groups, as the apps have them: an admin makes one (a new
//! one stops the old), copies it or shows its QR code; whoever opens it asks
//! to join, and an admin lets them in from the group's panel (adding them,
//! with the group's key wrapped for them) or declines. Links come from the
//! search box (pasted) and from ostrich:// links.

use std::sync::Arc;

use ostrich_core::api::{self, ApiError};
use ostrich_core::groups::{MAX_MEMBERS, Me};
use slint::{ComponentHandle as _, Image, ModelRc, VecModel};

use super::{Controller, error_text};
use crate::{AppWindow, Groups, Join, MemberItem};

/// A link into Ostrich: an invite to a group, or a user's profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Join(String),
    User(String),
}

/// Any address ending in /chats/join/… or /chats/u/… (also another device's
/// web address, or ostrich://chats/…), as the apps read them.
pub fn parse_link(text: &str) -> Option<Link> {
    let value = text.trim().trim_end_matches('/');
    let (head, last) = value.rsplit_once('/')?;
    let ok = |s: &str, min: usize, max: usize, extra: &[u8]| {
        (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
    };
    if head.ends_with("/chats/join") || head == "ostrich://chats/join" || head == "chats/join" {
        return ok(last, 16, 64, b"_-").then(|| Link::Join(last.to_owned()));
    }
    if head.ends_with("/chats/u") || head == "ostrich://chats/u" || head == "chats/u" {
        let name = last.replace("%2E", ".").replace("%2e", ".");
        return ok(&name, 3, 32, b"_.-").then_some(Link::User(name));
    }
    None
}

/// The web address of an invite: Ostrich's site for the default server, the
/// server's own address for another one (as the apps make it).
pub fn invite_link(server: &str, token: &str) -> String {
    format!("{}/chats/join/{token}", web_url(server))
}

/// One's profile link: opened or scanned, it starts a chat.
pub fn profile_link(server: &str, username: &str) -> String {
    let name: String = username
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{}/chats/u/{name}", web_url(server))
}

fn web_url(server: &str) -> &str {
    let server = server.trim_end_matches('/');
    if server == api::DEFAULT_SERVER {
        api::DEFAULT_SERVER
    } else {
        server
    }
}

impl Controller {
    pub(super) fn wire_invites(&self, w: &AppWindow) {
        let g = w.global::<Groups>();
        let c = self.clone();
        g.on_make_invite(move || c.change_invite(true));
        let c = self.clone();
        g.on_remove_invite(move || c.change_invite(false));
        let c = self.clone();
        g.on_copy_invite(move || {
            if let Some(w) = c.window.upgrade() {
                let link = w.global::<Groups>().get_invite().to_string();
                c.copy(link);
                w.global::<Groups>().set_invite_copied(true);
            }
        });
        let c = self.clone();
        g.on_let_in(move |id| c.let_in(id.to_string()));
        let c = self.clone();
        g.on_decline(move |id| c.decline(id.to_string()));
        let j = w.global::<Join>();
        let c = self.clone();
        j.on_ask(move || c.join_action(true));
        let c = self.clone();
        j.on_cancel(move || c.join_action(false));
        let c = self.clone();
        j.on_open_group(move || {
            let id = c.window.upgrade().map(|w| w.global::<Join>().get_chat_id().to_string());
            if let Some(id) = id.filter(|id| !id.is_empty()) {
                c.ui(|w| w.global::<Groups>().set_overlay("".into()));
                c.open_chat(id);
            }
        });
    }

    /// The open group's invite link and who asks to join (admins).
    pub(super) fn load_invites(&self) {
        let (acc, chat_id, admin) = {
            let s = self.state.lock().unwrap();
            let Some(chat) = s.open_chat() else { return };
            (
                s.account.clone(),
                chat.id.clone(),
                chat.kind == "group" && (chat.role == "owner" || chat.role == "admin"),
            )
        };
        self.ui(move |w| {
            let g = w.global::<Groups>();
            g.set_invite_loading(admin);
            g.set_invite("".into());
            g.set_invite_copied(false);
            g.set_invite_qr_shown(false);
            g.set_requests(ModelRc::default());
        });
        let (Some(acc), true) = (acc, admin) else { return };
        let c = self.clone();
        self.rt.spawn(async move {
            let invite = acc.client.invite(&chat_id).await.ok().flatten();
            let requests = acc.client.join_requests(&chat_id).await.unwrap_or_default();
            c.show_invites(&chat_id, invite, requests);
        });
    }

    fn show_invites(&self, chat_id: &str, invite: Option<String>, requests: Vec<ostrich_core::groups::JoinRequest>) {
        if self.state.lock().unwrap().open.as_deref() != Some(chat_id) {
            return;
        }
        self.state.lock().unwrap().join_requests = requests.iter().map(|r| r.user.clone()).collect();
        let link = invite.map(|t| invite_link(&self.server, &t)).unwrap_or_default();
        let qr = (!link.is_empty()).then(|| super::devices::qr_image(&link)).flatten();
        let items: Vec<MemberItem> = requests
            .into_iter()
            .map(|r| MemberItem {
                id: r.user.id.into(),
                name: r.user.username.into(),
                role: "".into(),
                me: false,
                online: false,
            })
            .collect();
        self.ui(move |w| {
            let g = w.global::<Groups>();
            g.set_invite_loading(false);
            g.set_invite(link.into());
            g.set_invite_copied(false);
            if let Some(qr) = qr {
                g.set_invite_qr(Image::from_rgba8(qr));
            }
            g.set_requests(ModelRc::new(VecModel::from(items)));
            g.set_max_members(MAX_MEMBERS as i32);
        });
    }

    /// A new link, or none.
    fn change_invite(&self, make: bool) {
        let (Some(acc), Some(chat_id)) = ({
            let s = self.state.lock().unwrap();
            (s.account.clone(), s.open.clone())
        }) else {
            return;
        };
        self.ui(|w| w.global::<Groups>().set_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            let result = if make {
                acc.client.make_invite(&chat_id).await.map(drop)
            } else {
                acc.client.remove_invite(&chat_id).await
            };
            c.invite_done(result);
            c.load_invites();
        });
    }

    fn invite_done(&self, result: Result<(), ApiError>) {
        let error = result.err().map(|e| error_text(&e)).unwrap_or_default();
        self.ui(move |w| {
            let g = w.global::<Groups>();
            g.set_busy(false);
            g.set_error(error.into());
        });
    }

    /// Lets someone who asked in: adds them, with the group's key.
    fn let_in(&self, user_id: String) {
        let user = self.state.lock().unwrap().join_requests.iter().find(|u| u.id == user_id).cloned();
        let Some(user) = user else { return };
        let Some((key, _)) = self.key_and_info() else {
            return self.missing_key();
        };
        let c = self.clone();
        self.group_change(move |acc: Arc<super::Account>, chat, known| async move {
            let me = Me {
                id: &acc.user_id,
                private_key: &acc.private_key,
            };
            acc.client.add_member(me, &chat, &key, &user, &known).await?;
            c.load_invites();
            Ok(None)
        });
    }

    fn decline(&self, user_id: String) {
        let (Some(acc), Some(chat_id)) = ({
            let s = self.state.lock().unwrap();
            (s.account.clone(), s.open.clone())
        }) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            let result = acc.client.decline_join_request(&chat_id, &user_id).await;
            c.invite_done(result);
            c.load_invites();
            c.reload_chats().await;
        });
    }

    /// Links from the command line or from another copy of the app: the
    /// window comes up, and a link opens once the chats show.
    pub fn open_links(&self, links: Vec<String>) {
        let c = self.clone();
        self.ui(move |w| {
            let _ = w.show();
            w.window().set_minimized(false);
            let link = links.iter().rev().find_map(|l| parse_link(l));
            if link.is_some() {
                c.state.lock().unwrap().pending_link = link;
            }
            c.take_pending_link(w);
        });
    }

    /// Opens the link that waited, once the chats show.
    pub(super) fn take_pending_link(&self, w: &AppWindow) {
        if w.get_screen() != "chats" {
            return;
        }
        let link = {
            let mut s = self.state.lock().unwrap();
            if s.account.is_none() {
                return;
            }
            s.pending_link.take()
        };
        if let Some(link) = link {
            self.open_link(link);
        }
    }

    /// Opens a link into Ostrich: an invite shows what it is about, a
    /// profile opens the chat with that user (one's own, Saved messages).
    pub(super) fn open_link(&self, link: Link) {
        match link {
            Link::User(name) => {
                let c = self.clone();
                self.ui(move |w| {
                    if w.get_username().eq_ignore_ascii_case(&name) {
                        c.open_saved()
                    } else {
                        c.new_chat(name)
                    }
                });
            }
            Link::Join(token) => {
                self.state.lock().unwrap().invite_token = Some(token);
                self.ui(|w| {
                    let j = w.global::<Join>();
                    j.set_status("loading".into());
                    j.set_error("".into());
                    j.set_chat_id("".into());
                    w.global::<Groups>().set_overlay("join".into());
                });
                self.load_join();
            }
        }
    }

    fn load_join(&self) {
        let (Some(acc), Some(token)) = ({
            let s = self.state.lock().unwrap();
            (s.account.clone(), s.invite_token.clone())
        }) else {
            return;
        };
        let c = self.clone();
        self.rt.spawn(async move {
            match acc.client.invite_info(&token).await {
                Ok(info) => {
                    let title = match &info.invited_by {
                        Some(by) => format!("@{by} invites you to a group"),
                        None => "An invite to a group".to_owned(),
                    };
                    let text = format!(
                        "{} {}. Its name and messages are end-to-end encrypted: you see them once an admin lets you in.",
                        info.member_count,
                        if info.member_count == 1 { "member" } else { "members" }
                    );
                    c.ui(move |w| {
                        let j = w.global::<Join>();
                        j.set_busy(false);
                        j.set_title(title.into());
                        j.set_text(text.into());
                        j.set_status(info.status.into());
                        j.set_chat_id(info.chat_id.unwrap_or_default().into());
                    });
                }
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| {
                        let j = w.global::<Join>();
                        j.set_busy(false);
                        j.set_status("error".into());
                        j.set_error(text.into());
                    });
                }
            }
        });
    }

    /// Asks to join, or takes the request back.
    fn join_action(&self, ask: bool) {
        let (Some(acc), Some(token)) = ({
            let s = self.state.lock().unwrap();
            (s.account.clone(), s.invite_token.clone())
        }) else {
            return;
        };
        self.ui(|w| w.global::<Join>().set_busy(true));
        let c = self.clone();
        self.rt.spawn(async move {
            let result = if ask {
                acc.client.request_to_join(&token).await
            } else {
                acc.client.cancel_join_request(&token).await
            };
            match result {
                Ok(()) => c.load_join(),
                Err(e) => {
                    let text = error_text(&e);
                    c.ui(move |w| {
                        let j = w.global::<Join>();
                        j.set_busy(false);
                        j.set_error(text.into());
                    });
                }
            }
        });
    }

    /// The chats changed (someone was let in, or a request came): the
    /// panels that show it follow.
    pub(super) fn invites_changed(&self) {
        let c = self.clone();
        self.ui(move |w| match w.global::<Groups>().get_overlay().as_str() {
            "join" => c.load_join(),
            "group" => c.load_invites(),
            _ => {}
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let token = "AbCdEfGh12345678_-xy";
        assert_eq!(
            parse_link(&format!("https://ostrich-messenger.online/chats/join/{token}")),
            Some(Link::Join(token.into()))
        );
        assert_eq!(
            parse_link(&format!("ostrich://chats/join/{token}/")),
            Some(Link::Join(token.into()))
        );
        assert_eq!(parse_link("ostrich://chats/u/anna_2"), Some(Link::User("anna_2".into())));
        assert_eq!(parse_link("http://192.168.1.5:8081/chats/u/a.b"), Some(Link::User("a.b".into())));
        assert_eq!(parse_link("ostrich://chats/join/short"), None);
        assert_eq!(parse_link("anna"), None);
        assert_eq!(parse_link("https://example.com/other/u/anna"), None);
        assert_eq!(
            invite_link("https://ostrich-messenger.online/", "t"),
            "https://ostrich-messenger.online/chats/join/t"
        );
        assert_eq!(invite_link("http://localhost:3000", "t"), "http://localhost:3000/chats/join/t");
        assert_eq!(
            profile_link("https://ostrich-messenger.online", "anna.b"),
            "https://ostrich-messenger.online/chats/u/anna.b"
        );
        let own = profile_link("https://ostrich-messenger.online", "anna_2");
        assert_eq!(parse_link(&own), Some(Link::User("anna_2".into())));
    }
}
