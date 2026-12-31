//! Groups, as the Go CLI has them: a new group, the group's menu and info
//! (members, invite link, who asks to join, rename, a new key), a member's
//! menu, opening an invite link; and checking the signed list of members.

use ostrich_core::api::{ApiError, Chat, Client};
use ostrich_core::chain::Role;
use ostrich_core::group::{GroupInfo, GroupKey};
use ostrich_core::groups::{FoundUser, GroupMember, MAX_MEMBERS, Me};
use ostrich_core::known::KnownKeys;

use super::menu::{Item, Menu, Safety};
use super::{App, error_text};
use crate::text::sanitize;

/// What a change of the group hands back: a new key, if it made one.
type Changed = Result<Option<(u32, GroupKey)>, ApiError>;

fn role_label(role: &str) -> &'static str {
    match role {
        "owner" => " · owner",
        "admin" => " · admin",
        _ => "",
    }
}

fn is_admin(chat: &Chat) -> bool {
    chat.role == "owner" || chat.role == "admin"
}

impl App {
    /// The account as the group functions take it (owned, for a task).
    fn group_me(&self) -> Option<(String, zeroize::Zeroizing<[u8; 32]>)> {
        let u = self.user.as_ref()?;
        Some((u.account.id.clone(), u.private_key.clone()))
    }

    /// Checks the group's signed list of members in the background (an
    /// admin's CLI signs a group made before it), for the banner, the
    /// group's messages and mentions.
    pub(super) fn check_group(&mut self, chat_id: &str) {
        let Some((id, key)) = self.group_me() else { return };
        let known = self.known.clone();
        let chat_id = chat_id.to_owned();
        let for_id = chat_id.clone();
        self.with_client(
            move |c| async move {
                let me = Me {
                    id: &id,
                    private_key: &key,
                };
                c.signed_members(me, &chat_id, &known).await.0
            },
            move |app, signed| {
                if let Some(c) = &mut app.chat
                    && c.id == for_id
                {
                    if !signed.listed.is_empty() {
                        c.members = signed.listed.clone();
                    }
                    c.drawn.clear();
                }
                app.signed.insert(for_id, signed);
            },
        );
    }

    /// The group's key now and its name, as this computer has them.
    fn key_and_info(&self, chat: &Chat) -> Option<(GroupKey, GroupInfo)> {
        let key = self.group_keys.get(&chat.id)?.get(&chat.key_epoch)?.clone();
        let info = ostrich_core::show::group_info(&self.me()?, chat)?;
        Some((key, info))
    }

