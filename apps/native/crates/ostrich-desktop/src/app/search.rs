//! Search: the chat list narrows to the chats whose name matches, and the
//! messages this device keeps (cache.rs) are decrypted and searched, as in
//! the apps; the server cannot search what it cannot read.

use std::time::Duration;

use ostrich_core::api::{Chat, Message};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::Controller;
use crate::view;
use crate::{Find, MatchItem};

const MAX_RESULTS: usize = 50;
const DELAY: Duration = Duration::from_millis(250);

/// A piece of the text around the match, on one line.
fn snippet(text: &str, needle: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = line.to_lowercase();
    match lower.find(needle) {
        // Byte offsets of the lower-case text match the original only for
        // most scripts; fall back to the start if they do not line up.
        Some(at) if at > 40 && line.is_char_boundary(at) => {
            let start = line[..at].char_indices().rev().nth(39).map(|(i, _)| i).unwrap_or(0);
            format!("…{}", &line[start..])
        }
        _ => line,
    }
}

impl Controller {
    pub(super) fn wire_search(&self, w: &crate::AppWindow) {
        let c = self.clone();
        w.on_search_edited(move |text| c.search(text.to_string()));
        let c = self.clone();
        w.global::<Find>().on_open(move |chat, message| {
            c.ui(|w| w.set_search("".into()));
            c.search(String::new());
            c.state.lock().unwrap().focus = Some((message.to_string(), 0));
            c.open_chat(chat.to_string());
        });
    }

    /// The chat names matching `query` (lower case), "" for all.
    pub(super) fn query(&self) -> String {
        self.state.lock().unwrap().query.clone()
    }

    pub(super) fn search(&self, text: String) {
        let needle = text.trim().trim_start_matches('@').to_lowercase();
        let generation = {
            let mut s = self.state.lock().unwrap();
            s.query = needle.clone();
            s.search_generation += 1;
            s.search_generation
        };
        self.render_chats();
        if needle.chars().count() < 2 {
            self.ui(|w| w.global::<Find>().set_matches(ModelRc::default()));
            return;
        }
        let c = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(DELAY).await;
            if c.state.lock().unwrap().search_generation != generation {
                return;
            }
            let c2 = c.clone();
            let Ok(found) = tokio::task::spawn_blocking(move || c2.find_messages(&needle)).await else {
                return;
            };
            if c.state.lock().unwrap().search_generation != generation {
                return;
            }
            c.ui(move |w| w.global::<Find>().set_matches(ModelRc::new(VecModel::from(found))));
        });
    }

    fn find_messages(&self, needle: &str) -> Vec<MatchItem> {
        let filter = self.shown_filter();
        let (chats, open, open_messages): (Vec<Chat>, Option<String>, Vec<Message>) = {
            let s = self.state.lock().unwrap();
            let shown = s
                .chats
                .iter()
                .filter(|c| filter.as_ref().is_none_or(|d| d.shows(&c.id)))
                .cloned()
                .collect();
            (shown, s.open.clone(), s.messages.clone())
        };
        // Read without holding the state: the files take a moment.
        let saved: Vec<(Chat, Vec<Message>)> = chats
            .into_iter()
            .map(|chat| {
                let messages = if open.as_deref() == Some(&chat.id) {
                    open_messages.clone()
                } else {
                    self.cached_messages(&chat.id)
                };
                (chat, messages)
            })
            .collect();
        let s = self.state.lock().unwrap();
        let Some(me) = s.me() else { return Vec::new() };
        let mut found: Vec<(String, MatchItem)> = Vec::new();
        for (chat, messages) in &saved {
            let title = view::chat_title(&me, chat);
            for m in messages.iter().filter(|m| m.kind != "system") {
                let Some(p) = view::payload_of(&me, chat, m) else { continue };
                let text = if p.text.trim().is_empty() {
                    view::attachments_label(&p.attachments)
                } else {
                    ostrich_core::markup::plain(&p.text)
                };
                if text.to_lowercase().contains(needle) {
                    found.push((
                        m.created_at.clone(),
                        MatchItem {
                            chat_id: chat.id.clone().into(),
                            message_id: m.id.clone().into(),
                            title: title.clone().into(),
                            text: snippet(&text, needle).into(),
                            time: view::short_time(&m.created_at).into(),
                        },
                    ));
                }
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.into_iter().take(MAX_RESULTS).map(|(_, m)| m).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::snippet;

    #[test]
    fn snippets_start_near_the_match() {
        assert_eq!(snippet("short  text\nhere", "text"), "short text here");
        let long = format!("{} needle end", "word ".repeat(30));
        let s = snippet(&long, "needle");
        assert!(s.starts_with('…') && s.ends_with("needle end"), "{s}");
        assert_eq!(s.chars().count(), 1 + 40 + "needle end".len());
    }
}
