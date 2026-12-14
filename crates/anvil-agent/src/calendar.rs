//! Your calendar, for the everyday assistant: what's on, and an event it adds
//! once you agree.
//!
//! On a Mac it's the calendars the Calendar app shows: iCloud's, and Google's
//! or Exchange's once the account is in System Settings → Internet Accounts.
//! Anvil reaches them with EventKit, and macOS asks you once whether it may.
//! Tests use a calendar kept in memory.

use std::sync::{Arc, Mutex, PoisonError};

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime as Zoned};

/// Days one look covers, at most.
const DAYS: usize = 31;
/// Events one look lists, at most.
const LISTED: usize = 60;
/// How long an event lasts when the model gives no end: an hour.
const HOUR: i64 = 60 * 60;

/// One event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub title: String,
    /// When it starts and ends, in seconds since 1970. An all-day one ends a
    /// second before midnight, as EventKit has it.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub place: Option<String>,
    /// The calendar it's in, like "Home".
    pub calendar: String,
}

/// Whether Anvil may see your calendars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// It may.
    Allowed,
    /// macOS asks you the first time the assistant looks.
    NotAsked,
    /// You said no, or whoever manages this Mac did. System Settings can
    /// change that.
    Refused,
    /// Not here: Anvil isn't running as the app on a Mac, so macOS can't ask.
    Unavailable,
}

/// Your calendars.
#[derive(Debug, Clone)]
pub struct Calendar {
    /// Events kept in memory, for tests. None: the Mac's calendars.
    kept: Option<Arc<Mutex<Vec<Event>>>>,
}

/// Whether Anvil may see your calendars, now.
pub fn access() -> Access {
    mac::access()
}

impl Calendar {
    /// The calendars on this Mac. None elsewhere, and when Anvil doesn't run
    /// as the app: macOS can't ask you then.
    pub fn mac() -> Option<Self> {
        (access() != Access::Unavailable).then_some(Self { kept: None })
    }

    /// A calendar kept in memory, with these events. For tests.
    pub fn kept(events: Vec<Event>) -> Self {
        Self {
            kept: Some(Arc::new(Mutex::new(events))),
        }
    }

    /// A kept calendar's events, as they are now.
    pub fn events(&self) -> Vec<Event> {
        self.kept
            .as_ref()
            .map(|kept| kept.lock().unwrap_or_else(PoisonError::into_inner).clone())
            .unwrap_or_default()
    }

    /// For the assistant: what's on from day `from` to day `to` (or that one
    /// day), as `(summary, text)`.
    pub fn check(
        &self,
        from: &str,
        to: Option<&str>,
        now: &Zoned,
    ) -> Result<(String, String), String> {
        let zone = now.time_zone().clone();
        let first = day(from)?;
        let last = match to {
            Some(to) => day(to)?,
            None => first,
        };
        if last < first {
            return Err(format!(
                "{} comes before {}: the first day goes in from.",
                last, first
            ));
        }
        let mut days = 1;
        let mut counting = first;
        while counting < last {
            counting = counting.tomorrow().map_err(|error| error.to_string())?;
            days += 1;
            if days > DAYS {
                return Err(format!("Look at {DAYS} days at most at once."));
            }
        }
        let start = midnight(first, &zone)?;
        let end = midnight(last.tomorrow().map_err(|error| error.to_string())?, &zone)?;
        let mut found = self.between(start, end)?;
        found.sort_by(|a, b| (a.start, &a.title).cmp(&(b.start, &b.title)));

        let span = if first == last {
            day_words(first, now)
        } else {
            format!("{} to {}", day_words(first, now), day_words(last, now))
        };
        if found.is_empty() {
            let summary = format!("Nothing on the calendar for {span}");
            return Ok((summary.clone(), summary + "."));
        }
        let count = found.len();
        found.truncate(LISTED);
        let mut text = String::new();
        let mut shown = None;
        for event in &found {
            let starts = at(event.start, &zone).date().max(first);
            if shown != Some(starts) {
                text.push_str(&format!("{} ({starts}):\n", starts.strftime("%A %-d %B")));
                shown = Some(starts);
            }
            text.push_str(&format!("- {}\n", line(event, &zone)));
        }
        if count > LISTED {
            text.push_str(&format!("And {} more.\n", count - LISTED));
        }
        let events = if count == 1 { "1 event" } else { "events" };
        let summary = match count {
            1 => format!("{events} on the calendar for {span}"),
            _ => format!("{count} {events} on the calendar for {span}"),
        };
        Ok((summary, text.trim_end().to_string()))
    }

