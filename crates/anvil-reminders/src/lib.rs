//! Your reminders and tasks: one file, `~/.anvil/reminders.json`, that stays
//! on this device. The assistant adds to it when you ask, and you can change
//! all of it yourself.
//!
//! Times are what a clock on the wall says: 10:00 stays 10:00 when you travel,
//! or when summer time begins.

mod when;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use jiff::ToSpan;
pub use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};

pub use when::{EXAMPLES, parse, plain_request, split_off};

/// The longest thing to be reminded of, in characters.
pub const LONGEST: usize = 300;
/// The most that's open at once: a model in a loop can't fill the disk.
const MOST: usize = 500;
/// How many finished ones are kept.
const KEPT: usize = 50;

/// The time here, now.
pub fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

/// How often it comes back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Never,
    Daily,
    /// Monday to Friday.
    Weekdays,
    Weekly,
    Monthly,
    Yearly,
}

impl Repeat {
    pub const ALL: [Self; 6] = [
        Self::Never,
        Self::Daily,
        Self::Weekdays,
        Self::Weekly,
        Self::Monthly,
        Self::Yearly,
    ];

    /// "every day"; empty for one that doesn't.
    pub fn words(self) -> &'static str {
        match self {
            Self::Never => "",
            Self::Daily => "every day",
            Self::Weekdays => "every weekday",
            Self::Weekly => "every week",
            Self::Monthly => "every month",
            Self::Yearly => "every year",
        }
    }

    /// The `count`th time after `first`. The 31st is the 30th in April, and
    /// the 31st again in May: that's why it counts from the first.
    fn nth(self, first: DateTime, count: i64) -> Option<DateTime> {
        let span = match self {
            Self::Never => return None,
            Self::Daily | Self::Weekdays => jiff::Span::new().try_days(count),
            Self::Weekly => jiff::Span::new().try_weeks(count),
            Self::Monthly => jiff::Span::new().try_months(count),
            Self::Yearly => jiff::Span::new().try_years(count),
        };
        first.checked_add(span.ok()?).ok()
    }

    /// The first time after `after`, of those that started at `first`.
    fn next(self, first: DateTime, after: DateTime) -> Option<DateTime> {
        let days = after.date().since(first.date()).ok()?.get_days();
        let days = i64::from(days).max(0);
        // Not before it: a step or two early, then on from there.
        let mut count = match self {
            Self::Never => return None,
            Self::Daily | Self::Weekdays => days,
            Self::Weekly => days / 7,
            Self::Monthly => days / 31,
            Self::Yearly => days / 366,
        };
        loop {
            let time = self.nth(first, count)?;
            let off = self == Self::Weekdays && when::weekend(time.date());
            if time > after && !off {
                return Some(time);
            }
            count += 1;
        }
    }
}

/// Something to be reminded of, or to do some time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    /// What it's called to the assistant. No two ever have the same.
    pub id: u32,
    pub text: String,
    /// None: a task without a time.
    #[serde(default)]
    pub due: Option<DateTime>,
    #[serde(default)]
    pub repeat: Repeat,
    /// The first time, which the ones after it count from.
    #[serde(default)]
    first: Option<DateTime>,
    /// "Remind me later" moved this one time to here.
    #[serde(default)]
    later: Option<DateTime>,
    /// You were told of this time.
    #[serde(default)]
    told: Option<DateTime>,
    #[serde(default)]
    pub done: Option<DateTime>,
}

impl Reminder {
    /// When you're told next, or were.
    pub fn at(&self) -> Option<DateTime> {
        self.later.or(self.due)
    }

    /// Its time has come, and it isn't done.
    pub fn is_due(&self, now: DateTime) -> bool {
        self.done.is_none() && self.at().is_some_and(|at| at <= now)
    }

    /// "tomorrow at 10:00, every week"; empty without a time.
    pub fn when(&self, now: DateTime) -> String {
        let Some(at) = self.at() else {
            return String::new();
        };
        let mut text = words(at, now);
        if self.repeat != Repeat::Never {
            text = format!("{text}, {}", self.repeat.words());
        }
        text
    }

    fn set(&mut self, due: Option<DateTime>, repeat: Repeat) {
        self.due = due;
        self.repeat = if due.is_some() { repeat } else { Repeat::Never };
        self.first = due;
        (self.later, self.told) = (None, None);
    }

