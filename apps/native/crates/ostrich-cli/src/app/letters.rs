//! Sealed letters (the core's `sealed`, as in the Go CLI): the next message
//! sent time-locked until a chosen time, as an envelope that arrives now or
//! as a surprise the server delivers then. Letters in the open chat open by
//! themselves once their time has come, with the round's signature passed on
//! by the server; what they held is kept for the session.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

use ostrich_core::api::{Chat, Message};
use ostrich_core::payload::{self, SealedLetter};
use ostrich_core::{sealed, show};
use ratatui::text::Line;

use super::App;
use super::menu::{Item, Menu};
use crate::text::wrap;

/// A failed opening is tried again after this.
const RETRY: Duration = Duration::from_secs(15);

/// A letter of the session: being opened, failed, or opened.
#[derive(Default)]
pub struct Letter {
    opening: bool,
    opened: Option<SealedLetter>,
    err: String,
    retry_at: Option<Instant>,
}

pub type Letters = HashMap<String, Letter>;

fn local(t: SystemTime) -> time::OffsetDateTime {
    ostrich_core::when::local(time::OffsetDateTime::from(t))
}

/// "31.12.2030 at 18:00", in this computer's time zone.
pub(super) fn day_and_time(t: SystemTime) -> String {
    let t = local(t);
    format!(
        "{:02}.{:02}.{} at {:02}:{:02}",
        t.day(),
        u8::from(t.month()),
        t.year(),
        t.hour(),
        t.minute()
    )
}

/// "in 2 years 3 months", "in 5 days 4 h", "in 3 h 12 min", "in 45 s".
pub(super) fn countdown(d: Duration) -> String {
    let s = d.as_secs() + u64::from(d.subsec_nanos() > 0);
    let days = s / 86400;
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if days >= 365 {
        let mut out = format!("in {}", plural(days / 365, "year", "years"));
        let months = days % 365 / 30;
        if months > 0 {
            out += &format!(" {}", plural(months, "month", "months"));
        }
        out
    } else if days >= 30 {
        let mut out = format!("in {}", plural(days / 30, "month", "months"));
        if !days.is_multiple_of(30) {
            out += &format!(" {} d", days % 30);
        }
        out
    } else if days > 0 {
        let mut out = format!("in {}", plural(days, "day", "days"));
        let h = s % 86400 / 3600;
        if h > 0 {
            out += &format!(" {h} h");
        }
        out
    } else if s >= 3600 {
        format!("in {} h {} min", s / 3600, s % 3600 / 60)
    } else if s >= 60 {
        format!("in {} min {} s", s / 60, s % 60)
    } else {
        format!("in {s} s")
    }
}

/// "31.12.2030 18:00", "31.12.2030" (at 9:00), or from now: "30m", "2h",
/// "3d", "2w", "1y".
pub(super) fn parse_opening(text: &str, now: SystemTime) -> Result<SystemTime, String> {
    let text = text.trim().to_lowercase();
    let bad = || "write it as 31.12.2030 18:00, or as 30m, 2h, 3d, 2w, 1y from now".to_owned();
    let digits: String = text.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let unit = text[digits.len()..].trim();
        if let (Ok(n), true) = (digits.parse::<u64>(), ["m", "min", "h", "d", "w", "y"].contains(&unit)) {
            let nowl = local(now);
            let at = match unit {
                "m" | "min" => nowl + time::Duration::minutes(n as i64),
                "h" => nowl + time::Duration::hours(n as i64),
                "d" => nowl + time::Duration::days(n as i64),
                "w" => nowl + time::Duration::weeks(n as i64),
                _ => nowl.replace_year(nowl.year() + n.min(1000) as i32).map_err(|_| bad())?,
            };
            return Ok(at.into());
        }
    }
    let (day, clock) = match text.split_once(' ') {
        Some((d, c)) => (d, Some(c.trim())),
        None => (text.as_str(), None),
    };
    let parts: Vec<&str> = day.split('.').collect();
    let [d, m, y] = parts[..] else { return Err(bad()) };
    let num = |s: &str, max: usize| (1..=max).contains(&s.len()).then(|| s.parse::<u32>().ok()).flatten();
    let (Some(d), Some(m), Some(y)) = (num(d, 2), num(m, 2), num(y, 4)) else {
        return Err(bad());
    };
    if y < 1000 {
        return Err(bad());
    }
    let (h, min) = match clock {
        None => (9, 0),
        Some(c) => {
            let (h, mi) = c.split_once(':').ok_or_else(bad)?;
            let (Some(h), Some(mi)) = (num(h, 2), (mi.len() == 2).then(|| mi.parse::<u32>().ok()).flatten()) else {
                return Err(bad());
            };
            (h, mi)
        }
    };
    let month = time::Month::try_from(m as u8).map_err(|_| bad())?;
    let date = time::Date::from_calendar_date(y as i32, month, d as u8).map_err(|_| bad())?;
    let t = time::Time::from_hms(h as u8, min as u8, 0).map_err(|_| bad())?;
    let at = ostrich_core::when::assume_local(time::PrimitiveDateTime::new(date, t)).ok_or_else(bad)?;
    Ok(at.into())
}

