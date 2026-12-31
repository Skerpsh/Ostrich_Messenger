//! New versions from the GitHub releases, as the Electron app gets them:
//! looked for a moment after start and every four hours, downloaded in the
//! background, and installed only once the release's signed SHA256SUMS lists
//! the file (ostrich_core::release). The AppImage and Windows install on
//! quit or "Restart to update"; the .deb, .rpm and .pacman ask for the
//! password (pkexec), so only on "Restart to update". updates.log in the
//! app's folder keeps what happened.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ostrich_core::release;
use sha2::{Digest as _, Sha256};
use slint::{ComponentHandle as _, Weak};
use tokio::runtime::Handle;

use crate::{AppTray, AppWindow, Updates};

const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);
/// Right at start the network is often still settling (VPNs, Wi-Fi).
const FIRST_CHECK: Duration = Duration::from_secs(10);
/// After a failed check: 30 s, then twice as long each time, up to 15 min.
const RETRY: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(15 * 60);

/// This build's version: the release tag's, set by the release build.
/// Builds without it (local, CI) never update themselves.
pub fn version() -> &'static str {
    option_env!("OSTRICH_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    AppImage(PathBuf),
    Deb,
    Rpm,
    Pacman,
    Windows,
}

impl Kind {
    /// The package this is; None where it cannot update itself (Flatpak,
    /// the AUR, a build that is not a release).
    pub fn detect() -> Option<Self> {
        if option_env!("OSTRICH_VERSION").is_none()
            || std::env::var_os("FLATPAK_ID").is_some()
            || std::env::var_os("OSTRICH_NO_UPDATE_CHECK").is_some()
            || !cfg!(target_arch = "x86_64")
        {
            return None;
        }
        if let Some(image) = std::env::var_os("APPIMAGE") {
            return Some(Kind::AppImage(image.into()));
        }
        // The installers leave it next to the program (the AUR package
        // does not: pacman updates that one).
        let exe = current_exe()?;
        let kind = std::fs::read_to_string(exe.parent()?.join("package-type")).ok()?;
        match kind.trim() {
            "deb" => Some(Kind::Deb),
            "rpm" => Some(Kind::Rpm),
            "pacman" => Some(Kind::Pacman),
            "windows" if cfg!(windows) => Some(Kind::Windows),
            _ => None,
        }
    }

    /// The release's file for this package.
    pub fn file_name(&self, version: &str) -> String {
        match self {
            Kind::AppImage(_) => format!("Ostrich-Linux-{version}.AppImage"),
            Kind::Deb => format!("Ostrich-Linux-{version}.deb"),
            Kind::Rpm => format!("Ostrich-Linux-{version}.rpm"),
            Kind::Pacman => format!("Ostrich-Linux-{version}.pacman"),
            Kind::Windows => format!("Ostrich-Windows-Setup-{version}.exe"),
        }
    }

    /// Installed without asking, when the app quits.
    fn silent(&self) -> bool {
        matches!(self, Kind::AppImage(_) | Kind::Windows)
    }

    /// The package manager's command, run as root through pkexec.
    fn install_command(&self, file: &Path) -> Option<Vec<String>> {
        let file = file.to_string_lossy().into_owned();
        let has = |tool: &str| Path::new("/usr/bin").join(tool).exists();
        let words: &[&str] = match self {
            Kind::Deb => &["apt-get", "install", "-y", "--allow-downgrades"],
            Kind::Rpm if has("dnf") => &["dnf", "install", "-y"],
            Kind::Rpm if has("zypper") => &["zypper", "--non-interactive", "install", "--allow-unsigned-rpm"],
            Kind::Rpm => &["rpm", "-U", "--force"],
            Kind::Pacman => &["pacman", "-U", "--noconfirm"],
            _ => return None,
        };
        Some(words.iter().map(|w| (*w).to_owned()).chain([file]).collect())
    }

