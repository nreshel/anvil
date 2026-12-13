//! Reminders: what to remember, and when, kept in `~/.anvil/reminders.json`.
//!
//! The assistant sets them. The window pops one up when it's due, and on a
//! Mac, macOS shows it too, even with Anvil closed. Only you tick one off,
//! put it off or delete it.

use std::io;
use std::path::{Path, PathBuf};

use jiff::civil::DateTime;
use jiff::{Timestamp, ZonedDateTime as Zoned};
use serde::{Deserialize, Serialize};

/// The longest reminder, in characters.
const TEXT: usize = 200;
/// Reminders named in the assistant's system prompt, at most.
const NAMED: usize = 10;

/// The file of reminders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminders {
    path: PathBuf,
}

/// One reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: u64,
    pub text: String,
    /// When, in seconds since 1970 (UTC).
    pub at: i64,
    /// Ticked off: it's shown no more.
    #[serde(default)]
    pub done: bool,
}

impl Reminders {
    /// The ones in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            path: home.join("reminders.json"),
        }
    }

    /// All of them, soonest first.
    pub fn all(&self) -> Vec<Reminder> {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let mut all: Vec<Reminder> = serde_json::from_str(&text).unwrap_or_default();
        all.sort_by_key(|reminder| (reminder.at, reminder.id));
        all
    }

    /// The ones due at `now` (seconds since 1970) and not ticked off.
    pub fn due(&self, now: i64) -> Vec<Reminder> {
        let all = self.all().into_iter();
        all.filter(|reminder| !reminder.done && reminder.at <= now)
            .collect()
    }

    /// The ones still to come after `now`.
    pub fn coming(&self, now: i64) -> Vec<Reminder> {
        let all = self.all().into_iter();
        all.filter(|reminder| !reminder.done && reminder.at > now)
            .collect()
    }

    /// A new one: `text`, at `at` (seconds since 1970).
    pub fn add(&self, text: &str, at: i64) -> Result<Reminder, String> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Err("text must not be empty".into());
        }
        if text.chars().count() > TEXT {
            return Err(format!(
                "That's too long for a reminder: keep it under {TEXT} characters."
            ));
        }
        let mut all = self.all();
        let id = all.iter().map(|reminder| reminder.id).max().unwrap_or(0) + 1;
        let reminder = Reminder {
            id,
            text,
            at,
            done: false,
        };
        all.push(reminder.clone());
        self.save(&all)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        Ok(reminder)
    }

    /// Ticks off the one with `id`.
    pub fn done(&self, id: u64) -> io::Result<()> {
        self.change(id, |reminder| reminder.done = true)
    }

    /// Moves the one with `id` to `at`.
    pub fn snooze(&self, id: u64, at: i64) -> io::Result<()> {
        self.change(id, |reminder| {
            reminder.at = at;
            reminder.done = false;
        })
    }

    pub fn delete(&self, id: u64) -> io::Result<()> {
        let mut all = self.all();
        all.retain(|reminder| reminder.id != id);
        self.save(&all)
    }

    /// For the assistant: a reminder of `text` at `when`, the user's local
    /// date and time as the model wrote it.
    pub fn set(&self, text: &str, when: &str, now: &Zoned) -> Result<(String, String), String> {
        let at = parse(when, now)?;
        let reminder = self.add(text, at.timestamp().as_second())?;
        let summary = format!(
            "Reminder set for {}: {}",
            when_words(reminder.at, now),
            reminder.text
        );
        Ok((summary.clone(), summary))
    }

    /// The ones to come, for the assistant's system prompt.
    pub fn summary(&self, now: &Zoned) -> String {
        let coming = self.coming(now.timestamp().as_second());
        if coming.is_empty() {
            return "none".into();
        }
        let mut named: Vec<String> = coming
            .iter()
            .take(NAMED)
            .map(|reminder| format!("{} ({})", reminder.text, when_words(reminder.at, now)))
            .collect();
        if coming.len() > NAMED {
            named.push(format!("and {} more", coming.len() - NAMED));
        }
        named.join("; ")
    }

    fn change(&self, id: u64, change: impl FnOnce(&mut Reminder)) -> io::Result<()> {
        let mut all = self.all();
        if let Some(reminder) = all.iter_mut().find(|reminder| reminder.id == id) {
            change(reminder);
        }
        self.save(&all)
    }

    fn save(&self, all: &[Reminder]) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(all).map_err(io::Error::other)?;
        std::fs::write(&self.path, text + "\n")
    }
}