    /// For the assistant: adds an event, once you've agreed. `start` and
    /// `end` are local times as the model wrote them.
    pub fn add(
        &self,
        title: &str,
        start: &str,
        end: Option<&str>,
        place: Option<&str>,
        now: &Zoned,
    ) -> Result<(String, String), String> {
        let mut event = planned(title, start, end, place, now)?;
        match &self.kept {
            Some(kept) => {
                event.calendar = "Calendar".into();
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                kept.push(event.clone());
            }
            None => event.calendar = mac::add(&event)?,
        }
        let summary = format!(
            "Added {} to {}: {}",
            event.title,
            event.calendar,
            when_words(&event, now)
        );
        Ok((summary.clone(), summary))
    }

    fn between(&self, start: i64, end: i64) -> Result<Vec<Event>, String> {
        match &self.kept {
            Some(kept) => {
                let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                let found = kept
                    .iter()
                    .filter(|event| event.start < end && event.end > start);
                Ok(found.cloned().collect())
            }
            None => mac::events(start, end),
        }
    }
}

/// The event `add` would make, before it's added: it starts now or later,
/// and ends after it starts.
pub fn planned(
    title: &str,
    start: &str,
    end: Option<&str>,
    place: Option<&str>,
    now: &Zoned,
) -> Result<Event, String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("The event needs a title.".into());
    }
    let (from, to, all_day) = span(start, end, now.time_zone())?;
    if to.timestamp() < now.timestamp() {
        return Err(format!(
            "{} has passed: it's {} now.",
            start.trim(),
            now.strftime("%A %Y-%m-%d, %H:%M")
        ));
    }
    let place = place.map(str::trim).filter(|place| !place.is_empty());
    Ok(Event {
        title,
        start: from.timestamp().as_second(),
        end: to.timestamp().as_second(),
        all_day,
        place: place.map(String::from),
        calendar: String::new(),
    })
}

/// When an event from `start` to `end` is, in words, for the card that asks
/// you: "Mon 14 Dec, 09:30 to 10:30". What the model wrote, if Anvil can't
/// read it.
pub fn when(start: &str, end: Option<&str>) -> String {
    let now = Zoned::now();
    match span(start, end, now.time_zone()) {
        Ok((from, to, all_day)) => when_words(
            &Event {
                title: String::new(),
                start: from.timestamp().as_second(),
                end: to.timestamp().as_second(),
                all_day,
                place: None,
                calendar: String::new(),
            },
            &now,
        ),
        Err(_) => match end {
            Some(end) => format!("{} to {}", start.trim(), end.trim()),
            None => start.trim().to_string(),
        },
    }
}

/// Where `start` and `end` are, and whether it's all day. An all-day one is
/// written as a date; no end is an hour, or that one day; an end that's only
/// a time is on the day it starts.
fn span(start: &str, end: Option<&str>, zone: &TimeZone) -> Result<(Zoned, Zoned, bool), String> {
    let (from, all_day) = moment(start, zone)?;
    let to = match end.map(str::trim).filter(|end| !end.is_empty()) {
        None if all_day => end_of(from.date(), zone)?,
        None => at(from.timestamp().as_second() + HOUR, zone),
        Some(end) if all_day => end_of(moment(end, zone)?.0.date(), zone)?,
        Some(end) => match end.parse::<Time>() {
            Ok(time) => local(from.date().to_datetime(time), zone, end)?,
            Err(_) => moment(end, zone)?.0,
        },
    };
    if to <= from {
        return Err(format!(
            "It ends before it starts: {} to {}.",
            start.trim(),
            end.unwrap_or_default().trim()
        ));
    }
    Ok((from, to, all_day))
}

