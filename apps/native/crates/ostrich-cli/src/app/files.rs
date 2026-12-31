//! Files of messages, as the Go CLI has them: Ctrl+A takes a path (typed,
//! pasted or dropped into the terminal), the files go with the next message
//! (encrypted here, then uploaded); a message's files are saved to the
//! Downloads folder.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use ostrich_core::api::{ApiError, Chat, Message};
use ostrich_core::files::{MAX_FILE_BYTES, MAX_FILES, mime_of, save_new, typed_path};
use ostrich_core::payload::Attachment;
use ostrich_core::show;
use ratatui::text::{Line, Span};

use super::frame::Para;
use super::{App, Zone, error_text};
use crate::text::{clip, sanitize, width};

/// A file chosen to go with the next message.
#[derive(Debug, Clone)]
pub struct Picked {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

/// Checks a file the user named.
fn pick(text: &str) -> Result<Picked, String> {
    let path = typed_path(text);
    let meta = std::fs::metadata(&path).map_err(|e| format!("Can't open the file: {e}"))?;
    if meta.is_dir() {
        return Err("That is a folder, not a file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("Files can be up to 25 MB".into());
    }
    if meta.len() == 0 {
        return Err("The file is empty".into());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    Ok(Picked {
        mime: mime_of(&path),
        name,
        size: meta.len(),
        path,
    })
}

/// Where saved files go: Downloads, else the home folder.
pub fn downloads_dir() -> PathBuf {
    let home = std::env::home_dir();
    dirs::download_dir()
        .into_iter()
        .chain(home.as_ref().map(|h| h.join("Downloads")))
        .find(|d| d.is_dir())
        .or(home)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    /// Ctrl+A: asks for a file's path.
    pub(super) fn start_attaching(&mut self) {
        let Some(c) = &mut self.chat else { return };
        if c.editing.is_some() || c.uploading {
            return;
        }
        if c.picked.len() >= MAX_FILES {
            c.err = format!("Up to {MAX_FILES} files go with one message");
            return;
        }
        c.attaching = true;
        c.attach.clear();
        c.err.clear();
    }

    pub(super) fn attach_key(&mut self, key: KeyEvent) {
        let Some(c) = &mut self.chat else { return };
        match key.code {
            KeyCode::Esc => c.attaching = false,
            KeyCode::Enter => {
                let text = c.attach.value();
                if text.trim().is_empty() {
                    c.attaching = false;
                    return;
                }
                match pick(&text) {
                    Err(e) => c.err = e,
                    Ok(file) => {
                        c.picked.push(file);
                        c.attaching = false;
                        c.err.clear();
                    }
                }
            }
            _ => {
                if c.attach.key(&key) {
                    c.err.clear();
                }
            }
        }
    }

    /// Ctrl+X, or a click on its ✕: the file chosen last goes first.
    pub(super) fn unpick(&mut self, i: Option<usize>) {
        let Some(c) = &mut self.chat else { return };
        if c.uploading || c.picked.is_empty() {
            return;
        }
        let i = i.unwrap_or(c.picked.len() - 1).min(c.picked.len() - 1);
        c.picked.remove(i);
    }

    /// Encrypts and uploads the chosen files, then sends the message with
    /// them (and the text typed with them).
    pub(super) fn upload_and_send(&mut self, chat: &Chat, text: String) {
        let Some(c) = &mut self.chat else { return };
        let files = c.picked.clone();
        c.uploading = true;
        c.err.clear();
        let chat = chat.clone();
        self.with_client(
            move |client| async move {
                let mut out = Vec::new();
                for f in files {
                    let data = tokio::fs::read(&f.path).await.map_err(|e| format!("{}: {e}", f.name))?;
                    let up = client.upload_attachment(&data).await.map_err(|e| match e {
                        ApiError::SessionExpired => String::new(),
                        e => format!("Upload failed: {}", error_text(&e)),
                    })?;
                    out.push(Attachment {
                        id: up.id,
                        key: up.key,
                        hash: up.hash,
                        name: f.name,
                        mime: f.mime,
                        size: data.len() as i64,
                        ..Default::default()
                    });
                }
                Ok::<_, String>(out)
            },
            move |app, result| {
                let Some(c) = &mut app.chat else { return };
                if c.id != chat.id {
                    return;
                }
                c.uploading = false;
                match result {
                    Err(e) if e.is_empty() => app.sign_out("Your session has ended, please log in again"),
                    Err(e) => c.err = e,
                    Ok(attachments) => {
                        c.picked.clear();
                        // Text typed during the upload stays for the next message.
                        let same = c.composer.value().trim() == text;
                        app.queue_text(&chat, &text, attachments, same);
                    }
                }
            },
        );
    }

    /// A message's files, downloaded, checked, decrypted and saved.
    pub(super) fn save_files(&mut self, chat: &Chat, message: &Message) {
        let Some(me) = self.me() else { return };
        let files = show::message(&me, chat, message, None, None).attachments;
        if files.is_empty() {
            return;
        }
        let dir = downloads_dir();
        self.show_toast("Downloading…", false);
        self.with_client(
            move |c| async move {
                let mut saved = Vec::new();
                for a in &files {
                    let data = c.download_attachment(&a.id, &a.key, &a.hash).await.map_err(|e| error_text(&e))?;
                    let (dir, name) = (dir.clone(), a.name.clone());
                    let path = tokio::task::spawn_blocking(move || save_new(&dir, &name, &data))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                    saved.push(path);
                }
                Ok::<_, String>((dir, saved))
            },
            |app, result| match result {
                Err(e) => app.show_toast(format!("Not saved: {e}"), true),
                Ok((_, saved)) if saved.len() == 1 => app.show_toast(format!("Saved to {}", saved[0].display()), false),
                Ok((dir, saved)) => app.show_toast(format!("Saved {} files to {}", saved.len(), dir.display()), false),
            },
        );
    }

    /// The menu item that saves a message's files.
    pub(super) fn save_files_label(count: usize) -> String {
        let dir = downloads_dir();
        let dir = match std::env::home_dir().and_then(|h| dir.strip_prefix(&h).ok().map(PathBuf::from)) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Some(rest) => format!("~/{}", rest.display()),
            None => dir.display().to_string(),
        };
        if count == 1 {
            format!("Save the file to {dir}")
        } else {
            format!("Save {count} files to {dir}")
        }
    }

    /// The chosen files over the composer: "📎 notes.pdf 12 KB ✕".
    pub(super) fn picked_line(&self, w: usize) -> Option<Para> {
        let c = self.chat.as_ref()?;
        if c.picked.is_empty() {
            return None;
        }
        let p = self.pal;
        let mut parts: Vec<(Span<'static>, Option<Zone>)> = vec![(Span::raw(" "), None)];
        if c.uploading {
            parts.push((self.seg("Encrypting and uploading… ", p.muted), None));
        }
        let mut used: usize = parts.iter().map(|(s, _)| width(&s.content)).sum();
        for (i, f) in c.picked.iter().enumerate() {
            let label = format!("📎 {} {}", sanitize(&f.name), show::format_size(f.size as i64));
            let need = width(&label) + 4;
            if used + need > w {
                let rest = c.picked.len() - i;
                parts.push((self.seg(format!("+{rest} more"), p.muted), None));
                break;
            }
            parts.push((self.seg(clip(&label, w.saturating_sub(used + 4)), p.text), None));
            parts.push((self.seg(" ✕", p.danger), (!c.uploading).then_some(Zone::Unpick(i))));
            parts.push((Span::raw("  "), None));
            used += need;
        }
        let mut para = Para::default();
        para.push_parts(parts);
        Some(para)
    }

    /// The path field that takes the composer's place while attaching.
    pub(super) fn attach_prompt_line(&self) -> Line<'static> {
        Line::from(vec![Span::raw(" "), self.bold("📎 ", self.pal.accent)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_files() {
        let dir = std::env::temp_dir().join(format!("ostrich-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let picked = pick(&format!("'{}'", file.display())).unwrap();
        assert_eq!(
            (picked.name.as_str(), picked.mime.as_str(), picked.size),
            ("a note.txt", "text/plain", 5)
        );
        assert!(pick(&dir.display().to_string()).unwrap_err().contains("folder"));
        std::fs::write(dir.join("empty"), b"").unwrap();
        assert!(pick(&dir.join("empty").display().to_string()).unwrap_err().contains("empty"));
        assert!(pick("/nonexistent/x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
