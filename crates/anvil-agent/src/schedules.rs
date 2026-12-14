//! Scheduled tasks: something for the assistant to do on its own at a time,
//! once or again and again, like "Every Monday at 9, plan my week". Kept in
//! `~/.anvil/schedules.json`.
//!
//! The assistant sets them, once you agree. The window starts each one as a
//! new chat when it's due. Only you pause or delete one.

use std::io;
use std::path::{Path, PathBuf};

use anvil_tools::{Day, Repeat};
use jiff::civil::{Date, Time, Weekday};
use jiff::{Timestamp, ZonedDateTime as Zoned};
use serde::{Deserialize, Serialize};

/// The longest task, in characters.
const TASK: usize = 500;
/// A run this late still happens (the Mac slept, or Anvil was closed); a
/// later one is missed, and it runs next time.
pub const LATE: i64 = 12 * 3600;
/// Scheduled tasks named in the assistant's system prompt, at most.
const NAMED: usize = 10;

/// The file of scheduled tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedules {
    path: PathBuf,
}

/// One scheduled task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: u64,
    /// What the assistant is asked, as if you wrote it.
    pub task: String,
    pub repeat: Repeat,
    /// Local time, as HH:MM.
    pub time: String,
    /// For once: the day, as YYYY-MM-DD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// For weekly: the days.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Day>,
    /// Paused: it doesn't run until you go on with it.
    #[serde(default)]
    pub paused: bool,
    /// When it runs next, in seconds since 1970. None: never again.
    pub next: Option<i64>,
    /// When it last ran.
    #[serde(default)]
    pub last: Option<i64>,
    /// When it should have run last, but Anvil wasn't open (or was busy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<i64>,
}

/// When a task scheduled like this runs, in words: "every Monday at 09:00".
pub fn when(repeat: Repeat, time: &str, date: Option<&str>, days: &[Day]) -> String {
    let schedule = Schedule {
        id: 0,
        task: String::new(),
        repeat,
        time: self::time(time).map_or(time.trim().to_string(), |time| {
            time.strftime("%H:%M").to_string()
        }),
        date: date.map(str::to_string),
        days: days.to_vec(),
        paused: false,
        next: None,
        last: None,
        missed: None,
    };
    schedule.when()
}

impl Schedule {
    /// When it runs, in words: "every Monday at 09:00".
    pub fn when(&self) -> String {
        let time = &self.time;
        match self.repeat {
            Repeat::Once => match &self.date {
                Some(date) => match date.parse::<Date>() {
                    Ok(day) => format!("once, {} at {time}", day.strftime("%a %-d %b %Y")),
                    Err(_) => format!("once, {date} at {time}"),
                },
                None => format!("once at {time}"),
            },
            Repeat::Daily => format!("every day at {time}"),
            Repeat::Weekdays => format!("on weekdays at {time}"),
            Repeat::Weekly => {
                let mut days: Vec<Day> = self.days.clone();
                days.sort();
                days.dedup();
                let names: Vec<&str> = days.iter().map(|day| day_name(*day)).collect();
                let names = match names.as_slice() {
                    [] => "week".to_string(),
                    [one] => (*one).to_string(),
                    [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
                };
                format!("every {names} at {time}")
            }
        }
    }

    /// When it runs after `after`, if it runs again.
    fn next_after(&self, after: &Zoned) -> Result<Option<i64>, String> {
        let time = time(&self.time)?;
        let zone = after.time_zone().clone();
        let at = |date: Date| {
            date.to_datetime(time)
                .to_zoned_datetime(zone.clone())
                .map(|at| at.timestamp().as_second())
                .map_err(|error| error.to_string())
        };
        let later = |seconds: i64| seconds > after.timestamp().as_second();
        if self.repeat == Repeat::Once {
            let date = self
                .date
                .as_deref()
                .ok_or("A task scheduled once needs its day.")?;
            let date: Date = date.trim().parse().map_err(|_| {
                format!("Anvil can't read {date} as a day: write it like 2026-12-14.")
            })?;
            let once = at(date)?;
            return Ok(later(once).then_some(once));
        }
        if self.repeat == Repeat::Weekly && self.days.is_empty() {
            return Err("A weekly task needs its days, like [\"monday\"].".into());
        }
        let mut date = after.date();
        // Today, and each day of the next week: one of them fits.
        for _ in 0..=7 {
            let fits = match self.repeat {
                Repeat::Daily => true,
                Repeat::Weekdays => !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday),
                Repeat::Weekly => self.days.iter().any(|day| weekday(*day) == date.weekday()),
                Repeat::Once => false,
            };
            let when = at(date)?;
            if fits && later(when) {
                return Ok(Some(when));
            }
            date = date.tomorrow().map_err(|error| error.to_string())?;
        }
        Ok(None)
    }
}