/// A local time the model wrote, and whether it's a whole day.
fn moment(text: &str, zone: &TimeZone) -> Result<(Zoned, bool), String> {
    let text = text.trim();
    if !text.contains([' ', 'T'])
        && let Ok(date) = text.parse::<Date>()
    {
        return Ok((midnight_at(date, zone)?, true));
    }
    let civil: DateTime = text.parse().map_err(|_| {
        format!("Anvil can't read {text} as a time: write it like 2026-12-14 09:30, or 2026-12-14 for all day.")
    })?;
    Ok((local(civil, zone, text)?, false))
}

/// A day the model wrote, as YYYY-MM-DD. A time after it is left out.
fn day(text: &str) -> Result<Date, String> {
    let text = text.trim();
    let date = text.split([' ', 'T']).next().unwrap_or(text);
    date.parse()
        .map_err(|_| format!("Anvil can't read {text} as a day: write it like 2026-12-14."))
}

fn local(civil: DateTime, zone: &TimeZone, text: &str) -> Result<Zoned, String> {
    civil
        .to_zoned_datetime(zone.clone())
        .map_err(|_| format!("{text} isn't a time there is, where the user is."))
}

fn midnight_at(date: Date, zone: &TimeZone) -> Result<Zoned, String> {
    local(date.to_datetime(Time::midnight()), zone, &date.to_string())
}

/// The start of `date`, in seconds since 1970.
fn midnight(date: Date, zone: &TimeZone) -> Result<i64, String> {
    Ok(midnight_at(date, zone)?.timestamp().as_second())
}

/// A second before the next midnight: where an all-day event ends.
fn end_of(date: Date, zone: &TimeZone) -> Result<Zoned, String> {
    let next = date.tomorrow().map_err(|error| error.to_string())?;
    Ok(at(midnight(next, zone)? - 1, zone))
}

fn at(seconds: i64, zone: &TimeZone) -> Zoned {
    Timestamp::from_second(seconds)
        .unwrap_or_default()
        .to_zoned_datetime(zone.clone())
}

/// "Mon 14 Dec", with the year when it isn't this one.
fn day_words(date: Date, now: &Zoned) -> String {
    if date.year() == now.date().year() {
        date.strftime("%a %-d %b").to_string()
    } else {
        date.strftime("%a %-d %b %Y").to_string()
    }
}

/// When `event` is: "Mon 14 Dec, 09:30 to 10:30", "Mon 14 Dec, all day".
fn when_words(event: &Event, now: &Zoned) -> String {
    let zone = now.time_zone();
    let (from, to) = (at(event.start, zone), at(event.end, zone));
    let (first, last) = (from.date(), to.date());
    match (event.all_day, first == last) {
        (true, true) => format!("{}, all day", day_words(first, now)),
        (true, false) => format!(
            "{} to {}, all day",
            day_words(first, now),
            day_words(last, now)
        ),
        (false, true) => format!(
            "{}, {} to {}",
            day_words(first, now),
            from.strftime("%H:%M"),
            to.strftime("%H:%M")
        ),
        (false, false) => format!(
            "{} {} to {} {}",
            day_words(first, now),
            from.strftime("%H:%M"),
            day_words(last, now),
            to.strftime("%H:%M")
        ),
    }
}

