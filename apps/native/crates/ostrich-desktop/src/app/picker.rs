//! The emoji picker over the composer: the recent ones first, then the
//! apps' categories (crate::emoji). A pick goes at the end of the draft.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::Controller;
use crate::emoji::CATEGORIES;
use crate::{Emoji, EmojiRow};

/// The emoji picked last, on this device.
const RECENT_KEY: &str = "emoji-recent";
const RECENT: usize = 24;
const PER_ROW: usize = 12;

impl Controller {
    pub(super) fn wire_emoji(&self, w: &crate::AppWindow) {
        let e = w.global::<Emoji>();
        let tabs: Vec<SharedString> = std::iter::once("🕘")
            .chain(CATEGORIES.iter().map(|(_, icon, _)| *icon))
            .map(Into::into)
            .collect();
        e.set_tabs(ModelRc::new(VecModel::from(tabs)));
        let c = self.clone();
        e.on_show(move |tab| c.show_emoji(tab));
        let c = self.clone();
        e.on_pick(move |emoji| c.pick_emoji(&emoji));
    }

    fn recent_emoji(&self) -> Vec<String> {
        self.store
            .read(RECENT_KEY)
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    }

    fn show_emoji(&self, tab: i32) {
        let list: Vec<String> = match usize::try_from(tab).ok().filter(|t| *t > 0) {
            Some(t) => CATEGORIES
                .get(t - 1)
                .map(|(_, _, l)| l.iter().map(|e| e.to_string()).collect())
                .unwrap_or_default(),
            // Nothing picked yet: the first category.
            None => {
                let recent = self.recent_emoji();
                if recent.is_empty() {
                    CATEGORIES[0].2.iter().map(|e| e.to_string()).collect()
                } else {
                    recent
                }
            }
        };
        let rows: Vec<Vec<String>> = list.chunks(PER_ROW).map(<[String]>::to_vec).collect();
        // Models are made on the UI thread.
        self.ui(move |w| {
            let rows: Vec<EmojiRow> = rows
                .into_iter()
                .map(|row| EmojiRow {
                    items: ModelRc::new(VecModel::from(row.into_iter().map(SharedString::from).collect::<Vec<_>>())),
                })
                .collect();
            w.global::<Emoji>().set_rows(ModelRc::new(VecModel::from(rows)));
        });
    }

    fn pick_emoji(&self, emoji: &str) {
        let emoji = emoji.to_owned();
        let mut recent = self.recent_emoji();
        recent.retain(|e| *e != emoji);
        recent.insert(0, emoji.clone());
        recent.truncate(RECENT);
        let _ = self.store.write(RECENT_KEY, &serde_json::to_vec(&recent).unwrap_or_default());
        let c = self.clone();
        self.ui(move |w| {
            let draft = format!("{}{emoji}", w.get_draft());
            w.set_draft(draft.as_str().into());
            c.keep_draft(draft);
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::emoji::CATEGORIES;

    #[test]
    fn the_apps_categories() {
        let names: Vec<&str> = CATEGORIES.iter().map(|(n, _, _)| *n).collect();
        assert_eq!(
            names,
            [
                "Smileys",
                "People",
                "Hearts",
                "Animals",
                "Food",
                "Activities",
                "Travel",
                "Objects",
                "Symbols"
            ]
        );
        assert!(
            CATEGORIES
                .iter()
                .all(|(_, _, l)| l.iter().all(|e| !e.is_empty() && *e != "\u{fe0f}"))
        );
    }
}
