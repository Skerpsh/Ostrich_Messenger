//! Tor mode (docs/tor.md), as the Electron app has it: "Connect through Tor"
//! in Settings sends everything this app does, its updates included,
//! through Tor on this computer (the Tor service's port 9050, else Tor
//! Browser's 9150 while it is open). Tor also looks up the names, so nothing
//! reaches the network around it; with no Tor running the app stays
//! offline rather than connect without it. The setting is read once, before
//! anything connects: changing it starts the app again. Calls cannot go
//! through Tor; each one asks first (app/calls.rs).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The mode this run connects in: the proxy, and whether Tor answered on it
/// when the app started.
struct Mode {
    proxy: Option<String>,
    running: bool,
}

static MODE: OnceLock<Mode> = OnceLock::new();
static RESTART: AtomicBool = AtomicBool::new(false);

/// `tor.json` in the profile, `{"enabled": true}` as the Electron app writes
/// it in its own.
fn file(dir: &Path) -> PathBuf {
    dir.join("tor.json")
}

fn read(path: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(value.get("enabled").and_then(serde_json::Value::as_bool) == Some(true))
}

/// Whether Tor mode is on: this app's setting, else the Electron app's,
/// which is taken over here before anything connects (so that moving from
/// it never connects around Tor, even once its profile is gone).
pub fn saved(dir: &Path) -> bool {
    if let Some(on) = read(&file(dir)) {
        return on;
    }
    let old = crate::legacy::tor_file().and_then(|f| read(&f)).unwrap_or(false);
    if old {
        let _ = save(dir, true);
    }
    old
}

pub fn save(dir: &Path, on: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = file(dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::json!({ "enabled": on }).to_string())?;
    std::fs::rename(tmp, path)
}

/// Settles this run's mode; called once, before anything connects.
pub fn start(dir: &Path, rt: &tokio::runtime::Runtime) {
    let mode = if saved(dir) {
        let proxy = rt.block_on(ostrich_core::tor::local_proxy());
        let running = rt.block_on(async {
            let Some(port) = proxy.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else {
                return false;
            };
            tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok()
        });
        Mode {
            proxy: Some(proxy),
            running,
        }
    } else {
        Mode {
            proxy: None,
            running: false,
        }
    };
    let _ = MODE.set(mode);
}

/// The proxy every connection goes through: Tor's in Tor mode.
pub fn proxy() -> Option<&'static str> {
    MODE.get().and_then(|m| m.proxy.as_deref())
}

pub fn on() -> bool {
    proxy().is_some()
}

/// In Tor mode: whether Tor answered when the app started.
pub fn running() -> bool {
    MODE.get().is_some_and(|m| m.running)
}

/// The setting changed: the app quits, then starts again (restart()).
pub fn restart_later() {
    RESTART.store(true, Ordering::SeqCst);
}

/// After the window's event loop: a restart asked for happens. The new copy
/// waits for this one to go (instance.rs).
pub fn restart() {
    if !RESTART.load(Ordering::SeqCst) {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let args = std::env::args().skip(1).filter(|a| a != "--hidden" && !a.starts_with("ostrich://"));
        let _ = std::process::Command::new(exe).args(args).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_keeps_the_setting() {
        let dir = std::env::temp_dir().join(format!("ostrich-tor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read(&file(&dir)), None);
        save(&dir, true).unwrap();
        assert_eq!(read(&file(&dir)), Some(true));
        save(&dir, false).unwrap();
        assert_eq!(read(&file(&dir)), Some(false));
        // As the Electron app writes it.
        std::fs::write(file(&dir), r#"{"enabled":true}"#).unwrap();
        assert!(saved(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