    fn by_hand(&self, file: &Path) -> String {
        let how = match self {
            Kind::Deb => "sudo apt install",
            Kind::Rpm => "sudo dnf install",
            Kind::Pacman => "sudo pacman -U",
            _ => return String::new(),
        };
        format!(" In a terminal: {how} {}", file.display())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Unsupported,
    Idle,
    Checking,
    Latest,
    Downloading {
        version: String,
        percent: u8,
    },
    Ready {
        version: String,
        file: PathBuf,
    },
    Installing,
    /// The package manager refused: the download stays, to try again.
    NotInstalled {
        file: PathBuf,
        message: String,
    },
    Failed(String),
}

struct Inner {
    phase: Phase,
    retries: u32,
    /// Bumped by each check, so a timer from before a check by hand stops.
    round: u64,
    /// Run once the window's event loop has ended.
    after_quit: Option<Command>,
}

#[derive(Clone)]
pub struct Updater {
    kind: Option<Kind>,
    inner: Arc<Mutex<Inner>>,
    window: Weak<AppWindow>,
    tray: Option<Weak<AppTray>>,
    rt: Handle,
    dir: PathBuf,
}

impl Updater {
    pub fn new(window: &AppWindow, tray: Option<&AppTray>, rt: Handle, data_dir: &Path) -> Self {
        let kind = Kind::detect();
        let u = Self {
            inner: Arc::new(Mutex::new(Inner {
                phase: if kind.is_some() { Phase::Idle } else { Phase::Unsupported },
                retries: 0,
                round: 0,
                after_quit: None,
            })),
            kind,
            window: window.as_weak(),
            tray: tray.map(|t| t.as_weak()),
            rt,
            dir: data_dir.join("updates"),
        };
        let g = window.global::<Updates>();
        let c = u.clone();
        g.on_check(move || c.check());
        let c = u.clone();
        g.on_install(move || c.install(true));
        if let Some(tray) = tray {
            let c = u.clone();
            tray.on_install_update(move || c.install(true));
        }
        u.show();
        if u.kind.is_some() {
            let c = u.clone();
            u.rt.spawn(async move {
                tokio::time::sleep(FIRST_CHECK).await;
                c.check();
                loop {
                    tokio::time::sleep(CHECK_EVERY).await;
                    c.check();
                }
            });
        }
        u
    }

    fn set(&self, phase: Phase) {
        self.log(&format!("{phase:?}"));
        self.inner.lock().unwrap().phase = phase;
        self.show();
    }

    fn show(&self) {
        let phase = self.inner.lock().unwrap().phase.clone();
        let (status, ready, checkable) = match &phase {
            Phase::Unsupported => (
                "Updates come from where Ostrich was installed (a package manager or a new download).".to_owned(),
                false,
                false,
            ),
            Phase::Idle => (String::new(), false, true),
            Phase::Checking => ("Looking for a new version…".to_owned(), false, false),
            Phase::Latest => ("This is the latest version.".to_owned(), false, true),
            Phase::Downloading { version, percent } => (format!("Downloading {version}: {percent}%"), false, false),
            Phase::Ready { version, .. } => (
                if self.kind.as_ref().is_some_and(Kind::silent) {
                    format!("Ostrich {version} is ready. It is installed when you quit Ostrich.")
                } else {
                    format!("Ostrich {version} is ready. Restart to install it (your password is asked).")
                },
                true,
                false,
            ),
            Phase::Installing => ("Installing…".to_owned(), false, false),
            Phase::NotInstalled { message, .. } => (message.clone(), true, false),
            Phase::Failed(message) => (message.clone(), false, true),
        };
        let _ = self.window.upgrade_in_event_loop(move |w| {
            let g = w.global::<Updates>();
            g.set_status(status.into());
            g.set_ready(ready);
            g.set_can_check(checkable);
        });
        if let Some(tray) = &self.tray {
            let _ = tray.upgrade_in_event_loop(move |t| t.set_update_ready(ready));
        }
    }

    /// Looks for a newer release and downloads it. Also by hand, from
    /// Settings; a downloaded one waits to be installed.
    pub fn check(&self) {
        let Some(kind) = self.kind.clone() else { return };
        let round = {
            let mut inner = self.inner.lock().unwrap();
            if matches!(
                inner.phase,
                Phase::Checking | Phase::Downloading { .. } | Phase::Ready { .. } | Phase::Installing | Phase::NotInstalled { .. }
            ) {
                return;
            }
            inner.round += 1;
            inner.round
        };
        self.set(Phase::Checking);
        let c = self.clone();
        self.rt.spawn(async move {
            match c.fetch(&kind).await {
                Ok(Some((version, file))) => {
                    c.inner.lock().unwrap().retries = 0;
                    c.set(Phase::Ready {
                        version: version.clone(),
                        file,
                    });
                    c.tell_ready(&version, kind.silent());
                }
                Ok(None) => {
                    c.inner.lock().unwrap().retries = 0;
                    c.set(Phase::Latest);
                }
                Err(message) => {
                    let wait = {
                        let mut inner = c.inner.lock().unwrap();
                        let wait = RETRY.saturating_mul(2u32.saturating_pow(inner.retries)).min(RETRY_MAX);
                        inner.retries += 1;
                        wait
                    };
                    c.set(Phase::Failed(format!("Could not update: {message}")));
                    tokio::time::sleep(wait).await;
                    if c.inner.lock().unwrap().round == round {
                        c.check();
                    }
                }
            }
        });
    }

