//! When a reminder is due, from words: "tomorrow at 10", "in 20 minutes",
//! "every weekday at 8:30", "2026-12-31 18:00". Small models work dates out
//! badly, so they pass on what you said and this does it.

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::{Span, ToSpan};

use crate::Repeat;

/// What's shown when it can't be read, to people and models alike.
pub const EXAMPLES: &str = "Write it like \"tomorrow at 10:00\", \"in 20 minutes\", \"friday at \
     18:30\", \"every weekday at 8:00\" or \"2026-12-31 9:00\".";

/// A day without a time.
const MORNING: i8 = 9;

/// What `words` mean, `now`.
pub fn parse(words: &str, now: DateTime) -> Result<(DateTime, Repeat), String> {
    let mut found = Found::default();
    let words = split(words);
    let mut rest = &words[..];
    while !rest.is_empty() {
        let used = found.take(rest, now)?;
        if used == 0 {
            return Err(format!("\"{}\" isn't a time. {EXAMPLES}", rest[0]));
        }
        rest = &rest[used..];
    }
    found.finish(now)
}

/// A reminder in one line, "call the bank tomorrow at 10": what, and when if
/// it says so. The words for when are at the end, or at the start.
pub fn split_off(line: &str, now: DateTime) -> (String, Option<(DateTime, Repeat)>) {
    let line = asked_for(line.trim());
    let starts: Vec<usize> = line.match_indices(' ').map(|(at, _)| at + 1).collect();
    // The longest that means a time wins. All of it can't: then there's
    // nothing to be reminded of.
    for &at in &starts {
        if let Ok(when) = parse(&line[at..], now) {
            return (tidy(&line[..at]), Some(when));
        }
    }
    for &at in starts.iter().rev() {
        if let Ok(when) = parse(&line[..at], now) {
            return (tidy(&line[at..]), Some(when));
        }
    }
    (tidy(line), None)
}

/// A message that asks for one reminder and leaves nothing to guess: "remind
/// me to call the bank tomorrow at 10". What, and the words for when.
pub fn plain_request(message: &str, now: DateTime) -> Option<(String, String)> {
    let message = message.trim();
    let what = asked_for(message);
    // "Did you remind me to ...?", or a story with those words in it.
    let before = message[..message.len() - what.len()].to_lowercase();
    let before = before.trim_end().trim_end_matches("remind me").trim();
    let politely = [
        "",
        "please",
        "can you",
        "could you",
        "can you please",
        "could you please",
        "will you",
        "would you",
        "hey anvil",
        "anvil",
        "ok",
        "and",
    ];
    let start = before.trim_end_matches(|c: char| c == ',' || c.is_whitespace());
    if what.len() == message.len()
        || !politely.contains(&start)
        || message.contains('\n')
        || message.chars().count() > crate::LONGEST
    {
        return None;
    }
    let (text, when) = split_off(message, now);
    when?;
    if text.is_empty() || says_a_time(&text, now) {
        return None;
    }
    let words = what.trim_end_matches(['.', '!', '?']);
    let starts = words.match_indices(' ').map(|(at, _)| at);
    let starts: Vec<usize> = starts.collect();
    let end = starts.iter().map(|&at| &words[at + 1..]);
    let start = starts.iter().rev().map(|&at| &words[..at]);
    let when = end.chain(start).find(|part| parse(part, now).is_ok())?;
    Some((text, when.to_string()))
}

/// Some words in it are a time: "call Ana at 5, and Ben".
fn says_a_time(text: &str, now: DateTime) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    (0..words.len()).any(|from| {
        (from + 1..=words.len().min(from + 4))
            .any(|to| parse(&words[from..to].join(" "), now).is_ok())
    })
}

/// "Can you remind me to call the bank?": what's after "remind me", if it's
/// near the start.
fn asked_for(line: &str) -> &str {
    // Lower case can be longer; then it's left as it is.
    let lower = line.to_lowercase();
    // A model writes "I will remind you to".
    let asks = ["remind me ", "remind you "];
    let found = asks
        .iter()
        .find_map(|ask| Some(lower.find(ask)? + ask.len()));
    match found {
        Some(end) if end < 35 => line.get(end..).unwrap_or(line).trim(),
        _ => line,
    }
}