impl Schedules {
    /// The ones in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            path: home.join("schedules.json"),
        }
    }

    /// All of them, in the order they were made.
    pub fn all(&self) -> Vec<Schedule> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// The ones to run now: due, and not paused. The longest due first.
    pub fn due(&self, now: i64) -> Vec<Schedule> {
        let mut due: Vec<Schedule> = self
            .all()
            .into_iter()
            .filter(|schedule| !schedule.paused && schedule.next.is_some_and(|next| next <= now))
            .collect();
        due.sort_by_key(|schedule| schedule.next);
        due
    }

    /// For the assistant: `task`, scheduled as the model wrote it, as
    /// `(summary, text)`.
    pub fn set(
        &self,
        task: &str,
        repeat: Repeat,
        time: &str,
        date: Option<&str>,
        days: &[Day],
        now: &Zoned,
    ) -> Result<(String, String), String> {
        let schedule = self.add(task, repeat, time, date, days, now)?;
        let next = schedule.next.map(|next| crate::when_words(next, now));
        let summary = format!("Scheduled {}: {}", schedule.when(), schedule.task);
        let text = match next {
            Some(next) => format!("{summary}. It runs first {next}, as a new chat."),
            None => summary.clone(),
        };
        Ok((summary, text))
    }

    /// Adds a scheduled task, after `now`.
    pub fn add(
        &self,
        task: &str,
        repeat: Repeat,
        time: &str,
        date: Option<&str>,
        days: &[Day],
        now: &Zoned,
    ) -> Result<Schedule, String> {
        let task = task.split_whitespace().collect::<Vec<_>>().join(" ");
        if task.is_empty() {
            return Err("Say what to do.".into());
        }
        let task: String = task.chars().take(TASK).collect();
        let mut schedule = Schedule {
            id: 0,
            task,
            repeat,
            time: self::time(time)?.strftime("%H:%M").to_string(),
            date: date.map(|date| date.trim().to_string()),
            days: days.to_vec(),
            paused: false,
            next: None,
            last: None,
            missed: None,
        };
        schedule.next = schedule.next_after(now)?;
        if schedule.next.is_none() {
            return Err(format!(
                "{} has passed: it's {} now.",
                schedule.when(),
                crate::now_words(now)
            ));
        }
        let mut all = self.all();
        schedule.id = all.iter().map(|one| one.id).max().unwrap_or(0) + 1;
        all.push(schedule.clone());
        self.save(&all).map_err(|error| error.to_string())?;
        Ok(schedule)
    }

    /// Schedule `id` started now: it runs next at its next time.
    pub fn started(&self, id: u64) -> io::Result<()> {
        self.moved_on(id, true, &Zoned::now())
    }

    /// Schedule `id` was due long ago: it's missed this time.
    pub fn missed(&self, id: u64) -> io::Result<()> {
        self.moved_on(id, false, &Zoned::now())
    }

    /// Pauses schedule `id`, or goes on with it from now.
    pub fn set_paused(&self, id: u64, paused: bool) -> io::Result<()> {
        self.pause(id, paused, &Zoned::now())
    }

    /// Schedule `id` ran at `now` (or was missed, if `ran` is false): when
    /// does it run next?
    fn moved_on(&self, id: u64, ran: bool, now: &Zoned) -> io::Result<()> {
        self.change(id, |schedule| {
            if ran {
                schedule.last = Some(now.timestamp().as_second());
                schedule.missed = None;
            } else {
                schedule.missed = schedule.next;
            }
            schedule.next = schedule.next_after(now).ok().flatten();
        })
    }

    /// Pauses schedule `id`, or goes on with it from `now`.
    fn pause(&self, id: u64, paused: bool, now: &Zoned) -> io::Result<()> {
        self.change(id, |schedule| {
            schedule.paused = paused;
            if !paused {
                schedule.next = schedule.next_after(now).ok().flatten();
            }
        })
    }

    pub fn delete(&self, id: u64) -> io::Result<()> {
        let mut all = self.all();
        all.retain(|schedule| schedule.id != id);
        self.save(&all)
    }

    /// The ones still to run, for the assistant's system prompt.
    pub fn summary(&self) -> String {
        let all: Vec<Schedule> = self
            .all()
            .into_iter()
            .filter(|schedule| schedule.next.is_some())
            .collect();
        if all.is_empty() {
            return "none".into();
        }
        let mut named: Vec<String> = all
            .iter()
            .take(NAMED)
            .map(|schedule| {
                let paused = if schedule.paused { ", paused" } else { "" };
                format!("{} ({}{paused})", schedule.task, schedule.when())
            })
            .collect();
        if all.len() > NAMED {
            named.push(format!("and {} more", all.len() - NAMED));
        }
        named.join("; ")
    }

    fn change(&self, id: u64, change: impl FnOnce(&mut Schedule)) -> io::Result<()> {
        let mut all = self.all();
        if let Some(schedule) = all.iter_mut().find(|schedule| schedule.id == id) {
            change(schedule);
        }
        self.save(&all)
    }

    fn save(&self, all: &[Schedule]) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(all).map_err(io::Error::other)?;
        std::fs::write(&self.path, text + "\n")
    }
}

