//! Ostrich for Windows and Linux, native: the window (Slint, ui/app.slint) on
//! the main thread, the network and the encryption (ostrich-core) on a tokio
//! runtime, the session in the system's keyring.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod camera;
mod emoji;
mod fonts;
mod icons;
mod instance;
mod legacy;
mod rich;
mod rtc;
mod secrets;
mod system_theme;
mod tones;
mod tor;
mod update;
mod view;
mod voice;

slint::include_modules!();

use slint::ComponentHandle as _;

fn main() -> Result<(), slint::PlatformError> {
    let started = std::time::Instant::now();
    // Before any other thread starts: Slint reads it when it loads fonts.
    if std::env::var_os("SLINT_FONT_PATH").is_none() && std::env::var_os("SLINT_DEFAULT_FONT").is_none() {
        let fonts = fonts::preferred_fonts();
        if let Ok(list) = std::env::join_paths(&fonts)
            && !fonts.is_empty()
        {
            // SAFETY: the process has a single thread so far.
            unsafe { std::env::set_var("SLINT_FONT_PATH", list) };
        }
    }
    // Another copy runs: it comes up, with the link this one was opened for.
    let links = instance::links(std::env::args().skip(1));
    let listener = match instance::claim(&app::data_dir(), &links) {
        instance::Claim::Other => return Ok(()),
        instance::Claim::First(listener) => Some(listener),
        instance::Claim::Alone => None,
    };
    system_theme::start();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("the runtime starts");
    // Before anything connects.
    tor::start(&app::data_dir(), &runtime);
    // Slint's own software renderer unless SLINT_BACKEND says otherwise
    // (winit-femtovg for OpenGL): measured in docs/native-clients.md, it
    // starts faster and takes far less memory than loading a GL driver, and
    // needs none, which matters on old machines and virtual ones.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()?;
    }
    let window = AppWindow::new()?;
    if let Some(family) = fonts::emoji_family() {
        window.global::<Theme>().set_emoji_font(family.into());
    }
    if app::trial() {
        window.set_app_title("Ostrich (trial)".into());
    }
    let hidden = std::env::args().any(|a| a == "--hidden");
    // No tray (a desktop without one): closing the window then quits.
    let tray = AppTray::new().ok();
    if tray.is_none() {
        window.window().on_close_requested(|| {
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });
    }
    let controller = app::Controller::new(&window, tray.as_ref(), runtime.handle().clone());
    drop_files(&window, controller.clone());
    let updater = update::Updater::new(&window, tray.as_ref(), runtime.handle().clone(), &app::data_dir());
    controller.start();
    if let Some(listener) = listener {
        let c = controller.clone();
        instance::listen(listener, move |links| c.open_links(links));
    }
    let _timers = controller.start_timers();
    if std::env::var_os("OSTRICH_STARTUP_TIMING").is_some() {
        eprintln!("window ready after {:?}", started.elapsed());
    }
    if !hidden {
        // Else in the tray only, until it is opened from there.
        window.show()?;
    }
    if !links.is_empty() {
        controller.open_links(links);
    }
    let result = slint::run_event_loop_until_quit();
    instance::quitting();
    updater.finish();
    tor::restart();
    result
}

/// Files dragged over the window from a file manager: the open chat shows
/// where to drop them, and dropped ones go with its next message.
fn drop_files(window: &AppWindow, controller: app::Controller) {
    use slint::winit_030::{WinitWindowAccessor, winit::event::WindowEvent};
    let weak = window.as_weak();
    window.window().on_winit_window_event(move |_, event| {
        let dropping = |on: bool| {
            if let Some(w) = weak.upgrade() {
                w.global::<Files>().set_dropping(on);
            }
        };
        match event {
            WindowEvent::HoveredFile(_) => dropping(true),
            WindowEvent::HoveredFileCancelled => dropping(false),
            WindowEvent::DroppedFile(path) => {
                dropping(false);
                controller.drop_files(vec![path.clone()]);
            }
            _ => return slint::winit_030::EventResult::Propagate,
        }
        slint::winit_030::EventResult::PreventDefault
    });
}
