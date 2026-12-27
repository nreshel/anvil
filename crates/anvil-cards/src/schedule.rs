//! When a card comes back. Plain arithmetic on days, so the same answers
//! always give the same dates; the model has no part in it.
//!
//! "Good" brings a card back after 1 day, then 3, 8, 20, 50 ... Each card has
//! its own pace, which "Hard" and "Again" slow down and "Easy" speeds up.

use jiff::ToSpan;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

/// The longest a card stays away, in days.
pub const LONGEST: u32 = 365;
/// How much longer the next wait is, in thousandths: 2.5 times.
const PACE: u32 = 2500;
const SLOWEST: u32 = 1300;
const FASTEST: u32 = 3500;

/// How well you knew it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    /// You didn't: it comes back today.
    Again,
    Hard,
    Good,
    Easy,
}

/// How far you are with a card you've seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    /// The day it comes back.
    pub due: Date,
    /// The wait before that, in days. 0: you didn't know it, and see it again
    /// the same day.
    pub days: u32,
    /// How much longer each wait is than the last, in thousandths.
    pace: u32,
    /// The day you first saw it.
    pub first: Date,
    /// The day you last answered.
    pub last: Date,
    /// How often you answered.
    pub answers: u32,
    /// How often you'd forgotten it.
    pub forgotten: u32,
}

/// Where a card is after `grade`, given `today`. `before` is None for a card
/// you hadn't seen.
pub fn after(before: Option<Progress>, grade: Grade, today: Date) -> Progress {
    let was = before.unwrap_or(Progress {
        due: today,
        days: 0,
        pace: PACE,
        first: today,
        last: today,
        answers: 0,
        forgotten: 0,
    });
    let days = wait(&was, grade, today);
    let pace = match grade {
        Grade::Again if was.days > 0 => was.pace.saturating_sub(200),
        // Learning it still: its pace isn't known yet.
        Grade::Again | Grade::Good => was.pace,
        Grade::Hard => was.pace.saturating_sub(150),
        Grade::Easy => was.pace.saturating_add(150),
    };
    let forgot = grade == Grade::Again && was.days > 0;
    Progress {
        due: today.saturating_add(i64::from(days).days()),
        days,
        pace: pace.clamp(SLOWEST, FASTEST),
        first: was.first,
        last: today,
        answers: was.answers.saturating_add(1),
        forgotten: was.forgotten.saturating_add(u32::from(forgot)),
    }
}

/// The days until it comes back.
fn wait(was: &Progress, grade: Grade, today: Date) -> u32 {
    if was.days == 0 {
        // New, or forgotten a moment ago.
        return match grade {
            Grade::Again => 0,
            Grade::Hard | Grade::Good => 1,
            Grade::Easy => 3,
        };
    }
    // From the file, so it could be anything.
    let days = u64::from(was.days.min(LONGEST));
    let pace = u64::from(was.pace.clamp(SLOWEST, FASTEST));
    // You knew it after a longer wait than planned: half of the rest counts.
    let late = was.due.until(today).map_or(0, |late| late.get_days());
    let known = days + u64::try_from(late).unwrap_or(0) / 2;
    // Each answer always waits longer than the one below it.
    let hard = (days * 1200).div_ceil(1000).max(days + 1);
    let good = (known * pace).div_ceil(1000).max(hard + 1);
    let easy = (known * pace * 1300).div_ceil(1_000_000).max(good + 1);
    let wait = match grade {
        Grade::Again => 0,
        Grade::Hard => hard,
        Grade::Good => good,
        Grade::Easy => easy,
    };
    u32::try_from(wait).unwrap_or(LONGEST).min(LONGEST)
}