/// A minute to ten years from now.
pub(super) fn check_opening(at: SystemTime, now: SystemTime) -> Result<(), String> {
    if at < now + Duration::from_secs(60) {
        return Err("choose a time at least a minute from now".into());
    }
    let latest = local(now)
        .replace_year(local(now).year() + sealed::MAX_SEAL_YEARS as i32)
        .map(SystemTime::from)
        .unwrap_or(now + Duration::from_secs(u64::from(sealed::MAX_SEAL_YEARS) * 365 * 86400));
    if at > latest {
        return Err(format!("a letter can be sealed for up to {} years", sealed::MAX_SEAL_YEARS));
    }
    Ok(())
}

impl App {
    /// When the next message opens, then how it is sent.
    pub(super) fn ask_sealing(&mut self) {
        self.open_prompt(
            "Seal the next message until",
            "31.12.2030 18:00",
            "A date and time, or 30m, 2h, 3d, 2w, 1y from now. Nobody can open it before then: not the chat, not you, not the server.",
            20,
            |app, value| {
                let now = SystemTime::now();
                let at = match parse_opening(&value, now).and_then(|at| check_opening(at, now).map(|_| at)) {
                    Ok(at) => at,
                    Err(e) => return app.show_toast(format!("Not sealed: {e}"), true),
                };
                let choose = move |surprise: bool| {
                    move |app: &mut App| {
                        if let Some(c) = &mut app.chat {
                            c.seal = Some((at, surprise));
                        }
                    }
                };
                let menu = Menu::new(
                    format!("Opens {}", day_and_time(at)),
                    vec![
                        Item::new("✉ Envelope: it arrives now and shows when it opens", choose(false)),
                        Item::new("🎁 Surprise: it arrives then (the server knows when)", choose(true)),
                    ],
                );
                app.open_menu(menu);
            },
        );
    }