/// What to do, as it's shown: "to call the bank," is "Call the bank".
fn tidy(text: &str) -> String {
    let mut text = text.trim_matches(|c: char| c.is_whitespace() || ",.:-?!".contains(c));
    for start in ["to ", "that ", "i need to ", "i have to ", "i should "] {
        if text
            .get(..start.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(start))
        {
            text = text[start.len()..].trim();
        }
    }
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// Lower case, without what only joins words.
fn split(words: &str) -> Vec<String> {
    let mut spaced = String::new();
    for c in words.trim().to_lowercase().chars() {
        match c {
            ',' | ';' | '(' | ')' => spaced.push(' '),
            // The two kinds a phone writes.
            '\u{2019}' => spaced.push('\''),
            '\u{202f}' | '\u{a0}' => spaced.push(' '),
            c => spaced.push(c),
        }
    }
    let words = spaced.split_whitespace();
    let words = words.map(|word| word.trim_end_matches(['.', '!', '?', ':']));
    // "2026-12-26t10:00:00z" is two words. The z means nothing: models write
    // it after the time where you are.
    let words = words.flat_map(|word| {
        let iso = word.as_bytes().get(4) == Some(&b'-') && word.as_bytes().get(10) == Some(&b't');
        match (word.get(..10), word.get(11..)) {
            (Some(date), Some(time)) if iso => [date, time.trim_end_matches('z')],
            _ => [word, ""],
        }
    });
    let words = words.filter(|word| !word.is_empty());
    words.map(str::to_string).collect()
}

/// A time of day as it was said.
#[derive(Clone, Copy)]
struct Clock {
    hour: i8,
    minute: i8,
    /// "10" or "10:30", which may be the evening's.
    unsure: bool,
}

/// What the words have said so far.
#[derive(Default)]
struct Found {
    day: Option<Date>,
    /// The day is a weekday or a date without a year: the next one.
    week: Option<Weekday>,
    clock: Option<Clock>,
    /// "in the evening", without a time beside it: this one.
    part: Option<Part>,
    /// "in 20 minutes"
    after: Option<Span>,
    repeat: Repeat,
    /// "sun" or "may" alone are other words too.
    doubtful: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Part {
    fn hour(self) -> i8 {
        match self {
            Self::Morning => MORNING,
            Self::Afternoon => 15,
            Self::Evening => 19,
            Self::Night => 21,
        }
    }
}

fn once<T>(place: &mut Option<T>, value: T, what: &str) -> Result<(), String> {
    if place.replace(value).is_some() {
        return Err(format!("It says {what} twice. {EXAMPLES}"));
    }
    Ok(())
}

impl Found {
    /// Reads what `words` start with. Returns how many it used: 0 if they
    /// mean nothing here.
    fn take(&mut self, words: &[String], now: DateTime) -> Result<usize, String> {
        let word = |at: usize| words.get(at).map_or("", String::as_str);
        let first = word(0);
        // "in 20 minutes", "in an hour and a half"
        if first == "in"
            && let Some((span, used)) = spans(&words[1..])
        {
            once(&mut self.after, span, "how long")?;
            return Ok(1 + used);
        }
        if matches!(
            first,
            "at" | "on" | "the" | "by" | "around" | "about" | "in" | "and" | "from" | "o'clock"
        ) {
            // "at 5"
            if first == "at"
                && let Some((clock, used)) = clock(&words[1..], true)
            {
                once(&mut self.clock, clock, "the time")?;
                return Ok(1 + used);
            }
            return Ok(usize::from(words.len() > 1 || first == "o'clock"));
        }
        if let Some(used) = self.repeated(words)? {
            return Ok(used);
        }
        let today = now.date();
        let day = match (first, word(1), word(2), word(3)) {
            ("day", "after", "tomorrow", _) => Some((2, 3)),
            ("today", ..) => Some((0, 1)),
            ("tomorrow" | "tmrw", ..) => Some((1, 1)),
            ("tonight", ..) => {
                once(&mut self.part, Part::Evening, "the time of day")?;
                Some((0, 1))
            }
            ("this", "morning" | "afternoon" | "evening", ..) => Some((0, 1)),
            _ => None,
        };
        if let Some((days, used)) = day {
            once(&mut self.day, add(today, days.days())?, "the day")?;
            return Ok(used);
        }
        match (first, word(1)) {
            ("next", "week") => {
                once(&mut self.day, add(today, 1.week())?, "the day")?;
                return Ok(2);
            }
            ("next", "month") => {
                once(&mut self.day, add(today, 1.month())?, "the day")?;
                return Ok(2);
            }
            ("next", "year") => {
                once(&mut self.day, add(today, 1.year())?, "the day")?;
                return Ok(2);
            }
            ("this", "weekend") => {
                once(&mut self.week, Weekday::Saturday, "the day")?;
                return Ok(2);
            }
            ("next" | "this" | "coming", name) => {
                let Some((weekday, _)) = weekday(name) else {
                    return Ok(0);
                };
                if first == "next" {
                    // The one in the week after this one.
                    let monday = i64::from(today.weekday().to_monday_zero_offset());
                    let into = i64::from(weekday.to_monday_zero_offset());
                    let day = add(today, (7 - monday + into).days())?;
                    once(&mut self.day, day, "the day")?;
                } else {
                    once(&mut self.week, weekday, "the day")?;
                }
                return Ok(2);
            }
            _ => {}
        }
        let part = match first {
            "morning" => Some(Part::Morning),
            "afternoon" => Some(Part::Afternoon),
            "evening" => Some(Part::Evening),
            "night" => Some(Part::Night),
            _ => None,
        };
        if let Some(part) = part {
            once(&mut self.part, part, "the time of day")?;
            return Ok(1);
        }
        if let Some((weekday, short)) = weekday(first) {
            self.doubtful |= short;
            once(&mut self.week, weekday, "the day")?;
            return Ok(1);
        }
        if let Some((date, used)) = date(words, today)? {
            once(&mut self.day, date, "the day")?;
            return Ok(used);
        }
        // "tomorrow 10": after a day, a number is a time.
        let bare = self.day.is_some() || self.week.is_some();
        if let Some((clock, used)) = clock(words, bare) {
            once(&mut self.clock, clock, "the time")?;
            return Ok(used);
        }
        Ok(0)
    }

    /// "daily", "every weekday", "every monday"
    fn repeated(&mut self, words: &[String]) -> Result<Option<usize>, String> {
        let first = words[0].as_str();
        let (repeat, used) = match first {
            "daily" => (Repeat::Daily, 1),
            "weekdays" => (Repeat::Weekdays, 1),
            "weekly" => (Repeat::Weekly, 1),
            "monthly" => (Repeat::Monthly, 1),
            "yearly" | "annually" => (Repeat::Yearly, 1),
            "every" | "each" => match words.get(1).map_or("", String::as_str) {
                "day" => (Repeat::Daily, 2),
                "weekday" | "workday" => (Repeat::Weekdays, 2),
                "week" => (Repeat::Weekly, 2),
                "month" => (Repeat::Monthly, 2),
                "year" => (Repeat::Yearly, 2),
                // The word after it says the time too.
                "morning" | "afternoon" | "evening" | "night" => (Repeat::Daily, 1),
                name => match weekday(name) {
                    Some((weekday, _)) => {
                        once(&mut self.week, weekday, "the day")?;
                        (Repeat::Weekly, 2)
                    }
                    None => {
                        return Err(format!(
                            "Anvil can repeat every day, weekday, week, month or year, not \
                             \"every {name}\"."
                        ));
                    }
                },
            },
            _ => return Ok(None),
        };
        if self.repeat != Repeat::Never {
            return Err(format!("It says how often twice. {EXAMPLES}"));
        }
        self.repeat = repeat;
        Ok(Some(used))
    }

    fn finish(self, now: DateTime) -> Result<(DateTime, Repeat), String> {
        let today = now.date();
        if let Some(after) = self.after {
            if self.day.is_some() || self.week.is_some() || self.repeat != Repeat::Never {
                return Err(format!("It says when in two ways. {EXAMPLES}"));
            }
            let whole_days = after.get_hours() == 0 && after.get_minutes() == 0;
            let due = now.checked_add(after).map_err(|e| e.to_string())?;
            let due = match self.clock.or(self.part.map(|part| part.clock())) {
                Some(clock) if whole_days => due.date().to_datetime(clock.time(self.part)?),
                Some(_) => return Err(format!("It says when in two ways. {EXAMPLES}")),
                // Seconds say nothing about "in 20 minutes".
                None => due
                    .with()
                    .second(0)
                    .subsec_nanosecond(0)
                    .build()
                    .unwrap_or(due),
            };
            return Ok((due, Repeat::Never));
        }
        if self.day.is_some() && self.week.is_some() {
            // "friday 26 december": the date says it.
            if self.day.map(Date::weekday) != self.week {
                return Err("The weekday and the date aren't the same day.".into());
            }
        }
        if self.doubtful && self.clock.is_none() && self.part.is_none() && self.day.is_none() {
            return Err(format!("It's not clear that this is a day. {EXAMPLES}"));
        }
        let said = self.clock.or(self.part.map(|part| part.clock()));
        let starts = self.day.or(self.week.map(|_| today));
        if said.is_none() && starts.is_none() && self.repeat == Repeat::Never {
            return Err(format!("It says no time. {EXAMPLES}"));
        }
        let mut time = match said {
            Some(clock) => clock.time(self.part)?,
            // Today without a time: later today.
            None if self.day == Some(today) => {
                let evening = Time::constant(18, 0, 0, 0);
                if now.time() < evening {
                    evening
                } else {
                    let later = now.checked_add(1.hour()).map_err(|e| e.to_string())?;
                    return Ok((
                        later
                            .with()
                            .second(0)
                            .subsec_nanosecond(0)
                            .build()
                            .unwrap_or(later),
                        self.repeat,
                    ));
                }
            }
            None => Time::constant(MORNING, 0, 0, 0),
        };
        if let Some(day) = self.day {
            // "at 5" this afternoon, not this morning, if that has passed.
            let mut due = day.to_datetime(time);
            if due <= now
                && day == today
                && said.is_some_and(|clock| clock.unsure)
                && self.part.is_none()
                && time.hour() < 12
            {
                time = later_half(time);
                due = day.to_datetime(time);
            }
            // "midnight tonight" is tomorrow's.
            if due <= now && day == today && time == Time::midnight() {
                due = add(day, 1.day())?.to_datetime(time);
            }
            if due <= now && self.repeat == Repeat::Never {
                return Err(format!(
                    "That has passed: it's {} now.",
                    crate::words(now, now)
                ));
            }
            return Ok((due, self.repeat));
        }
        // The next time it's that late, on that weekday if it names one.
        let fits = |day: Date| {
            self.week.is_none_or(|weekday| day.weekday() == weekday)
                && (self.repeat != Repeat::Weekdays || !weekend(day))
        };
        if self.week.is_none()
            && self.repeat == Repeat::Never
            && today.to_datetime(time) <= now
            && said.is_some_and(|clock| clock.unsure)
            && self.part.is_none()
            && time.hour() < 12
            && today.to_datetime(later_half(time)) > now
        {
            time = later_half(time);
        }
        let mut day = today;
        for _ in 0..8 {
            if fits(day) && day.to_datetime(time) > now {
                return Ok((day.to_datetime(time), self.repeat));
            }
            day = add(day, 1.day())?;
        }
        Err(format!("It says no day there is. {EXAMPLES}"))
    }
}

impl Part {
    fn clock(self) -> Clock {
        Clock {
            hour: self.hour(),
            minute: 0,
            unsure: false,
        }
    }
}

impl Clock {
    /// The time, "7 in the evening" being 19:00.
    fn time(self, part: Option<Part>) -> Result<Time, String> {
        let later = match part {
            Some(Part::Afternoon | Part::Evening | Part::Night) => {
                self.unsure && (1..12).contains(&self.hour)
            }
            Some(Part::Morning) => false,
            // Few mean 5 at night by "at 5".
            None => self.unsure && (1..=6).contains(&self.hour),
        };
        let hour = self.hour + if later { 12 } else { 0 };
        Time::new(hour, self.minute, 0, 0).map_err(|_| format!("There's no such time. {EXAMPLES}"))
    }
}

fn later_half(time: Time) -> Time {
    time.wrapping_add(12.hours())
}

pub(crate) fn weekend(day: Date) -> bool {
    matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
}

fn add(day: Date, span: Span) -> Result<Date, String> {
    day.checked_add(span)
        .map_err(|_| "That's too far away.".to_string())
}

/// "20 minutes", "an hour", "1 hour 30 minutes", "half an hour".
fn spans(words: &[String]) -> Option<(Span, usize)> {
    let mut total = Span::new();
    let mut used = 0;
    loop {
        let rest = &words[used..];
        let joined = usize::from(used > 0 && rest.first().is_some_and(|word| word == "and"));
        let Some((span, more)) = span(&rest[joined..]) else {
            break;
        };
        total = total
            .try_days(total.get_days() + span.get_days())
            .and_then(|total| total.try_weeks(total.get_weeks() + span.get_weeks()))
            .and_then(|total| total.try_months(total.get_months() + span.get_months()))
            .and_then(|total| total.try_years(total.get_years() + span.get_years()))
            .and_then(|total| total.try_hours(total.get_hours() + span.get_hours()))
            .and_then(|total| total.try_minutes(total.get_minutes() + span.get_minutes()))
            .ok()?;
        used += joined + more;
    }
    (used > 0).then_some((total, used))
}

fn span(words: &[String]) -> Option<(Span, usize)> {
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    if word(0) == "half" && word(1) == "an" && word(2) == "hour" {
        return Some((30.minutes(), 3));
    }
    if word(0) == "a" && word(1) == "couple" {
        let of = usize::from(word(2) == "of");
        let count = ["2".to_string(), word(2 + of).to_string()];
        return span(&count).map(|(span, _)| (span, 3 + of));
    }
    // "20min", "2h"
    let digits = word(0).find(|c: char| !(c.is_ascii_digit() || c == '.'));
    let (count, unit, mut used) = match digits {
        Some(at) if at > 0 => (&word(0)[..at], &word(0)[at..], 1),
        _ => (word(0), word(1), 2),
    };
    let count: f64 = match count {
        "a" | "an" | "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "ten" => 10.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        count => count.parse().ok()?,
    };
    // "an hour and a half"
    let half = if used == 2 && word(2) == "and" && word(3) == "a" && word(4) == "half" {
        used = 5;
        0.5
    } else {
        0.0
    };
    let count = count + half;
    if !(count > 0.0 && count <= 10_000.0) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let whole = (count.fract() == 0.0).then_some(count as i64);
    #[allow(clippy::cast_possible_truncation)]
    let span = match unit {
        "minute" | "minutes" | "min" | "mins" | "m" => {
            Span::new().try_minutes((count.ceil()) as i64)
        }
        "hour" | "hours" | "hr" | "hrs" | "h" => {
            Span::new().try_minutes((count * 60.0).round() as i64)
        }
        "day" | "days" => Span::new().try_days(whole?),
        "week" | "weeks" => Span::new().try_weeks(whole?),
        "month" | "months" => Span::new().try_months(whole?),
        "year" | "years" => Span::new().try_years(whole?),
        _ => return None,
    };
    Some((span.ok()?, used))
}

/// A weekday, and whether its name is short enough to be something else.
fn weekday(name: &str) -> Option<(Weekday, bool)> {
    Some(match name {
        "monday" => (Weekday::Monday, false),
        "tuesday" => (Weekday::Tuesday, false),
        "wednesday" => (Weekday::Wednesday, false),
        "thursday" => (Weekday::Thursday, false),
        "friday" => (Weekday::Friday, false),
        "saturday" => (Weekday::Saturday, false),
        "sunday" => (Weekday::Sunday, false),
        "mon" => (Weekday::Monday, true),
        "tue" | "tues" => (Weekday::Tuesday, true),
        "wed" => (Weekday::Wednesday, true),
        "thu" | "thur" | "thurs" => (Weekday::Thursday, true),
        "fri" => (Weekday::Friday, true),
        "sat" => (Weekday::Saturday, true),
        "sun" => (Weekday::Sunday, true),
        _ => return None,
    })
}

fn month(name: &str) -> Option<i8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let known = |month: &&str| *month == name || (name.len() >= 3 && name == &month[..3]);
    let at = MONTHS.iter().position(known);
    let at = at.or((name == "sept").then_some(8))?;
    i8::try_from(at + 1).ok()
}

/// "26", "26th"
fn day_of_month(word: &str) -> Option<(i8, bool)> {
    let bare = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|end| word.strip_suffix(end));
    let day = bare.unwrap_or(word).parse().ok()?;
    (1..=31).contains(&day).then_some((day, bare.is_some()))
}