    /// The newer release's file, downloaded and checked; None when this
    /// is the latest.
    async fn fetch(&self, kind: &Kind) -> Result<Option<(String, PathBuf)>, String> {
        let client = release::client(concat!("Ostrich/", env!("CARGO_PKG_VERSION")), crate::tor::proxy())
            .ok_or("the connection could not be set up")?;
        let tag = release::latest_tag(&client).await.map_err(|e| e.to_string())?;
        if !release::newer(&tag, version()) {
            return Ok(None);
        }
        let version = tag.trim_start_matches('v').to_owned();
        let name = kind.file_name(&version);
        // The signed list first: nothing unlisted is even downloaded.
        let want = release::signed_hash(&client, &tag, &name).await.map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let file = self.dir.join(&name);
        if std::fs::read(&file).is_ok_and(|data| release::sha256_hex(&data) == want) {
            return Ok(Some((version, file)));
        }
        self.set(Phase::Downloading {
            version: version.clone(),
            percent: 0,
        });
        let mut response = client
            .get(release::download_url(&tag, &name))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("could not load {name} ({})", response.status().as_u16()));
        }
        let total = response.content_length().unwrap_or(0);
        let partial = self.dir.join(format!("{name}.part"));
        let mut out = std::fs::File::create(&partial).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let (mut got, mut shown) = (0u64, 0u8);
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), response.chunk())
            .await
            .map_err(|_| "the download stalled".to_owned())?
            .map_err(|e| e.to_string())?
        {
            hash.update(&chunk);
            out.write_all(&chunk).map_err(|e| e.to_string())?;
            got += chunk.len() as u64;
            let percent = (got * 100).checked_div(total).unwrap_or(0).min(100) as u8;
            if percent != shown {
                shown = percent;
                self.inner.lock().unwrap().phase = Phase::Downloading {
                    version: version.clone(),
                    percent,
                };
                self.show();
            }
        }
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        if hex::encode(hash.finalize()) != want {
            let _ = std::fs::remove_file(&partial);
            return Err(release::UpdateError::Mismatch.to_string());
        }
        // Older downloads go.
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                if entry.file_name() != *partial.file_name().unwrap_or_default() {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        std::fs::rename(&partial, &file).map_err(|e| e.to_string())?;
        Ok(Some((version, file)))
    }

    fn tell_ready(&self, version: &str, silent: bool) {
        let summary = format!("Ostrich {version} is ready");
        let body = if silent {
            "It is installed when you quit Ostrich. Restart from Settings or the tray to install it now."
        } else {
            "Restart from Settings or the tray to install it (your password is asked)."
        };
        std::thread::spawn(move || {
            let _ = notify_rust::Notification::new()
                .appname("Ostrich")
                .summary(&summary)
                .body(body)
                .show();
        });
    }

    /// "Restart to update": installs the downloaded version and starts it.
    pub fn install(&self, restart: bool) {
        let phase = self.inner.lock().unwrap().phase.clone();
        let (Some(kind), Phase::Ready { file, .. } | Phase::NotInstalled { file, .. }) = (self.kind.clone(), phase) else {
            return;
        };
        if kind.silent() {
            if let Some(command) = self.silent_install(&kind, &file, restart) {
                self.inner.lock().unwrap().after_quit = Some(command);
                let _ = slint::quit_event_loop();
            }
            return;
        }
        let Some(words) = kind.install_command(&file) else { return };
        self.set(Phase::Installing);
        let c = self.clone();
        std::thread::spawn(move || {
            let mut command = if no_new_privileges() {
                // pkexec cannot ask for the password from a program started
                // with "no new privileges": run it from the user's systemd.
                let mut c = Command::new("systemd-run");
                c.args([
                    "--user",
                    "--wait",
                    "--pipe",
                    "--collect",
                    "--quiet",
                    "pkexec",
                    "--disable-internal-agent",
                ]);
                c
            } else {
                Command::new("pkexec")
            };
            command.args(&words);
            match command.status() {
                Ok(status) if status.success() => {
                    c.log("installed");
                    if let Some(exe) = current_exe() {
                        c.inner.lock().unwrap().after_quit = Some(Command::new(exe));
                    }
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }
                result => {
                    let why = match result {
                        Ok(status) => format!("exit status {}", status.code().unwrap_or(-1)),
                        Err(e) => e.to_string(),
                    };
                    let message = format!("Could not install it ({why}).{}", kind.by_hand(&file));
                    c.set(Phase::NotInstalled { file, message });
                }
            }
        });
    }

    /// The AppImage is replaced now (the running one keeps its open file);
    /// the Windows installer runs once the app has quit.
    fn silent_install(&self, kind: &Kind, file: &Path, restart: bool) -> Option<Command> {
        match kind {
            Kind::AppImage(image) => {
                let next = image.with_extension("update");
                let done = std::fs::copy(file, &next).and_then(|_| {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt as _;
                        std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o755))?;
                    }
                    std::fs::rename(&next, image)
                });
                if let Err(e) = done {
                    let _ = std::fs::remove_file(&next);
                    self.set(Phase::Failed(format!("Could not replace the AppImage ({e}).")));
                    return None;
                }
                self.log("installed");
                let _ = std::fs::remove_file(file);
                restart.then(|| Command::new(image))
            }
            Kind::Windows => {
                let mut command = Command::new(file);
                command.args(["/S", "--updated"]);
                if restart {
                    command.arg("--force-run");
                }
                Some(command)
            }
            _ => None,
        }
    }

    /// After the window's event loop: a silent update downloaded and not
    /// installed yet is installed now, and a restart asked for happens.
    pub fn finish(&self) {
        let pending = self.inner.lock().unwrap().after_quit.take();
        let command = pending.or_else(|| {
            let (Some(kind), Phase::Ready { file, .. }) = (self.kind.clone(), self.inner.lock().unwrap().phase.clone()) else {
                return None;
            };
            if kind.silent() {
                self.silent_install(&kind, &file, false)
            } else {
                None
            }
        });
        if let Some(mut command) = command {
            self.log(&format!("running {command:?}"));
            let _ = command.spawn();
        }
    }

    /// updates.log, up to about 100 kB (then started again).
    fn log(&self, message: &str) {
        let path = self.dir.with_file_name("updates.log");
        let mut open = std::fs::OpenOptions::new();
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 100_000) {
            open.write(true).truncate(true).create(true);
        } else {
            open.append(true).create(true);
        }
        if let Ok(mut f) = open.open(&path) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let _ = writeln!(f, "{secs} {message}");
        }
    }
}

