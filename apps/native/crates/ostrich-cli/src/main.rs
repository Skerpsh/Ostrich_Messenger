//! Ostrich in the terminal: the same account, chats and end-to-end
//! encryption as the apps. Reads and keeps the Go CLI's files (settings, the
//! remembered session, the cache), so a session carries over.

mod app;
mod cache;
mod config;
mod files;
mod input;
mod keyring;
mod known;
mod server;
mod session;
mod text;
mod theme;
mod update;
mod when;

use std::io::Write as _;
use std::time::Duration;

use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, EventStream};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use futures_util::StreamExt as _;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use app::{App, Msg};

const USAGE: &str = "Ostrich: an end-to-end encrypted messenger in the terminal.

Usage: ostrich [--version | --help]

Environment:
  OSTRICH_SERVER=URL           use another server
  OSTRICH_NO_UPDATE_CHECK=1    do not look for new releases
  OSTRICH_TOR=1                connect through Tor (127.0.0.1:9050)
  OSTRICH_TOR=HOST:PORT        through another Tor SOCKS port, e.g. 127.0.0.1:9150
";

fn main() {
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "--version" | "-v" | "version" => {
                println!("ostrich {}", update::version());
                return;
            }
            "--help" | "-h" | "help" => {
                print!("{USAGE}");
                return;
            }
            _ => {
                eprint!("ostrich: unknown argument {arg:?}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if let Err(e) = server::tor_proxy() {
        eprintln!("ostrich: {e}");
        std::process::exit(2);
    }
    // The "system" theme follows the terminal's background, asked before
    // the program takes over the terminal.
    let system_dark = config::Config::load().theme != "system"
        || terminal_colorsaurus::theme_mode(terminal_colorsaurus::QueryOptions::default())
            .map_or(true, |m| m == terminal_colorsaurus::ThemeMode::Dark);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts");
    let result = runtime.block_on(run(system_dark));
    // Background work (a session ended on the server, a websocket) stops
    // here rather than holding the terminal.
    runtime.shutdown_timeout(Duration::from_secs(1));
    if let Err(e) = result {
        eprintln!("ostrich: {e}");
        std::process::exit(1);
    }
}

async fn run(system_dark: bool) -> std::io::Result<()> {
    // A remembered session; read before the terminal is taken over, as the
    // keyring may ask to be unlocked.
    let saved = session::load().await;

    enable_raw_mode()?;
    let mut out = std::io::stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste)?;
    // Whatever happens, the terminal is given back as it was.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        default_hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
    let result = event_loop(&mut terminal, system_dark, saved).await;
    restore();
    result
}

fn restore() {
    let _ = disable_raw_mode();
    let mut out = std::io::stdout();
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = out.flush();
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    system_dark: bool,
    saved: Option<session::Saved>,
) -> std::io::Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    // Keys, the mouse, pasting, resizing.
    let input = tx.clone();
    tokio::spawn(async move {
        let mut events = EventStream::new();
        while let Some(Ok(event)) = events.next().await {
            if input.send(Msg::Term(event)).is_err() {
                return;
            }
        }
    });
    // Relative times, "typing…", the outbox, the cache.
    let tick = tx.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(1));
        loop {
            every.tick().await;
            if tick.send(Msg::Tick).is_err() {
                return;
            }
        }
    });

    let mut app = App::new(tx, system_dark, saved);
    app.task(async {
        let outcome = update::check().await;
        Box::new(move |app: &mut App| {
            if let Some(outcome) = outcome {
                app.show_toast(update::told(&outcome), false);
            }
        })
    });
    let size = terminal.size()?;
    (app.width, app.height) = (size.width, size.height);
    loop {
        terminal.draw(|frame| app::draw(&mut app, frame))?;
        let Some(msg) = rx.recv().await else { break };
        app.update(msg);
        // Everything already waiting before drawing again.
        while !app.quit
            && let Ok(msg) = rx.try_recv()
        {
            app.update(msg);
        }
        if app.quit {
            break;
        }
    }
    app.finish().await;
    Ok(())
}
