//! Choosing several messages to copy, forward or delete them at once
//! (app/chats/[chatId].tsx): "Select" in a message's menu starts it.

use slint::{ComponentHandle, Model};

use super::Controller;
use crate::{AppWindow, Talk};

impl Controller {
    pub(super) fn wire_choosing(&self, w: &AppWindow) {
        let t = w.global::<Talk>();
        let c = self.clone();
        t.on_choose(move |id| c.toggle_chosen(&id));
        let c = self.clone();
        t.on_stop_choosing(move || c.stop_choosing());
        let c = self.clone();
        t.on_chosen_action(move |action| c.chosen_action(&action));
    }

    /// Adds a message to the chosen ones, or takes it out.
    pub(super) fn toggle_chosen(&self, id: &str) {
        {
            let mut s = self.state.lock().unwrap();
            if let Some(i) = s.chosen.iter().position(|c| c == id) {
                s.chosen.remove(i);
            } else {
                s.chosen.push(id.to_owned());
            }
        }
        self.show_chosen();
    }

    pub(super) fn stop_choosing(&self) {
        self.state.lock().unwrap().chosen.clear();
        self.show_chosen();
    }

    /// The bar over the chat, and the rows' marks.
    fn show_chosen(&self) {
        let (count, can_forward, can_delete) = {
            let s = self.state.lock().unwrap();
            let Some(w) = self.window.upgrade() else { return };
            let rows: Vec<_> = w
                .get_messages()
                .iter()
                .filter(|m| s.chosen.iter().any(|c| m.id == c.as_str()))
                .collect();
            let sent = |m: &crate::MessageItem| m.status != "sending" && m.status != "failed";
            (
                s.chosen.len(),
                rows.iter().all(|m| sent(m) && m.warning.is_empty() && !m.system),
                !rows.is_empty() && rows.iter().all(|m| m.editable),
            )
        };
        let chosen = self.state.lock().unwrap().chosen.clone();
        self.ui(move |w| {
            let t = w.global::<Talk>();
            t.set_chosen_count(count as i32);
            t.set_can_forward_chosen(can_forward);
            t.set_can_delete_chosen(can_delete);
            t.set_confirm_delete(false);
            // The rows in place: a new list would lose where it was scrolled.
            let rows = w.get_messages();
            for i in 0..rows.row_count() {
                if let Some(mut row) = rows.row_data(i) {
                    let on = chosen.iter().any(|c| row.id == c.as_str());
                    if row.chosen != on {
                        row.chosen = on;
                        rows.set_row_data(i, row);
                    }
                }
            }
        });
    }

    fn chosen_action(&self, action: &str) {
        let ids = {
            let s = self.state.lock().unwrap();
            // In the chat's order, whatever order they were chosen in.
            let Some(w) = self.window.upgrade() else { return };
            let rows: Vec<crate::MessageItem> = w
                .get_messages()
                .iter()
                .filter(|m| s.chosen.iter().any(|c| m.id == c.as_str()))
                .collect();
            rows
        };
        match action {
            "copy" => {
                let text = ids
                    .iter()
                    .map(|m| m.text.to_string())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.copy(text);
                self.stop_choosing();
            }
            "forward" => {
                self.choose_forward(ids.iter().map(|m| m.id.to_string()).collect());
                self.stop_choosing();
            }
            "delete" => {
                let (Some(acc), Some(chat)) = (self.client(), self.state.lock().unwrap().open.clone()) else {
                    return;
                };
                self.stop_choosing();
                let ids: Vec<String> = ids.iter().map(|m| m.id.to_string()).collect();
                let c = self.clone();
                self.rt.spawn(async move {
                    for id in ids {
                        match acc.client.delete_message(&chat, &id).await {
                            Ok(()) => c.remove_message(&id),
                            Err(e) => {
                                let t = format!("Failed to delete a message: {}", super::error_text(&e));
                                c.ui(move |w| w.set_status(t.into()));
                            }
                        }
                    }
                });
            }
            _ => {}
        }
    }
}