/// `when`, a local date and time like 2026-12-13 09:00, as a time after
/// `now`.
fn parse(when: &str, now: &Zoned) -> Result<Zoned, String> {
    let when = when.trim();
    let example = now.strftime("%Y-%m-%d %H:%M");
    let unread = || format!("Anvil can't read {when} as a time: write it like {example}.");
    let civil: DateTime = when.parse().map_err(|_| unread())?;
    let at = civil
        .to_zoned_datetime(now.time_zone().clone())
        .map_err(|_| unread())?;
    // A minute's grace: "now" was a moment ago.
    if at.timestamp().as_second() < now.timestamp().as_second() - 60 {
        return Err(format!(
            "{when} has passed: it's {} now. Count from then.",
            now_words(now)
        ));
    }
    Ok(at)
}

/// Now, in seconds since 1970.
pub fn seconds_now() -> i64 {
    Timestamp::now().as_second()
}

/// When `at` (seconds since 1970) is, from now, where the user is.
pub fn when_from_now(at: i64) -> String {
    when_words(at, &Zoned::now())
}

/// The day and time `now`, for the model: "Saturday 2026-12-12, 21:40".
pub fn now_words(now: &Zoned) -> String {
    now.strftime("%A %Y-%m-%d, %H:%M").to_string()
}

/// When `at` (seconds since 1970) is, as seen at `now`: "today at 17:00",
/// "tomorrow at 09:00", "Sat 20 Dec at 09:00".
pub fn when_words(at: i64, now: &Zoned) -> String {
    let Ok(at) = Timestamp::from_second(at) else {
        return "some time".into();
    };
    let at = at.to_zoned_datetime(now.time_zone().clone());
    let (day, today) = (at.date(), now.date());
    let time = at.strftime("%H:%M");
    if day == today {
        format!("today at {time}")
    } else if today.tomorrow().is_ok_and(|tomorrow| day == tomorrow) {
        format!("tomorrow at {time}")
    } else if today.yesterday().is_ok_and(|yesterday| day == yesterday) {
        format!("yesterday at {time}")
    } else if day.year() == today.year() {
        format!("{} at {time}", at.strftime("%a %-d %b"))
    } else {
        format!("{} at {time}", at.strftime("%a %-d %b %Y"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    /// Saturday 12 December 2026, 21:40, in UTC.
    fn now() -> Zoned {
        let now: DateTime = "2026-12-12 21:40".parse().unwrap();
        now.to_zoned_datetime(TimeZone::UTC).unwrap()
    }

    #[test]
    fn a_reminder_is_set_from_a_local_time_and_comes_due() {
        let home = tempfile::tempdir().unwrap();
        let reminders = Reminders::at(home.path());
        let now = now();
        assert_eq!(now_words(&now), "Saturday 2026-12-12, 21:40");
        assert_eq!(reminders.summary(&now), "none");
        let (summary, _) = reminders
            .set("Call  mum", "2026-12-13 09:00", &now)
            .unwrap();
        assert_eq!(summary, "Reminder set for tomorrow at 09:00: Call mum");
        reminders.set("Bins out", "2026-12-12T22:00", &now).unwrap();
        reminders.set("Dentist", "2027-01-04 10:30", &now).unwrap();
        assert_eq!(
            reminders.summary(&now),
            "Bins out (today at 22:00); Call mum (tomorrow at 09:00); \
             Dentist (Mon 4 Jan 2027 at 10:30)"
        );
        let at = |text: &str| {
            let all = reminders.all();
            all.into_iter()
                .find(|reminder| reminder.text == text)
                .unwrap()
        };
        let bins = at("Bins out");
        assert!(reminders.due(bins.at - 1).is_empty());
        assert_eq!(reminders.due(bins.at), std::slice::from_ref(&bins));
        // Put off, then ticked off.
        reminders.snooze(bins.id, bins.at + 600).unwrap();
        assert!(reminders.due(bins.at).is_empty());
        reminders.done(bins.id).unwrap();
        assert!(reminders.due(bins.at + 600).is_empty());
        reminders.delete(at("Dentist").id).unwrap();
        assert_eq!(reminders.coming(bins.at).len(), 1);
        assert_eq!(at("Call mum").id, 1);
    }

    #[test]
    fn a_time_that_passed_or_cant_be_read_is_explained() {
        let home = tempfile::tempdir().unwrap();
        let reminders = Reminders::at(home.path());
        let now = now();
        let passed = reminders.set("x", "2026-12-12 09:00", &now).unwrap_err();
        assert_eq!(
            passed,
            "2026-12-12 09:00 has passed: it's Saturday 2026-12-12, 21:40 now. Count from then."
        );
        let unread = reminders.set("x", "tomorrow at 9", &now).unwrap_err();
        assert_eq!(
            unread,
            "Anvil can't read tomorrow at 9 as a time: write it like 2026-12-12 21:40."
        );
        assert!(reminders.set(" ", "2026-12-13 09:00", &now).is_err());
        assert!(reminders.all().is_empty());
        assert_eq!(
            when_words(now.timestamp().as_second() - 86_400, &now),
            "yesterday at 21:40"
        );
    }
}