    /// One that repeats goes on to its latest time, if you left some undone.
    fn catch_up(&mut self, now: DateTime) -> bool {
        let mut moved = false;
        while let (Some(first), Some(due)) = (self.first, self.due)
            && self.done.is_none()
            && let Some(next) = self.repeat.next(first, due)
            && next <= now
        {
            // Straight to the last one, however long Anvil was closed.
            self.due = Some(next);
            self.later = None;
            moved = true;
        }
        moved
    }
}

/// "today at 18:00", "tomorrow at 9:00", "Saturday 2 January at 10:00".
pub fn words(at: DateTime, now: DateTime) -> String {
    let time = at.strftime("%-H:%M");
    let day = at.date();
    let days = now
        .date()
        .until(day)
        .map_or(i32::MAX, |days| days.get_days());
    match days {
        -1 => format!("yesterday at {time}"),
        0 => format!("today at {time}"),
        1 => format!("tomorrow at {time}"),
        _ if day.year() == now.year() => format!("{} at {time}", day.strftime("%A %-d %B")),
        _ => format!("{} at {time}", day.strftime("%A %-d %B %Y")),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RemindersError {
    #[error("Say what to be reminded of.")]
    Empty,
    #[error("That's too long for a reminder: keep it under {LONGEST} characters.")]
    TooLong,
    #[error("There are {MOST} open reminders already. Finish or delete some first.")]
    Full,
    #[error("There's no reminder {0}.")]
    Unknown(u32),
    #[error("The reminders couldn't be read ({0}): the file {1} is damaged. Nothing was changed.")]
    Damaged(serde_json::Error, PathBuf),
    #[error("The reminders couldn't be kept: {0}")]
    Io(#[from] std::io::Error),
}

/// What's in the file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Kept {
    next: u32,
    reminders: Vec<Reminder>,
}

/// The file as it was read last.
#[derive(Default)]
struct Read {
    kept: Kept,
    /// The file then: when it was changed, and its size.
    stamp: Option<(SystemTime, u64)>,
}

/// Your reminders. Clones share them.
#[derive(Clone)]
pub struct Reminders {
    path: PathBuf,
    read: Arc<Mutex<Read>>,
}

impl Reminders {
    /// The ones in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            path: home.join("reminders.json"),
            read: Arc::default(),
        }
    }

    /// The ones in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    /// The file, read again if another window of Anvil changed it.
    fn fresh(&self) -> Result<MutexGuard<'_, Read>, RemindersError> {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp = match std::fs::metadata(&self.path) {
            Ok(file) => Some((file.modified()?, file.len())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if stamp != read.stamp {
            let kept = if stamp.is_some() {
                let text = std::fs::read_to_string(&self.path)?;
                serde_json::from_str(&text)
                    .map_err(|error| RemindersError::Damaged(error, self.path.clone()))?
            } else {
                Kept::default()
            };
            *read = Read { kept, stamp };
        }
        Ok(read)
    }

    /// Changes them, on the disk first: what can't be kept isn't changed.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Kept) -> Result<T, RemindersError>,
    ) -> Result<T, RemindersError> {
        let mut read = self.fresh()?;
        let mut kept = read.kept.clone();
        let result = change(&mut kept)?;
        // The latest finished ones.
        let mut done: Vec<_> = kept
            .reminders
            .iter()
            .filter_map(|r| Some((r.done?, r.id)))
            .collect();
        done.sort_unstable();
        let old = &done[..done.len().saturating_sub(KEPT)];
        kept.reminders
            .retain(|r| !old.iter().any(|(_, id)| *id == r.id));

        let folder = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut file, &kept).map_err(std::io::Error::from)?;
        file.flush()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        let now = std::fs::metadata(&self.path)?;
        *read = Read {
            kept,
            stamp: Some((now.modified()?, now.len())),
        };
        Ok(result)
    }

    /// All of them: the open ones by their time, then those without one, then
    /// the finished ones, the latest first.
    pub fn list(&self) -> Result<Vec<Reminder>, RemindersError> {
        let mut list = self.fresh()?.kept.reminders.clone();
        list.sort_by_key(|r| {
            let done = r.done.map(std::cmp::Reverse);
            (done.is_some(), done, r.at().is_none(), r.at(), r.id)
        });
        Ok(list)
    }

    /// Those that aren't done.
    pub fn open(&self) -> Result<Vec<Reminder>, RemindersError> {
        let mut list = self.list()?;
        list.retain(|r| r.done.is_none());
        Ok(list)
    }

    pub fn add(
        &self,
        text: &str,
        due: Option<DateTime>,
        repeat: Repeat,
    ) -> Result<Reminder, RemindersError> {
        let text = tidy(text)?;
        self.change(|kept| {
            let open = kept.reminders.iter().filter(|r| r.done.is_none());
            if open.count() >= MOST {
                return Err(RemindersError::Full);
            }
            kept.next += 1;
            let mut reminder = Reminder {
                id: kept.next,
                text,
                due: None,
                repeat: Repeat::Never,
                first: None,
                later: None,
                told: None,
                done: None,
            };
            reminder.set(due, repeat);
            kept.reminders.push(reminder.clone());
            Ok(reminder)
        })
    }

    fn edit(
        &self,
        id: u32,
        edit: impl FnOnce(&mut Reminder) -> Result<(), RemindersError>,
    ) -> Result<Reminder, RemindersError> {
        self.change(|kept| {
            let reminder = kept.reminders.iter_mut().find(|r| r.id == id);
            let reminder = reminder.ok_or(RemindersError::Unknown(id))?;
            edit(reminder)?;
            Ok(reminder.clone())
        })
    }

    pub fn rename(&self, id: u32, text: &str) -> Result<Reminder, RemindersError> {
        let text = tidy(text)?;
        self.edit(id, |reminder| {
            reminder.text = text;
            Ok(())
        })
    }

    /// Another time, or none.
    pub fn move_to(
        &self,
        id: u32,
        due: Option<DateTime>,
        repeat: Repeat,
    ) -> Result<Reminder, RemindersError> {
        self.edit(id, |reminder| {
            reminder.set(due, repeat);
            reminder.done = None;
            Ok(())
        })
    }

    /// Tells you again then. One that repeats keeps its other times.
    pub fn later(&self, id: u32, until: DateTime) -> Result<Reminder, RemindersError> {
        self.edit(id, |reminder| {
            reminder.later = Some(until);
            reminder.told = None;
            Ok(())
        })
    }

    /// Done. One that repeats goes on to its next time instead.
    pub fn finish(&self, id: u32, now: DateTime) -> Result<Reminder, RemindersError> {
        self.edit(id, |reminder| {
            let after = reminder.due.map(|due| due.max(now));
            let next = reminder.first.zip(after);
            match next.and_then(|(first, after)| reminder.repeat.next(first, after)) {
                Some(next) => {
                    reminder.due = Some(next);
                    (reminder.later, reminder.told) = (None, None);
                }
                None => reminder.done = Some(now),
            }
            Ok(())
        })
    }

    /// Ends it, also one that repeats. It can be found among the finished ones.
    pub fn stop(&self, id: u32, now: DateTime) -> Result<Reminder, RemindersError> {
        self.edit(id, |reminder| {
            reminder.done = Some(now);
            Ok(())
        })
    }

    /// Not done after all.
    pub fn reopen(&self, id: u32) -> Result<Reminder, RemindersError> {
        self.edit(id, |reminder| {
            reminder.done = None;
            Ok(())
        })
    }

    pub fn delete(&self, id: u32) -> Result<(), RemindersError> {
        self.change(|kept| {
            let before = kept.reminders.len();
            kept.reminders.retain(|r| r.id != id);
            if kept.reminders.len() == before {
                return Err(RemindersError::Unknown(id));
            }
            Ok(())
        })
    }

    /// Those whose time has come since the last time this was asked, to tell
    /// you about. Each of them once.
    pub fn tell(&self, now: DateTime) -> Result<Vec<Reminder>, RemindersError> {
        let waits = |r: &Reminder| r.is_due(now) && (r.told != r.at() || r.clone().catch_up(now));
        if !self.fresh()?.kept.reminders.iter().any(waits) {
            return Ok(Vec::new());
        }
        self.change(|kept| {
            let mut told = Vec::new();
            for reminder in &mut kept.reminders {
                reminder.catch_up(now);
                if reminder.is_due(now) && reminder.told != reminder.at() {
                    reminder.told = reminder.at();
                    told.push(reminder.clone());
                }
            }
            told.sort_by_key(|r| (r.at(), r.id));
            Ok(told)
        })
    }
}

fn tidy(text: &str) -> Result<String, RemindersError> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(RemindersError::Empty);
    }
    if text.chars().count() > LONGEST {
        return Err(RemindersError::TooLong);
    }
    Ok(text)
}

/// A moment from now, for "remind me later".
pub fn soon(now: DateTime, minutes: i64) -> DateTime {
    now.saturating_add(minutes.minutes())
}

#[cfg(test)]
mod tests;
