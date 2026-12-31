//! Files of messages on this computer: what can be sent, the type a file
//! goes as, and names that are safe to save a file from someone else under.

use std::path::{Path, PathBuf};

pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// Files that go with one message.
pub const MAX_FILES: usize = 10;

/// The type a file is sent as: pictures only as the four every client shows.
pub fn mime_of(path: &Path) -> String {
    let guess = mime_guess::from_path(path).first_or_octet_stream();
    let mime = guess.essence_str();
    if mime.starts_with("image/") && !is_image(mime) {
        return "application/octet-stream".into();
    }
    mime.to_owned()
}

/// Pictures every client shows.
pub fn is_image(mime: &str) -> bool {
    matches!(mime, "image/jpeg" | "image/png" | "image/gif" | "image/webp")
}

/// A name that is safe to save under: no folders, no control characters,
/// not hidden, not endless.
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(120)
        .collect();
    let cleaned = cleaned.trim().trim_start_matches(['.', ' ']).to_owned();
    if cleaned.is_empty() { "file".into() } else { cleaned }
}

/// A path the user typed or dropped into a terminal: quotes taken off, "~/"
/// for the home folder.
pub fn typed_path(text: &str) -> PathBuf {
    let text = text.trim().trim_matches(['\'', '"']);
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(text)
}

/// Writes `data` into `dir` under the file's name, or "name (2).ext" and so
/// on if taken (never over another file); returns where.
pub fn save_new(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let name = safe_name(name);
    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    for i in 1..1000 {
        let candidate = if i == 1 { name.clone() } else { format!("{base} ({i}){ext}") };
        let path = dir.join(candidate);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(mut f) => {
                f.write_all(data)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(format!("no free file name for {name}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_to_save() {
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("..."), "file");
        assert_eq!(safe_name("photo 1.jpg"), "photo 1.jpg");
        assert_eq!(safe_name("a\u{0}b:c.txt"), "a_b_c.txt");
        assert_eq!(safe_name(&"x".repeat(300)).len(), 120);
    }

    #[test]
    fn types_sent() {
        assert_eq!(mime_of(Path::new("a.JPG")), "image/jpeg");
        assert_eq!(mime_of(Path::new("a.bmp")), "application/octet-stream");
        assert_eq!(mime_of(Path::new("a.pdf")), "application/pdf");
        assert_eq!(mime_of(Path::new("noext")), "application/octet-stream");
    }

    #[test]
    fn typed_paths() {
        assert_eq!(typed_path(" '/tmp/a b.txt' "), PathBuf::from("/tmp/a b.txt"));
        assert_eq!(typed_path("\"/tmp/x\""), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn saves_beside_others() {
        let dir = std::env::temp_dir().join(format!("ostrich-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = save_new(&dir, "note.txt", b"1").unwrap();
        let b = save_new(&dir, "note.txt", b"2").unwrap();
        assert_eq!(a.file_name().unwrap(), "note.txt");
        assert_eq!(b.file_name().unwrap(), "note (2).txt");
        assert_eq!(std::fs::read(&a).unwrap(), b"1");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