/// The program's path; on Linux without " (deleted)", which it gets once a
/// package update has replaced the file.
fn current_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy();
    Some(match text.strip_suffix(" (deleted)") {
        Some(path) => PathBuf::from(path),
        None => exe,
    })
}

/// Started with "no new privileges" (some launchers and sandboxes do so):
/// pkexec cannot work then.
fn no_new_privileges() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|s| s.lines().any(|l| l.split_whitespace().eq(["NoNewPrivs:", "1"])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_match_the_releases() {
        assert_eq!(Kind::Deb.file_name("1.6.0"), "Ostrich-Linux-1.6.0.deb");
        assert_eq!(Kind::AppImage("/x".into()).file_name("1.6.0"), "Ostrich-Linux-1.6.0.AppImage");
        assert_eq!(Kind::Pacman.file_name("1.6.0"), "Ostrich-Linux-1.6.0.pacman");
        assert_eq!(Kind::Windows.file_name("1.6.0"), "Ostrich-Windows-Setup-1.6.0.exe");
        let deb = Kind::Deb.install_command(Path::new("/tmp/u/Ostrich-Linux-1.6.0.deb")).unwrap();
        assert_eq!(deb.last().map(String::as_str), Some("/tmp/u/Ostrich-Linux-1.6.0.deb"));
        assert!(Kind::Windows.install_command(Path::new("x")).is_none());
    }

    #[test]
    fn a_build_without_a_release_version_does_not_update() {
        if option_env!("OSTRICH_VERSION").is_none() {
            assert_eq!(Kind::detect(), None);
        }
    }
}