    /// Runs a change of the group, then reloads the chats and checks the
    /// members again.
    fn group_change<F, Fut>(&mut self, chat: &Chat, done: &str, work: F)
    where
        F: FnOnce(Client, String, zeroize::Zeroizing<[u8; 32]>, Chat, KnownKeys) -> Fut,
        Fut: Future<Output = Changed> + Send + 'static,
    {
        let Some((id, key)) = self.group_me() else { return };
        let known = self.known.clone();
        let (chat, chat_id, done) = (chat.clone(), chat.id.clone(), done.to_owned());
        self.with_client(
            move |c| work(c, id, key, chat, known),
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(made) => {
                    if let Some((epoch, key)) = made {
                        app.group_keys.entry(chat_id.clone()).or_default().insert(epoch, key);
                    }
                    if !done.is_empty() {
                        app.show_toast(done, false);
                    }
                    app.load_chats();
                    app.check_group(&chat_id);
                }
            },
        );
    }

    fn missing_key(&mut self) {
        self.show_toast("The group's key has not reached this computer yet", true);
    }

    // --- a new group ---

    pub(super) fn new_group(&mut self) {
        self.open_prompt("New group", "Name", "", 64, |app, name| {
            let hint = format!(
                "Their exact @usernames, up to {}. The group's name and messages are end-to-end encrypted.",
                MAX_MEMBERS - 1
            );
            app.open_prompt(&format!("Members of {name}"), "@alice @bob", &hint, 1200, move |app, people| {
                app.create_group(name, &people)
            });
        });
    }

    fn create_group(&mut self, name: String, people: &str) {
        let own = self.user.as_ref().map(|u| u.account.username.to_lowercase()).unwrap_or_default();
        let mut wanted: Vec<String> = Vec::new();
        for n in people.split([' ', ',', '\n']) {
            let n = super::auth::clean_username(n);
            if !n.is_empty() && n.to_lowercase() != own && !wanted.iter().any(|w| w.eq_ignore_ascii_case(&n)) {
                wanted.push(n);
            }
        }
        if wanted.is_empty() {
            return self.show_toast("Add at least one member", true);
        }
        if wanted.len() >= MAX_MEMBERS {
            return self.show_toast(format!("A group can have up to {MAX_MEMBERS} members"), true);
        }
        let Some((id, key)) = self.group_me() else { return };
        let known = self.known.clone();
        self.show_toast("Making the group…", false);
        self.with_client(
            move |c| async move {
                let mut users: Vec<FoundUser> = Vec::new();
                for n in &wanted {
                    let user = c.find_user(n).await.map_err(|e| format!("@{n}: {}", error_text(&e)))?;
                    if user.id != id && !users.iter().any(|u| u.id == user.id) {
                        users.push(user);
                    }
                }
                if let Some(u) = users.iter().find(|u| known.changed(&u.id, &u.public_key, &u.signing_key)) {
                    return Err(format!(
                        "@{}'s security key has changed: compare safety codes first",
                        sanitize(&u.username)
                    ));
                }
                let me = Me {
                    id: &id,
                    private_key: &key,
                };
                let (chat_id, group_key) = c.create_group(me, &name, &users).await.map_err(|e| error_text(&e))?;
                let chats = c.chats().await.map_err(|e| error_text(&e))?;
                Ok((users, chat_id, group_key, chats))
            },
            |app, result| match result {
                Err(e) => app.show_toast(e, true),
                Ok((users, chat_id, group_key, chats)) => {
                    let mut added = false;
                    for u in &users {
                        added |= app.known.remember(&u.id, &u.public_key, &u.signing_key);
                    }
                    if added {
                        crate::known::save(app.own_id(), &app.known);
                    }
                    app.group_keys.entry(chat_id.clone()).or_default().insert(1, group_key);
                    app.toast = None;
                    app.set_chats(chats);
                    if let Some(chat) = app.chat_by_id(&chat_id).cloned() {
                        app.open_chat(&chat);
                    }
                }
            },
        );
    }

    // --- the group's menu ---

    /// A group's actions, from the list or the chat (before the common ones).
    pub(super) fn group_items(&self, chat: &Chat) -> Vec<Item> {
        let mut items = Vec::new();
        let c = chat.clone();
        items.push(Item::new("Group info", move |app| app.open_group_info(&c)).key("i"));
        items
    }

    /// Leaving and deleting, at the end of a group's menus.
    pub(super) fn group_leave_items(&self, chat: &Chat) -> Vec<Item> {
        let mut items = Vec::new();
        let id = chat.id.clone();
        items.push(Item::new("Leave group", move |app| app.leave_group(&id)).danger("Leave the group?"));
        if chat.role == "owner" {
            let id = chat.id.clone();
            items.push(Item::new("Delete group", move |app| app.remove_chat(&id, true)).danger("Delete the group for everyone?"));
        }
        items
    }

    fn leave_group(&mut self, chat_id: &str) {
        let Some((id, key)) = self.group_me() else { return };
        let (chat_id, gone) = (chat_id.to_owned(), chat_id.to_owned());
        self.with_client(
            move |c| async move {
                let me = Me {
                    id: &id,
                    private_key: &key,
                };
                c.leave_group(me, &chat_id).await
            },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(()) => {
                    app.chats.retain(|c| c.id != gone);
                    if app.chat.as_ref().is_some_and(|c| c.id == gone) {
                        app.close_chat();
                    }
                    app.drafts.remove(&gone);
                    app.forget_cached(&gone);
                    app.signed.remove(&gone);
                    app.select_chat(None);
                    app.show_toast("You left the group", false);
                    app.load_chats();
                }
            },
        );
    }

    // --- the group's info ---

    /// The members and what an admin can do, in a menu over the chat
    /// (opened first if it is not).
    pub(super) fn open_group_info(&mut self, chat: &Chat) {
        if self.chat.as_ref().is_none_or(|c| c.id != chat.id) {
            self.open_chat(chat);
        }
        self.check_group(&chat.id);
        let menu = self.group_info_menu(chat);
        self.open_menu(menu);
    }

    fn group_info_menu(&self, chat: &Chat) -> Menu {
        let name = self.chat_name(chat);
        let mut title = format!("{name} · {} of {MAX_MEMBERS} members", chat.member_count);
        if self.distrusted.contains(&chat.id) {
            title.push_str(" · ! a key came from a changed account key: compare safety codes");
        }
        let signed = self.signed.get(&chat.id);
        if let Some(g) = signed {
            let (trouble, danger) = g.trouble();
            if !trouble.is_empty() {
                title.push_str(if danger { " · ! " } else { " · " });
                title.push_str(&trouble);
            }
        }
        let mut items: Vec<Item> = Vec::new();
        let mut add = |section: &str, mut item: Item| {
            item.section = section.to_owned();
            items.push(item);
        };
        if is_admin(chat) {
            if (chat.member_count as usize) < MAX_MEMBERS {
                let c = chat.clone();
                add(
                    "Group",
                    Item::new("Add a member…", move |app| {
                        let title = format!("Add to {}", app.chat_name(&c));
                        app.open_prompt(&title, "@username", "", 33, move |app, name| app.add_member(&c, &name));
                    }),
                );
            }
            let c = chat.clone();
            add("Group", Item::new("Invite link…", move |app| app.invite_menu(&c)));
            let requests = if chat.join_requests > 0 {
                format!("Asking to join ({})", chat.join_requests)
            } else {
                "Asking to join".into()
            };
            let c = chat.clone();
            add("Group", Item::new(requests, move |app| app.requests_menu(&c)));
            let c = chat.clone();
            add(
                "Group",
                Item::new("Rename…", move |app| {
                    let current = app.chat_name(&c);
                    app.open_prompt("Rename the group", "Name", "", 64, move |app, name| app.rename_group(&c, &name));
                    if let Some(p) = &mut app.prompt {
                        p.input.set(&current);
                    }
                }),
            );
            let c = chat.clone();
            add("Group", Item::new("Change the group key", move |app| app.rotate_key(&c)));
        }
        let members: Vec<GroupMember> = match (signed, &self.chat) {
            (Some(g), _) if !g.listed.is_empty() => g.listed.clone(),
            (_, Some(c)) if c.id == chat.id => c.members.clone(),
            _ => Vec::new(),
        };
        if members.is_empty() {
            let c = chat.clone();
            add("Members", Item::new("Loading members…", move |app| app.open_group_info(&c)));
        }
        let own = self.own_id().to_owned();
        for m in members {
            let mut label = format!("@{}{}", sanitize(&m.user.username), role_label(&m.role));
            let mut online = String::new();
            if m.user.id == own {
                label.push_str(" (you)");
            } else if self.conn == super::Conn::Online && self.presence.get(&m.user.id).map_or(m.online, |p| p.0) {
                online = "online".into();
            }
            let c = chat.clone();
            let me = m.user.id == own;
            add(
                "Members",
                Item::new(label, move |app| {
                    let menu = if me { app.group_info_menu(&c) } else { app.member_menu(&c, &m) };
                    app.open_menu(menu);
                })
                .key(&online),
            );
        }
        for item in self.group_leave_items(chat) {
            add("Leave", item);
        }
        Menu::new(title, items)
    }

    fn member_menu(&self, chat: &Chat, member: &GroupMember) -> Menu {
        let name = sanitize(&member.user.username);
        let mut items = Vec::new();
        let username = member.user.username.clone();
        items.push(Item::new(format!("Message @{name}"), move |app| app.message_member(&username)));
        if !member.user.public_key.is_empty() {
            let u = member.user.clone();
            items.push(Item::new("Safety code", move |app| {
                app.safety = Some(Safety {
                    user_id: u.id,
                    username: u.username,
                    public_key: u.public_key,
                    signing_key: u.signing_key,
                });
            }));
        }
        if chat.role == "owner" && member.role != "owner" {
            let (role, label) = if member.role == "admin" {
                (Role::Member, "Remove admin")
            } else {
                (Role::Admin, "Make admin")
            };
            let (c, m) = (chat.clone(), member.user.id.clone());
            items.push(Item::new(label, move |app| app.set_role(&c, &m, role)));
        }
        if chat.role == "owner" && member.role != "owner" || chat.role == "admin" && member.role == "member" {
            let (c, m) = (chat.clone(), member.user.id.clone());
            items.push(Item::new("Remove from the group", move |app| app.remove_member(&c, &m)).danger(&format!("Remove @{name}?")));
        }
        let c = chat.clone();
        items.push(Item::new("Back", move |app| {
            let menu = app.group_info_menu(&c);
            app.open_menu(menu);
        }));
        Menu::new(format!("@{name}{}", role_label(&member.role)), items)
    }

    /// Opens (or starts) the direct chat with someone.
    pub(super) fn message_member(&mut self, username: &str) {
        if let Some(chat) = self
            .chats
            .iter()
            .find(|c| c.kind == "direct" && c.username.eq_ignore_ascii_case(username))
            .cloned()
        {
            return self.open_chat(&chat);
        }
        self.start_chat(username.to_owned());
    }

    // --- changes ---

    fn add_member(&mut self, chat: &Chat, username: &str) {
        let username = super::auth::clean_username(username);
        if username.is_empty() {
            return;
        }
        let Some((key, _)) = self.key_and_info(chat) else {
            return self.missing_key();
        };
        let done = format!("@{} added", sanitize(&username));
        self.group_change(chat, &done, move |c, id, private, chat, known| async move {
            let user = c.find_user(&username).await?;
            let me = Me {
                id: &id,
                private_key: &private,
            };
            c.add_member(me, &chat, &key, &user, &known).await?;
            Ok(None)
        });
    }

    fn set_role(&mut self, chat: &Chat, member_id: &str, role: Role) {
        let member_id = member_id.to_owned();
        let done = if role == Role::Admin {
            "Made an admin"
        } else {
            "No longer an admin"
        };
        self.group_change(chat, done, move |c, id, private, chat, known| async move {
            let me = Me {
                id: &id,
                private_key: &private,
            };
            c.set_member_role(me, &chat.id, &member_id, role, &known).await?;
            Ok(None)
        });
    }

    fn remove_member(&mut self, chat: &Chat, member_id: &str) {
        let Some((_, info)) = self.key_and_info(chat) else {
            return self.missing_key();
        };
        let member_id = member_id.to_owned();
        self.group_change(
            chat,
            "Removed. The group has a new key.",
            move |c, id, private, chat, known| async move {
                let me = Me {
                    id: &id,
                    private_key: &private,
                };
                Ok(Some(c.remove_member(me, &chat, &info, &member_id, &known).await?))
            },
        );
    }

    fn rename_group(&mut self, chat: &Chat, name: &str) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let Some((key, info)) = self.key_and_info(chat) else {
            return self.missing_key();
        };
        self.group_change(chat, "Renamed", move |c, _, _, chat, _| async move {
            c.rename_group(&chat, &key, &info, &name).await?;
            Ok(None)
        });
    }

    fn rotate_key(&mut self, chat: &Chat) {
        let Some((_, info)) = self.key_and_info(chat) else {
            return self.missing_key();
        };
        self.group_change(chat, "The group has a new key", move |c, id, private, chat, known| async move {
            let me = Me {
                id: &id,
                private_key: &private,
            };
            Ok(Some(c.rotate_key(me, &chat, &info, &known).await?))
        });
    }

    // --- the invite link ---

    fn invite_link(token: &str) -> String {
        format!("{}/chats/join/{token}", crate::server::web_url())
    }

    fn invite_menu(&mut self, chat: &Chat) {
        let id = chat.id.clone();
        let chat = chat.clone();
        self.with_client(
            move |c| async move { c.invite(&id).await },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(invite) => {
                    let menu = app.invite_menu_for(&chat, invite);
                    app.open_menu(menu);
                }
            },
        );
    }

    fn invite_menu_for(&self, chat: &Chat, invite: Option<String>) -> Menu {
        let c = chat.clone();
        let make = move |label: &str| Item::new(label, move |app: &mut App| app.change_invite(&c, true));
        let Some(token) = invite else {
            return Menu::new(
                "No invite link yet. Whoever opens one asks to join; an admin lets them in.",
                vec![make("Make an invite link")],
            );
        };
        let link = Self::invite_link(&token);
        let (copy, show) = (link.clone(), link.clone());
        let title = format!("Invite to {}", self.chat_name(chat));
        let c = chat.clone();
        Menu::new(
            link.clone(),
            vec![
                Item::new("Copy the link", move |app| {
                    if app.copy_text(&copy) {
                        app.show_toast("Copied", false);
                    } else {
                        app.show_toast("Couldn't copy", true);
                    }
                }),
                Item::new("Show its QR code", move |app| app.qr = Some((title, show))),
                make("New link (the old one stops working)"),
                Item::new("Remove the link", move |app| app.change_invite(&c, false)).danger("Remove? It stops working"),
            ],
        )
    }

    fn change_invite(&mut self, chat: &Chat, renew: bool) {
        let id = chat.id.clone();
        let chat = chat.clone();
        self.with_client(
            move |c| async move {
                if renew {
                    c.make_invite(&id).await.map(Some)
                } else {
                    c.remove_invite(&id).await.map(|_| None)
                }
            },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(invite) => {
                    let menu = app.invite_menu_for(&chat, invite);
                    app.open_menu(menu);
                }
            },
        );
    }

    /// Who asks to join; letting someone in hands them the key.
    fn requests_menu(&mut self, chat: &Chat) {
        let id = chat.id.clone();
        let chat = chat.clone();
        self.with_client(
            move |c| async move { c.join_requests(&id).await },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(requests) => {
                    let mut items = Vec::new();
                    for r in requests {
                        let name = sanitize(&r.user.username);
                        let c = chat.clone();
                        items.push(Item::new(format!("@{name}"), move |app| {
                            let (let_in, decline) = (c.clone(), c.clone());
                            let (user, user_id) = (r.user.clone(), r.user.id.clone());
                            let declined = format!("@{name} declined");
                            app.open_menu(Menu::new(
                                format!("@{name} asks to join"),
                                vec![
                                    Item::new("Let in", move |app| app.let_in(&let_in, user)),
                                    Item::new("Decline", move |app| {
                                        app.group_change(&decline, &declined, move |c, _, _, chat, _| async move {
                                            c.decline_join_request(&chat.id, &user_id).await?;
                                            Ok(None)
                                        })
                                    })
                                    .danger("Decline the request?"),
                                ],
                            ));
                        }));
                    }
                    if items.is_empty() {
                        items.push(Item::new("Nobody is asking", |_| {}));
                    }
                    let title = format!("Asking to join {}", app.chat_name(&chat));
                    app.open_menu(Menu::new(title, items));
                }
            },
        );
    }

    /// Adds someone who asked, with the group's key wrapped for them.
    fn let_in(&mut self, chat: &Chat, user: FoundUser) {
        let Some((key, _)) = self.key_and_info(chat) else {
            return self.missing_key();
        };
        if self.known.changed(&user.id, &user.public_key, &user.signing_key) {
            return self.show_toast(
                format!(
                    "@{}'s security key has changed: compare safety codes first",
                    sanitize(&user.username)
                ),
                true,
            );
        }
        let done = format!("@{} let in", sanitize(&user.username));
        self.group_change(chat, &done, move |c, id, private, chat, known| async move {
            let me = Me {
                id: &id,
                private_key: &private,
            };
            c.add_member(me, &chat, &key, &user, &known).await?;
            Ok(None)
        });
    }

    // --- opening an invite ---

    /// A pasted invite link: ask to join, or take the request back.
    pub(super) fn open_invite(&mut self, token: String) {
        let t = token.clone();
        self.with_client(
            move |c| async move { c.invite_info(&t).await },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(info) => {
                    if info.status == "member"
                        && let Some(chat) = info.chat_id.as_deref().and_then(|id| app.chat_by_id(id)).cloned()
                    {
                        return app.open_chat(&chat);
                    }
                    let mut title = match &info.invited_by {
                        Some(by) => format!("@{} invites you to a group of {} members", sanitize(by), info.member_count),
                        None => format!("An invite to a group of {} members", info.member_count),
                    };
                    title.push_str(". Its name and messages show once an admin lets you in.");
                    let item = if info.status == "requested" {
                        Item::new("Take the request back", move |app| {
                            app.join_action(token, false);
                        })
                    } else {
                        Item::new("Ask to join", move |app| app.join_action(token, true))
                    };
                    app.open_menu(Menu::new(title, vec![item]));
                }
            },
        );
    }

    fn join_action(&mut self, token: String, ask: bool) {
        self.with_client(
            move |c| async move {
                if ask {
                    c.request_to_join(&token).await
                } else {
                    c.cancel_join_request(&token).await
                }
            },
            move |app, result| match result {
                Err(e) => app.fail(&e),
                Ok(()) => app.show_toast(if ask { "Asked: an admin lets you in" } else { "Request taken back" }, false),
            },
        );
    }
}
