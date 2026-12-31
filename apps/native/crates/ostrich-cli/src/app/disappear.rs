//! "If I disappear" (set up in the apps): messages sent for the user when
//! they have not opened Ostrich for the days they chose. Using the CLI tells
//! the server the user is here, as opening an app does; the messages it
//! sent show in the chats.

use std::time::{Duration, Instant};

use super::{App, Stage};

/// At most this often, while keys are pressed or the mouse is used.
const ALIVE_EVERY: Duration = Duration::from_secs(10 * 60);

const WARNED: [&str; 4] = ["", "a week", "a day", "an hour"];

impl App {
    /// Tells the server the user is here (see `ALIVE_EVERY`).
    pub(super) fn still_here(&mut self) {
        if self.user.is_none() || self.stage != Stage::Main || self.alive_at.is_some_and(|t| t.elapsed() < ALIVE_EVERY) {
            return;
        }
        self.alive_at = Some(Instant::now());
        self.with_client(
            |client| async move { client.disappear_alive().await },
            |app, result| match result {
                // Tried again with the next key.
                Err(_) => app.alive_at = None,
                Ok(alive) => {
                    let went_off = alive.status.switch.as_ref().and_then(|s| s.triggered_at.clone());
                    if let Some(at) = went_off.filter(|_| !app.disappear_shown) {
                        app.disappear_shown = true;
                        app.show_toast(
                            format!("\"If I disappear\" went off on {}: your messages were sent", crate::when::date(&at)),
                            false,
                        );
                    } else if let Some(left) = WARNED.get(alive.was_warned as usize).filter(|w| !w.is_empty()) {
                        app.show_toast(
                            format!(
                                "Welcome back: your \"If I disappear\" messages were less than {left} from being sent; the days start again"
                            ),
                            false,
                        );
                    }
                }
            },
        );
    }
}