    /// Opens the open chat's letters whose time has come (every second).
    pub(super) fn open_due_letters(&mut self) {
        let Some(c) = &self.chat else { return };
        let Some(chat) = self.chat_by_id(&c.id).cloned() else { return };
        let now = SystemTime::now();
        let mut due = Vec::new();
        if let Some(me) = self.me() {
            for m in &c.messages {
                if self
                    .letters
                    .get(&m.id)
                    .is_some_and(|l| l.opening || l.opened.is_some() || l.retry_at.is_some_and(|t| t > Instant::now()))
                {
                    continue;
                }
                let Some(letter) = show::payload_of(&me, &chat, m).and_then(|p| p.sealed) else {
                    continue;
                };
                // A little after the round, for the server to have its signature.
                if now < sealed::opening_time(letter.round) + Duration::from_millis(1500) {
                    continue;
                }
                due.push((m.id.clone(), letter));
            }
        }
        for (id, letter) in due {
            self.letters.insert(
                id.clone(),
                Letter {
                    opening: true,
                    ..Default::default()
                },
            );
            let round = letter.round;
            self.with_client(
                move |client| async move {
                    let signature = client.drand_signature(round).await.map_err(|e| super::error_text(&e))?;
                    sealed::open_letter(&letter.r#box, round, &signature)
                        .map(|inner| (inner, letter))
                        .map_err(|e| e.to_string())
                },
                move |app, result| match result {
                    Ok((inner, letter)) => {
                        let mut p = payload::decode_payload(&inner);
                        // A letter inside a letter is not opened again.
                        p.sealed = None;
                        app.opened.insert(id.clone(), p);
                        app.letters.insert(
                            id,
                            Letter {
                                opened: Some(letter),
                                ..Default::default()
                            },
                        );
                    }
                    Err(err) => {
                        app.letters.insert(
                            id,
                            Letter {
                                err,
                                retry_at: Some(Instant::now() + RETRY),
                                ..Default::default()
                            },
                        );
                    }
                },
            );
        }
    }

    /// Under a letter not opened yet, or over an opened one's contents.
    pub(super) fn letter_lines(&self, chat: &Chat, m: &Message, own: bool, w: usize) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
        let p = &self.pal;
        if let Some(letter) = self.letters.get(&m.id).and_then(|l| l.opened.as_ref()) {
            let kind = if letter.surprise { "Surprise letter" } else { "Sealed letter" };
            let note = format!("🔓 {kind}, opened {}", day_and_time(sealed::opening_time(letter.round)));
            return (
                wrap(&note, w).into_iter().map(|l| Line::from(self.italic(l, p.muted))).collect(),
                Vec::new(),
            );
        }
        let Some(me) = self.me() else { return Default::default() };
        let Some(letter) = show::payload_of(&me, chat, m).and_then(|p| p.sealed) else {
            return Default::default();
        };
        let at = sealed::opening_time(letter.round);
        let now = SystemTime::now();
        let detail = match self.letters.get(&m.id) {
            Some(l) if !l.err.is_empty() => format!("Not opened yet: {}. Trying again…", l.err),
            _ if at <= now => "Opening…".to_owned(),
            _ => format!("Opens {}", countdown(at.duration_since(now).unwrap_or_default())),
        };
        let mut lines: Vec<Line<'static>> = wrap(&detail, w).into_iter().map(|l| Line::from(self.seg(l, p.accent))).collect();
        // The server keeps a surprise from the others until then.
        let waiting = m.deliver_at.as_ref().is_some_and(|_| own && at > now);
        if waiting {
            for l in wrap("Only you see it until then: it arrives as a surprise.", w) {
                lines.push(Line::from(self.seg(l, p.muted)));
            }
        }
        (Vec::new(), lines)
    }

    /// The seal over the composer.
    pub(super) fn seal_line(&self, w: usize) -> Option<Line<'static>> {
        let (at, surprise) = self.chat.as_ref()?.seal?;
        let kind = if surprise {
            "🎁 Sent as a surprise, opens"
        } else {
            "✉ Sealed, opens"
        };
        let text = format!(" {kind} {} · Ctrl+P to unseal", day_and_time(at));
        Some(Line::from(self.seg(crate::text::clip(&text, w), self.pal.accent)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_opening_times() {
        let now = SystemTime::now();
        let in_2h = parse_opening("2h", now).unwrap();
        assert_eq!(in_2h.duration_since(now).unwrap().as_secs(), 7200);
        let at = parse_opening("31.12.2030 18:00", now).unwrap();
        assert_eq!(day_and_time(at), "31.12.2030 at 18:00");
        assert_eq!(day_and_time(parse_opening("1.2.2031", now).unwrap()), "01.02.2031 at 09:00");
        assert!(parse_opening("tomorrow", now).is_err());
        assert!(parse_opening("31.02.2030", now).is_err());
        assert!(check_opening(parse_opening("30m", now).unwrap(), now).is_ok());
        assert!(check_opening(now, now).is_err());
        assert!(check_opening(parse_opening("11y", now).unwrap(), now).is_err());
    }

    #[test]
    fn counts_down() {
        assert_eq!(countdown(Duration::from_secs(45)), "in 45 s");
        assert_eq!(countdown(Duration::from_secs(3 * 3600 + 12 * 60)), "in 3 h 12 min");
        assert_eq!(countdown(Duration::from_secs(5 * 86400 + 4 * 3600)), "in 5 days 4 h");
        assert_eq!(countdown(Duration::from_secs(800 * 86400)), "in 2 years 2 months");
    }
}
