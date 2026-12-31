//! The system's light or dark setting, followed by the "system" theme.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use dark_light::Mode;

// Dark until the system says light, as in the web app.
static DARK: AtomicBool = AtomicBool::new(true);
static CHANGED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Whether the system asks for dark, as last read.
pub fn dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

/// Starts reading the setting and following its changes, on a thread of
/// its own: on Linux it asks the desktop portal over D-Bus, which must not
/// run inside the async runtime. Waits a little for the first answer, so
/// that the window comes up in the right colours.
pub fn start() {
    let (read, first) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(mode) = dark_light::detect() {
            keep(mode);
        }
        let _ = read.send(());
        changed();
        let Ok(watcher) = dark_light::subscribe() else {
            return;
        };
        for mode in watcher.iter() {
            keep(mode);
            changed();
        }
    });
    let _ = first.recv_timeout(Duration::from_millis(150));
}

/// What to do each time the setting changes, off the UI thread. Called once
/// right away too, for an answer that came after the window showed.
pub fn on_change(f: impl Fn() + Send + Sync + 'static) {
    if CHANGED.set(Box::new(f)).is_ok() {
        changed();
    }
}

fn changed() {
    if let Some(f) = CHANGED.get() {
        f();
    }
}

fn keep(mode: Mode) {
    DARK.store(mode != Mode::Light, Ordering::Relaxed);
}