/// A time of day the model wrote, as HH:MM (or H:MM).
fn time(text: &str) -> Result<Time, String> {
    let text = text.trim();
    let padded = match text.split_once(':') {
        Some((hour, _)) if hour.len() == 1 => format!("0{text}"),
        _ => text.to_string(),
    };
    padded
        .parse()
        .map_err(|_| format!("Anvil can't read {text} as a time of day: write it like 09:00."))
}

fn weekday(day: Day) -> Weekday {
    match day {
        Day::Monday => Weekday::Monday,
        Day::Tuesday => Weekday::Tuesday,
        Day::Wednesday => Weekday::Wednesday,
        Day::Thursday => Weekday::Thursday,
        Day::Friday => Weekday::Friday,
        Day::Saturday => Weekday::Saturday,
        Day::Sunday => Weekday::Sunday,
    }
}

fn day_name(day: Day) -> &'static str {
    match day {
        Day::Monday => "Monday",
        Day::Tuesday => "Tuesday",
        Day::Wednesday => "Wednesday",
        Day::Thursday => "Thursday",
        Day::Friday => "Friday",
        Day::Saturday => "Saturday",
        Day::Sunday => "Sunday",
    }
}

/// `seconds` since 1970, where `now` is.
pub fn local(seconds: i64, now: &Zoned) -> Zoned {
    Timestamp::from_second(seconds)
        .unwrap_or_default()
        .to_zoned_datetime(now.time_zone().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    /// `text` in UTC: Sunday 13 December 2026 is a Sunday.
    fn at(text: &str) -> Zoned {
        let civil: DateTime = text.parse().unwrap();
        civil.to_zoned_datetime(TimeZone::UTC).unwrap()
    }

    fn next(schedules: &Schedules, id: u64) -> String {
        let schedule = schedules
            .all()
            .into_iter()
            .find(|one| one.id == id)
            .unwrap();
        local(schedule.next.unwrap(), &at("2026-12-13 10:00"))
            .strftime("%a %Y-%m-%d %H:%M")
            .to_string()
    }

    #[test]
    fn each_kind_runs_next_when_it_should() {
        let home = tempfile::tempdir().unwrap();
        let schedules = Schedules::at(home.path());
        let now = at("2026-12-13 10:00");
        let plan = schedules
            .add(
                "Plan  my week",
                Repeat::Weekly,
                "9:00",
                None,
                &[Day::Monday],
                &now,
            )
            .unwrap();
        assert_eq!(plan.task, "Plan my week");
        assert_eq!(plan.when(), "every Monday at 09:00");
        assert_eq!(next(&schedules, plan.id), "Mon 2026-12-14 09:00");
        let news = schedules
            .add("News", Repeat::Daily, "08:30", None, &[], &now)
            .unwrap();
        assert_eq!(next(&schedules, news.id), "Mon 2026-12-14 08:30");
        let late = schedules
            .add("Tidy", Repeat::Daily, "22:00", None, &[], &now)
            .unwrap();
        assert_eq!(next(&schedules, late.id), "Sun 2026-12-13 22:00");
        let work = schedules
            .add("Mail", Repeat::Weekdays, "07:00", None, &[], &now)
            .unwrap();
        assert_eq!(work.when(), "on weekdays at 07:00");
        assert_eq!(next(&schedules, work.id), "Mon 2026-12-14 07:00");
        let days = [Day::Friday, Day::Tuesday];
        let gym = schedules
            .add("Gym", Repeat::Weekly, "18:00", None, &days, &now)
            .unwrap();
        assert_eq!(gym.when(), "every Tuesday and Friday at 18:00");
        assert_eq!(next(&schedules, gym.id), "Tue 2026-12-15 18:00");
        let once = schedules
            .add("Pack", Repeat::Once, "19:00", Some("2026-12-20"), &[], &now)
            .unwrap();
        assert_eq!(once.when(), "once, Sun 20 Dec 2026 at 19:00");

        // After a run: the next one. A one-off doesn't run again.
        let monday = at("2026-12-14 09:00");
        schedules.moved_on(plan.id, true, &monday).unwrap();
        assert_eq!(next(&schedules, plan.id), "Mon 2026-12-21 09:00");
        schedules
            .moved_on(once.id, true, &at("2026-12-20 19:00"))
            .unwrap();
        let once = schedules
            .all()
            .into_iter()
            .find(|one| one.id == once.id)
            .unwrap();
        assert_eq!((once.next, once.last.is_some()), (None, true));
        // Missed: it says when, and runs next time.
        let due = schedules
            .all()
            .into_iter()
            .find(|one| one.id == late.id)
            .unwrap()
            .next;
        schedules
            .moved_on(late.id, false, &at("2026-12-14 12:00"))
            .unwrap();
        let late = schedules
            .all()
            .into_iter()
            .find(|one| one.id == late.id)
            .unwrap();
        assert_eq!((late.missed, late.last), (due, None));
        assert_eq!(next(&schedules, late.id), "Mon 2026-12-14 22:00");

        let due: Vec<String> = schedules
            .due(monday.timestamp().as_second())
            .into_iter()
            .map(|one| one.task)
            .collect();
        assert_eq!(due, ["Mail", "News"]);
        assert!(
            schedules
                .summary()
                .starts_with("Plan my week (every Monday at 09:00); News")
        );
    }

    #[test]
    fn a_paused_one_waits_and_mistakes_are_said() {
        let home = tempfile::tempdir().unwrap();
        let schedules = Schedules::at(home.path());
        let now = at("2026-12-13 10:00");
        let news = schedules
            .add("News", Repeat::Daily, "08:00", None, &[], &now)
            .unwrap();
        schedules.pause(news.id, true, &now).unwrap();
        let later = at("2026-12-16 12:00");
        assert!(schedules.due(later.timestamp().as_second()).is_empty());
        assert!(schedules.summary().contains("paused"));
        schedules.pause(news.id, false, &later).unwrap();
        assert_eq!(next(&schedules, news.id), "Thu 2026-12-17 08:00");
        schedules.delete(news.id).unwrap();
        assert!(schedules.all().is_empty());

        let error = schedules
            .add("Gym", Repeat::Weekly, "18:00", None, &[], &now)
            .unwrap_err();
        assert!(error.contains("needs its days"), "{error}");
        let error = schedules.add("Pack", Repeat::Once, "09:00", Some("2026-12-01"), &[], &now);
        assert!(error.unwrap_err().contains("has passed"));
        let error = schedules
            .add("News", Repeat::Daily, "morning", None, &[], &now)
            .unwrap_err();
        assert!(error.contains("write it like 09:00"), "{error}");
        let error = schedules
            .add(" ", Repeat::Daily, "08:00", None, &[], &now)
            .unwrap_err();
        assert_eq!(error, "Say what to do.");
        let (summary, text) = schedules
            .set(
                "Plan my week",
                Repeat::Weekly,
                "09:00",
                None,
                &[Day::Monday],
                &now,
            )
            .unwrap();
        assert_eq!(summary, "Scheduled every Monday at 09:00: Plan my week");
        assert!(
            text.ends_with("It runs first tomorrow at 09:00, as a new chat."),
            "{text}"
        );
    }
}