/// "2026-12-26", "2026-12-26t10:00", "26 december", "dec 26th 2027",
/// "the 26th".
fn date(words: &[String], today: Date) -> Result<Option<(Date, usize)>, String> {
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let first = word(0);
    let wrong = || "There's no such day.".to_string();
    if first.len() == 10 && first.as_bytes()[4] == b'-' {
        let date = first.parse::<Date>().map_err(|_| wrong())?;
        return Ok(Some((date, 1)));
    }
    if first.contains('/') && first.starts_with(|c: char| c.is_ascii_digit()) {
        return Err("Is the day or the month first? Write the date like 2026-12-31.".into());
    }
    let (month, day, mut used) = if let Some(month) = month(first) {
        let Some((day, _)) = day_of_month(word(1)) else {
            return Ok(None);
        };
        (Some(month), day, 2)
    } else if let Some((day, nth)) = day_of_month(first) {
        let of = usize::from(word(1) == "of");
        match month(word(1 + of)) {
            Some(month) => (Some(month), day, 2 + of),
            None if nth => (None, day, 1),
            None => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    let year = word(used).parse::<i16>().ok();
    let year = year.filter(|year| (2000..=9000).contains(year) && month.is_some());
    used += usize::from(year.is_some());
    let Some(month) = month else {
        // "the 31st": the next month that has one, or this one.
        let mut first = today.first_of_month();
        for _ in 0..12 {
            if let Ok(date) = Date::new(first.year(), first.month(), day)
                && date >= today
            {
                return Ok(Some((date, used)));
            }
            first = add(first, 1.month())?;
        }
        return Err(wrong());
    };
    if let Some(year) = year {
        return Ok(Some((
            Date::new(year, month, day).map_err(|_| wrong())?,
            used,
        )));
    }
    // The next one. 29 February may take a few years.
    let years = today.year()..=today.year() + 8;
    let next = years
        .filter_map(|year| Date::new(year, month, day).ok())
        .find(|date| *date >= today);
    next.map(|date| Some((date, used))).ok_or_else(wrong)
}

/// "10:00", "10am", "10 pm", "noon", "half past 7". `bare`: "10" will do.
fn clock(words: &[String], bare: bool) -> Option<(Clock, usize)> {
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let sure = |hour, minute| Clock {
        hour,
        minute,
        unsure: false,
    };
    match word(0) {
        "noon" | "midday" => return Some((sure(12, 0), 1)),
        "midnight" => return Some((sure(0, 0), 1)),
        _ => {}
    }
    // "half past 7", "quarter to 8 pm"
    let minutes = match (word(0), word(1)) {
        ("half", "past") => Some((30, 2)),
        ("quarter", "past") => Some((15, 2)),
        ("quarter", "to") => Some((-15, 2)),
        _ => None,
    };
    if let Some((minutes, used)) = minutes {
        let (clock, more) = clock(&words[used..], true)?;
        if clock.minute != 0 {
            return None;
        }
        let (hour, minute) = match minutes {
            before if before < 0 => ((clock.hour + 23) % 24, 60 + before),
            after => (clock.hour, after),
        };
        // "quarter to 1"
        let hour = if clock.unsure && hour == 0 { 12 } else { hour };
        return Some((
            Clock {
                hour,
                minute,
                ..clock
            },
            used + more,
        ));
    }
    let first = word(0);
    let (number, stuck) = match first.find(|c: char| !(c.is_ascii_digit() || matches!(c, ':'))) {
        Some(0) => return None,
        Some(at) => (&first[..at], &first[at..]),
        None => (first, ""),
    };
    let (hour, minute, colon) = match number.split_once(':') {
        Some((hour, minute)) => {
            // Seconds are fine, and mean nothing.
            let minute = minute.split(':').next().unwrap_or(minute);
            if minute.len() != 2 {
                return None;
            }
            (hour.parse::<i8>().ok()?, minute.parse::<i8>().ok()?, true)
        }
        None => (number.parse::<i8>().ok()?, 0, false),
    };
    if hour > 23 || minute > 59 {
        return None;
    }
    let half = |text: &str| match text.replace('.', "").as_str() {
        "am" => Some(false),
        "pm" => Some(true),
        _ => None,
    };
    let (later, used) = match (half(stuck), half(word(1))) {
        (Some(later), _) => (Some(later), 1),
        (None, Some(later)) if stuck.is_empty() => (Some(later), 2),
        _ if stuck.is_empty() => (None, 1),
        _ => return None,
    };
    if let Some(later) = later {
        if !(1..=12).contains(&hour) {
            return None;
        }
        return Some((sure(hour % 12 + if later { 12 } else { 0 }, minute), used));
    }
    let oclock = word(1) == "o'clock";
    if !(colon || bare || oclock) {
        return None;
    }
    // "08:00" and "15:00" are what they are.
    let unsure = hour < 12 && hour > 0 && !number.starts_with('0');
    let clock = Clock {
        hour,
        minute,
        unsure,
    };
    Some((clock, used + usize::from(oclock)))
}
