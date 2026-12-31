//! One copy of the app per profile, as the Electron app has it: starting it
//! again (from the menu, or by opening an ostrich:// link, which the system
//! hands to a new process) brings up the copy that runs and passes it the
//! link. The copies talk over a local socket: a socket file in the profile's
//! folder on Linux, a named pipe on Windows. The copy that runs answers
//! each message; one that is quitting (to restart after an update) does
//! not, and the new copy waits for it to go.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name, Stream};

/// What another copy sends, at most.
const MAX_MESSAGE: u64 = 8 * 1024;
/// How long a new copy waits for one that is quitting.
const WAIT_FOR_QUIT: Duration = Duration::from_secs(15);

/// The window has closed for good: messages are no longer answered.
static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn name(dir: &Path) -> std::io::Result<Name<'static>> {
    use interprocess::local_socket::GenericFilePath;
    std::fs::create_dir_all(dir)?;
    dir.join("instance.sock").to_fs_name::<GenericFilePath>().map(|n| n.into_owned())
}

#[cfg(windows)]
fn name(dir: &Path) -> std::io::Result<Name<'static>> {
    use interprocess::local_socket::GenericNamespaced;
    use sha2::Digest as _;
    // Per profile: the folder is the user's own.
    let hash = sha2::Sha256::digest(dir.to_string_lossy().to_lowercase().as_bytes());
    format!("ostrich-desktop-{}", &hex::encode(hash)[..16])
        .to_ns_name::<GenericNamespaced>()
        .map(|n| n.into_owned())
}

/// The app's arguments that another copy acts on: links into Ostrich.
pub fn links(args: impl IntoIterator<Item = String>) -> Vec<String> {
    args.into_iter().filter(|a| a.starts_with("ostrich://")).collect()
}

pub enum Claim {
    /// This is the only copy: what others send arrives here.
    First(interprocess::local_socket::Listener),
    /// Another copy runs and has the links: this one ends.
    Other,
    /// No socket (an odd system): this copy runs on its own.
    Alone,
}

/// Sends the links to the copy that runs, or becomes that copy.
pub fn claim(dir: &Path, links: &[String]) -> Claim {
    claim_within(dir, links, WAIT_FOR_QUIT)
}

fn claim_within(dir: &Path, links: &[String], wait: Duration) -> Claim {
    let Ok(name) = name(dir) else { return Claim::Alone };
    let deadline = Instant::now() + wait;
    loop {
        match Stream::connect(name.borrow()) {
            Ok(stream) => {
                if handed_over(stream, links) {
                    return Claim::Other;
                }
            }
            // None answered: a socket file left by a copy that crashed goes.
            Err(_) => {
                if let Ok(listener) = ListenerOptions::new().name(name.borrow()).try_overwrite(true).create_sync() {
                    return Claim::First(listener);
                }
            }
        }
        if Instant::now() > deadline {
            return Claim::Alone;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Sends the links (an empty message only brings the window up) and waits
/// a little for the answer.
fn handed_over(mut stream: Stream, links: &[String]) -> bool {
    let mut message = links.join("\n").into_bytes();
    message.push(0);
    if stream.write_all(&message).is_err() {
        return false;
    }
    // Named pipes have no timeouts: the answer is read on a thread.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut answer = [0u8; 1];
        let _ = tx.send(stream.read_exact(&mut answer).is_ok() && answer[0] == b'k');
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap_or(false)
}

/// Hands each message from another copy to `on_message`, on a thread of
/// its own, for as long as the app runs.
pub fn listen(listener: interprocess::local_socket::Listener, on_message: impl Fn(Vec<String>) + Send + 'static) {
    std::thread::spawn(move || {
        for stream in listener.incoming().filter_map(Result::ok) {
            if QUITTING.load(Ordering::SeqCst) {
                continue;
            }
            let mut reader = BufReader::new(stream);
            let mut bytes = Vec::new();
            if (&mut reader).take(MAX_MESSAGE).read_until(0, &mut bytes).is_err() || bytes.pop() != Some(0) {
                continue;
            }
            let _ = reader.get_mut().write_all(b"k");
            let text = String::from_utf8_lossy(&bytes);
            on_message(text.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_copy_hands_over() {
        let dir = std::env::temp_dir().join(format!("ostrich-instance-{}", std::process::id()));
        let Claim::First(listener) = claim(&dir, &[]) else {
            panic!("the first copy listens")
        };
        let (tx, rx) = std::sync::mpsc::channel();
        listen(listener, move |m| {
            let _ = tx.send(m);
        });
        let link = "ostrich://chats/u/anna".to_owned();
        assert!(matches!(claim(&dir, std::slice::from_ref(&link)), Claim::Other));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), vec![link]);
        assert!(matches!(claim(&dir, &[]), Claim::Other));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), Vec::<String>::new());
        // A copy that is quitting does not answer: the new one waits, then
        // starts on its own.
        quitting();
        let started = Instant::now();
        let wait = Duration::from_secs(1);
        assert!(matches!(claim_within(&dir, &[], wait), Claim::Alone));
        assert!(started.elapsed() >= wait);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_links_pass() {
        let args = ["--hidden", "ostrich://chats/join/x", "https://evil"].map(String::from);
        assert_eq!(links(args), vec!["ostrich://chats/join/x".to_owned()]);
    }
}