/// One event in a day's list: "09:30–10:00 Dentist, at 12 High St (Home)".
fn line(event: &Event, zone: &TimeZone) -> String {
    let (from, to) = (at(event.start, zone), at(event.end, zone));
    let time = if event.all_day {
        "All day:".to_string()
    } else if from.date() == to.date() {
        format!("{}–{}", from.strftime("%H:%M"), to.strftime("%H:%M"))
    } else {
        format!(
            "{} to {}",
            from.strftime("%H:%M"),
            to.strftime("%a %-d %b %H:%M")
        )
    };
    let mut line = format!("{time} {}", event.title);
    if let Some(place) = &event.place {
        line.push_str(&format!(", at {place}"));
    }
    if !event.calendar.is_empty() {
        line.push_str(&format!(" ({})", event.calendar));
    }
    line
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEvent, EKEventStore, EKSpan};
    use objc2_foundation::{NSBundle, NSDate, NSError, NSString};

    use super::{Access, Event};

    /// How long you have to answer macOS's question.
    const ANSWER: Duration = Duration::from_secs(120);
    const REFUSED: &str = "Anvil isn't allowed to see the user's calendars. They can allow it in System Settings → Privacy & Security → Calendars.";
    const UNAVAILABLE: &str =
        "Anvil can see calendars only when it runs as the Anvil app, which macOS can ask about.";

    pub(super) fn access() -> Access {
        // The words macOS shows when it asks. Without them it's not running
        // as Anvil.app, and macOS wouldn't ask.
        let key = NSString::from_str("NSCalendarsFullAccessUsageDescription");
        if NSBundle::mainBundle()
            .objectForInfoDictionaryKey(&key)
            .is_none()
        {
            return Access::Unavailable;
        }
        // SAFETY: a question about Anvil itself, answered at once.
        let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
        match status {
            EKAuthorizationStatus::FullAccess => Access::Allowed,
            EKAuthorizationStatus::NotDetermined => Access::NotAsked,
            _ => Access::Refused,
        }
    }

    /// The calendars, once Anvil may see them. macOS asks you first, the
    /// first time.
    fn store() -> Result<Retained<EKEventStore>, String> {
        match access() {
            Access::Allowed => {}
            Access::NotAsked => ask()?,
            Access::Refused => return Err(REFUSED.into()),
            Access::Unavailable => return Err(UNAVAILABLE.into()),
        }
        // SAFETY: a new store, made after Anvil was let in.
        Ok(unsafe { EKEventStore::new() })
    }

    /// Shows macOS's own question, and waits for your answer.
    fn ask() -> Result<(), String> {
        let (sender, answer) = mpsc::channel();
        let answered = RcBlock::new(move |allowed: Bool, _: *mut NSError| {
            // Nobody's waiting any more, if it took too long. That's fine.
            let _ = sender.send(allowed.as_bool());
        });
        // SAFETY: a new store; it lives until the answer comes, below.
        let store = unsafe { EKEventStore::new() };
        let handler = RcBlock::as_ptr(&answered);
        if objc2::available!(macos = 14.0) {
            // SAFETY: `handler` is a block that takes what the method gives
            // it, and EventKit keeps its own copy until it's called.
            unsafe { store.requestFullAccessToEventsWithCompletion(handler) };
        } else {
            // SAFETY: as above. This is how macOS 13 and older ask.
            #[allow(deprecated)]
            unsafe {
                store.requestAccessToEntityType_completion(EKEntityType::Event, handler)
            };
        }
        let answer = answer.recv_timeout(ANSWER);
        drop(store);
        match answer {
            Ok(true) => Ok(()),
            Ok(false) => Err(REFUSED.into()),
            Err(_) => Err("No one answered macOS's question about the calendars.".into()),
        }
    }

    pub(super) fn events(start: i64, end: i64) -> Result<Vec<Event>, String> {
        let store = store()?;
        // SAFETY: a search made by the store it's given to; it only reads.
        let found = unsafe {
            let search = store.predicateForEventsWithStartDate_endDate_calendars(
                &date(start),
                &date(end),
                None,
            );
            store.eventsMatchingPredicate(&search)
        };
        Ok(found.iter().map(|event| event_of(&event)).collect())
    }

    /// Adds `event` to your default calendar, and says which that is.
    pub(super) fn add(event: &Event) -> Result<String, String> {
        let store = store()?;
        // SAFETY: a new event of this store, which it saves; each value is
        // of the type the setter takes.
        unsafe {
            let calendar = store.defaultCalendarForNewEvents().ok_or(
                "There's no calendar to add events to: the user can make one in the Calendar app.",
            )?;
            let new = EKEvent::eventWithEventStore(&store);
            new.setTitle(Some(&NSString::from_str(&event.title)));
            new.setAllDay(event.all_day);
            new.setStartDate(Some(&date(event.start)));
            new.setEndDate(Some(&date(event.end)));
            if let Some(place) = &event.place {
                new.setLocation(Some(&NSString::from_str(place)));
            }
            new.setCalendar(Some(&calendar));
            store
                .saveEvent_span_error(&new, EKSpan::ThisEvent)
                .map_err(|error| {
                    format!(
                        "The calendar didn't take it: {}",
                        error.localizedDescription()
                    )
                })?;
            Ok(calendar.title().to_string())
        }
    }

    fn event_of(event: &EKEvent) -> Event {
        // SAFETY: these only read an event the store gave.
        unsafe {
            let place = event.location().map(|place| place.to_string());
            Event {
                title: event.title().to_string(),
                start: seconds(&event.startDate()),
                end: seconds(&event.endDate()),
                all_day: event.isAllDay(),
                place: place.filter(|place| !place.trim().is_empty()),
                calendar: event
                    .calendar()
                    .map(|calendar| calendar.title().to_string())
                    .unwrap_or_default(),
            }
        }
    }

    fn date(seconds: i64) -> Retained<NSDate> {
        NSDate::dateWithTimeIntervalSince1970(seconds as f64)
    }

    fn seconds(date: &NSDate) -> i64 {
        date.timeIntervalSince1970().round() as i64
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    use super::{Access, Event};

    const ELSEWHERE: &str = "Anvil reaches calendars on a Mac only, for now.";

    pub(super) fn access() -> Access {
        Access::Unavailable
    }

    pub(super) fn events(_: i64, _: i64) -> Result<Vec<Event>, String> {
        Err(ELSEWHERE.into())
    }

    pub(super) fn add(_: &Event) -> Result<String, String> {
        Err(ELSEWHERE.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sunday 13 December 2026, 10:00, in UTC.
    fn now() -> Zoned {
        let now: DateTime = "2026-12-13 10:00".parse().unwrap();
        now.to_zoned_datetime(TimeZone::UTC).unwrap()
    }

    fn event(title: &str, start: &str, end: &str, all_day: bool) -> Event {
        let seconds = |text: &str| {
            let civil: DateTime = text.parse().unwrap();
            let zoned = civil.to_zoned_datetime(TimeZone::UTC).unwrap();
            zoned.timestamp().as_second()
        };
        Event {
            title: title.into(),
            start: seconds(start),
            end: seconds(end),
            all_day,
            place: None,
            calendar: "Home".into(),
        }
    }

    #[test]
    fn whats_on_is_listed_by_day() {
        let mut dentist = event("Dentist", "2026-12-14 09:30", "2026-12-14 10:00", false);
        dentist.place = Some("12 High St".into());
        let calendar = Calendar::kept(vec![
            event("Party", "2026-12-15 20:00", "2026-12-16 01:00", false),
            dentist,
            event(
                "Mum's birthday",
                "2026-12-14 00:00",
                "2026-12-14 23:59:59",
                true,
            ),
            event("Last week", "2026-12-07 09:00", "2026-12-07 10:00", false),
        ]);
        let now = now();

        let (summary, text) = calendar.check("2026-12-14", None, &now).unwrap();
        assert_eq!(summary, "2 events on the calendar for Mon 14 Dec");
        assert_eq!(
            text,
            "Monday 14 December (2026-12-14):\n\
             - All day: Mum's birthday (Home)\n\
             - 09:30–10:00 Dentist, at 12 High St (Home)"
        );

        let (summary, text) = calendar
            .check("2026-12-15", Some("2026-12-20"), &now)
            .unwrap();
        assert_eq!(
            summary,
            "1 event on the calendar for Tue 15 Dec to Sun 20 Dec"
        );
        assert_eq!(
            text,
            "Tuesday 15 December (2026-12-15):\n- 20:00 to Wed 16 Dec 01:00 Party (Home)"
        );

        let (summary, text) = calendar.check("2027-01-04 09:00", None, &now).unwrap();
        assert_eq!(summary, "Nothing on the calendar for Mon 4 Jan 2027");
        assert_eq!(text, "Nothing on the calendar for Mon 4 Jan 2027.");

        let error = calendar
            .check("2026-12-20", Some("2026-12-14"), &now)
            .unwrap_err();
        assert!(error.contains("comes before"), "{error}");
        let error = calendar
            .check("2026-12-01", Some("2027-02-01"), &now)
            .unwrap_err();
        assert_eq!(error, "Look at 31 days at most at once.");
        let error = calendar.check("next monday", None, &now).unwrap_err();
        assert!(error.contains("write it like 2026-12-14"), "{error}");
    }

    #[test]
    fn an_event_is_planned_from_local_times() {
        let now = now();
        let hour = planned("  Call   Sam ", "2026-12-14 09:30", None, None, &now).unwrap();
        assert_eq!(hour.title, "Call Sam");
        assert_eq!(hour.end - hour.start, HOUR);
        assert!(!hour.all_day);
        assert_eq!(when_words(&hour, &now), "Mon 14 Dec, 09:30 to 10:30");

        let lunch = planned(
            "Lunch",
            "2026-12-14 12:00",
            Some("13:30"),
            Some(" Café "),
            &now,
        );
        let lunch = lunch.unwrap();
        assert_eq!(lunch.place.as_deref(), Some("Café"));
        assert_eq!(when_words(&lunch, &now), "Mon 14 Dec, 12:00 to 13:30");

        let trip = planned("Trip", "2026-12-14", Some("2026-12-16"), None, &now).unwrap();
        assert!(trip.all_day);
        assert_eq!(when_words(&trip, &now), "Mon 14 Dec to Wed 16 Dec, all day");
        let today = planned("Errands", "2026-12-13", None, None, &now).unwrap();
        assert_eq!(when_words(&today, &now), "Sun 13 Dec, all day");

        let error = planned("Gone", "2026-12-12 09:00", None, None, &now).unwrap_err();
        assert!(error.contains("has passed"), "{error}");
        let error = planned("Odd", "2026-12-14 09:00", Some("08:00"), None, &now).unwrap_err();
        assert!(error.contains("ends before it starts"), "{error}");
        let error = planned("", "2026-12-14 09:00", None, None, &now).unwrap_err();
        assert_eq!(error, "The event needs a title.");
        let error = planned("Soon", "tomorrow at 9", None, None, &now).unwrap_err();
        assert!(error.contains("write it like 2026-12-14 09:30"), "{error}");
    }

    #[test]
    fn an_added_event_is_on_the_calendar() {
        let calendar = Calendar::kept(Vec::new());
        let now = now();
        let (summary, _) = calendar
            .add(
                "Dentist",
                "2026-12-14 09:30",
                Some("2026-12-14 10:15"),
                None,
                &now,
            )
            .unwrap();
        assert_eq!(
            summary,
            "Added Dentist to Calendar: Mon 14 Dec, 09:30 to 10:15"
        );
        assert_eq!(calendar.events().len(), 1);
        let (summary, _) = calendar.check("2026-12-14", None, &now).unwrap();
        assert_eq!(summary, "1 event on the calendar for Mon 14 Dec");
    }
}
