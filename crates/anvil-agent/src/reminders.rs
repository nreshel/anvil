//! Your reminders and tasks, for the assistant: what it's told about them,
//! and its three tools (`add_reminder`, `list_reminders`, `change_reminder`).

use std::collections::BTreeSet;

use anvil_reminders::{
    DateTime, Reminder, Reminders, RemindersError, Repeat, now, parse, split_off,
};
use anvil_tools::{ReminderChange, RemindersCall, ToolError, ToolOutput};

/// The most it's shown at once.
const SHOWN: usize = 40;

/// What the assistant's system prompt says about them.
pub(crate) const GUIDANCE: &str = "\n- add_reminder tells the user about something when its time \
     comes, or puts a task on their list. Use it when they ask you to remind them, or to note \
     something they have to do. list_reminders shows what's on the list, with numbers, and \
     change_reminder uses those. Afterwards, tell them the day and time the tool gave you.";

/// `message`: what the user said, for a time the model left out.
pub(crate) fn run(
    reminders: &Reminders,
    call: &RemindersCall,
    message: &str,
) -> Result<ToolOutput, ToolError> {
    run_at(reminders, call, message, now())
}

fn run_at(
    reminders: &Reminders,
    call: &RemindersCall,
    message: &str,
    now: DateTime,
) -> Result<ToolOutput, ToolError> {
    match call {
        RemindersCall::AddReminder { text, when } => {
            // Small models leave the time in the text, or leave it out.
            let (text, in_text) = split_off(text, now);
            let none = ["", "none", "null", "no time", "anytime", "now"];
            let said = in_text.or_else(|| split_off(message, now).1);
            let said = said.map(|(due, repeat)| (Some(due), repeat));
            let (due, repeat) = if none.contains(&when.trim().to_lowercase().as_str()) {
                said.unwrap_or((None, Repeat::Never))
            } else {
                due(when, now).or_else(|why| said.ok_or(why))?
            };
            let same = |r: &Reminder| {
                r.text.eq_ignore_ascii_case(&text) && r.due == due && r.repeat == repeat
            };
            if reminders.open().map_err(broken)?.iter().any(same) {
                return Err(ToolError::Rejected(
                    "That's on the list already: don't add it again. Answer the user.".into(),
                ));
            }
            let added = reminders.add(&text, due, repeat).map_err(broken)?;
            Ok(done("Added", &added, now))
        }
        RemindersCall::ListReminders {} => {
            let open = reminders.open().map_err(broken)?;
            Ok(ToolOutput {
                summary: match open.len() {
                    0 => "Looked at your reminders: none".into(),
                    count => format!("Looked at your reminders: {count} open"),
                },
                text: list(&open, now),
                exit_code: None,
            })
        }
        RemindersCall::ChangeReminder {
            number,
            change,
            to: value,
        } => {
            let open = reminders.open().map_err(broken)?;
            let Some(old) = open.iter().find(|r| r.id == *number) else {
                return Err(ToolError::Rejected(format!(
                    "There's no open reminder {number}. {}",
                    list(&open, now)
                )));
            };
            // "Done", with a new time, or when asked to move it: a small model
            // means the time.
            let change = match change {
                ReminderChange::Done | ReminderChange::Stop
                    if due(value, now).is_ok() || asks_to_move(message, now) =>
                {
                    &ReminderChange::Time
                }
                change => change,
            };
            let (did, changed) = match change {
                ReminderChange::Done => ("Finished", reminders.finish(old.id, now)),
                ReminderChange::Stop => ("Ended", reminders.stop(old.id, now)),
                ReminderChange::Time => {
                    let (due, mut repeat) = if value.trim().is_empty() {
                        let Some((due, repeat)) = split_off(message, now).1 else {
                            return Err(ToolError::Rejected(format!(
                                "Put the new time in \"to\". {}",
                                anvil_reminders::EXAMPLES
                            )));
                        };
                        (Some(due), repeat)
                    } else {
                        due(value, now)?
                    };
                    // "at 9 instead" doesn't mean it no longer comes back.
                    if repeat == Repeat::Never {
                        repeat = old.repeat;
                    }
                    ("Moved", reminders.move_to(old.id, due, repeat))
                }
                ReminderChange::Text => ("Renamed", reminders.rename(old.id, value)),
            };
            Ok(done(did, &changed.map_err(broken)?, now))
        }
    }
}

fn due(when: &str, now: DateTime) -> Result<(Option<DateTime>, Repeat), ToolError> {
    // "25 minutes" is how some models write "in 25 minutes".
    let read = parse(when, now).or_else(|why| parse(&format!("in {when}"), now).map_err(|_| why));
    let (due, repeat) = read.map_err(ToolError::Rejected)?;
    Ok((Some(due), repeat))
}

/// The call for a message that asks for a reminder and leaves nothing to
/// guess. Anvil makes it itself: a small model may promise and not do it.
pub(crate) fn plainly_asked(message: &str) -> Option<RemindersCall> {
    let (text, when) = anvil_reminders::plain_request(message, now())?;
    Some(RemindersCall::AddReminder { text, when })
}

/// "Move the bank call to Monday at 9".
fn asks_to_move(message: &str, now: DateTime) -> bool {
    const MOVES: &[&str] = &[
        "move",
        "postpone",
        "reschedule",
        "push",
        "shift",
        "delay",
        "snooze",
    ];
    let first = message.split_whitespace().next().unwrap_or_default();
    MOVES.contains(&first.to_lowercase().as_str()) && split_off(message, now).1.is_some()
}

/// The message asks for a reminder, in words.
pub(crate) fn wanted(message: &str) -> bool {
    let message = message.trim().to_lowercase();
    // "What's on my list?" asks for none.
    if message.starts_with("what") {
        return false;
    }
    [
        "remind me",
        "set a reminder",
        "reminder for",
        "on my list",
        "to my list",
    ]
    .iter()
    .any(|words| message.contains(words))
}

/// What's on the list that `message` may be about, to put before it: a small
/// model seldom looks by itself. None if nothing on it has the same words.
pub(crate) fn about(reminders: &Reminders, message: &str) -> Option<String> {
    about_at(reminders, message, now())
}

fn about_at(reminders: &Reminders, message: &str, now: DateTime) -> Option<String> {
    let said = words_of(message);
    let mut open = reminders.open().ok()?;
    open.retain(|r| !words_of(&r.text).is_disjoint(&said));
    if open.is_empty() {
        return None;
    }
    Some(format!(
        "On the user's list of reminders, and maybe what they mean:\n{}\nIf they did one of \
         these, or want it changed, use change_reminder with its number. If their message is \
         about something else, don't mention them.\n\nTheir message:\n",
        lines(&open, now)
    ))
}

/// The words that say what something is about.
fn words_of(text: &str) -> BTreeSet<String> {
    const SAY_NOTHING: &[&str] = &[
        "about", "after", "again", "also", "before", "could", "every", "from", "have", "into",
        "just", "list", "make", "month", "morning", "evening", "need", "please", "remind",
        "reminder", "some", "take", "tell", "that", "them", "then", "this", "time", "tomorrow",
        "tonight", "want", "week", "what", "when", "will", "with", "year", "your",
    ];
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .map(|word| word.trim_end_matches('s'))
        .filter(|word| word.chars().count() > 3 && !SAY_NOTHING.contains(word))
        .filter(|word| !word.ends_with("day"))
        .map(str::to_string)
        .collect()
}

fn broken(error: RemindersError) -> ToolError {
    ToolError::Rejected(error.to_string())
}

/// "Added `Call the bank`: tomorrow at 10:00"
fn done(did: &str, reminder: &Reminder, now: DateTime) -> ToolOutput {
    let shown = reminder.text.replace('`', "'");
    let when = reminder.when(now);
    let when = if reminder.done.is_some() { "" } else { &when };
    let meta = match when {
        "" => String::new(),
        when => format!(": {when}"),
    };
    // The words for the answer: a small model does best when it can pass them
    // on.
    let said = match (did, when) {
        ("Finished", "") => "Done: it's off your list".to_string(),
        ("Finished", when) => format!("Done. I'll remind you again {when}"),
        ("Ended", _) => "I've taken it off your list".into(),
        (_, "") => "It's on your list".into(),
        (_, when) => format!("I'll remind you {when}"),
    };
    ToolOutput {
        summary: format!("{did} `{shown}`{meta}"),
        text: format!(
            "{did} \"{}\". Tell the user, in one short sentence: {said}.",
            reminder.text
        ),
        exit_code: None,
    }
}

fn list(open: &[Reminder], now: DateTime) -> String {
    if open.is_empty() {
        return "There are no open reminders or tasks.".into();
    }
    format!(
        "The user's open reminders and tasks, with their numbers:\n{}",
        lines(open, now)
    )
}

fn lines(open: &[Reminder], now: DateTime) -> String {
    let lines = open.iter().take(SHOWN).map(|r| {
        let when = match r.when(now) {
            when if when.is_empty() => "no time".to_string(),
            when if r.is_due(now) => format!("{when} (its time has come)"),
            when => when,
        };
        format!("{}. {}: {when}", r.id, r.text)
    });
    let mut text = lines.collect::<Vec<_>>().join("\n");
    if open.len() > SHOWN {
        text.push_str(&format!("\nAnd {} more.", open.len() - SHOWN));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(json: serde_json::Value) -> RemindersCall {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn it_adds_lists_and_changes() {
        let home = tempfile::tempdir().unwrap();
        let mine = Reminders::at(home.path());
        let noon: DateTime = "2026-12-25T12:00".parse().unwrap();
        let run = |json| run_at(&mine, &call(json), "", noon);
        let bank = serde_json::json!(
            {"tool": "add_reminder", "text": "Call the bank", "when": "tomorrow at 10"}
        );
        let added = run(bank.clone()).unwrap();
        assert_eq!(added.summary, "Added `Call the bank`: tomorrow at 10:00");
        let said = "\"Call the bank\". Tell the user, in one short sentence: I'll remind you tomorrow at 10:00.";
        assert!(added.text.contains(said), "{}", added.text);
        assert!(run(bank).unwrap_err().to_string().contains("already"));
        run(serde_json::json!(
            {"tool": "add_reminder", "text": "Pills", "when": "every day at 8:00"}
        ))
        .unwrap();
        let milk = run(serde_json::json!(
            {"tool": "add_reminder", "text": "Buy `oat` milk", "when": ""}
        ));
        assert_eq!(milk.unwrap().summary, "Added `Buy 'oat' milk`");
        let wrong = run(serde_json::json!(
            {"tool": "add_reminder", "text": "x", "when": "when I'm home"}
        ));
        assert!(wrong.unwrap_err().to_string().contains("tomorrow at 10:00"));

        let list = run(serde_json::json!({"tool": "list_reminders"})).unwrap();
        assert_eq!(list.summary, "Looked at your reminders: 3 open");
        assert!(
            list.text
                .contains("2. Pills: tomorrow at 8:00, every day\n1. Call the bank")
        );
        assert!(
            list.text.ends_with("3. Buy `oat` milk: no time"),
            "{}",
            list.text
        );

        let change = |number, change, to: Option<&str>| {
            run(serde_json::json!(
                {"tool": "change_reminder", "number": number, "change": change, "to": to.unwrap_or_default()}
            ))
        };
        let moved = change(1, "time", Some("monday at 9")).unwrap();
        assert_eq!(
            moved.summary,
            "Moved `Call the bank`: Monday 28 December at 9:00"
        );
        // Another time, and still every day.
        let moved = change(2, "time", Some("at 9 am")).unwrap();
        assert_eq!(moved.summary, "Moved `Pills`: tomorrow at 9:00, every day");
        let moved = change(2, "done", Some("at 9:30 am")).unwrap();
        assert_eq!(moved.summary, "Moved `Pills`: tomorrow at 9:30, every day");
        let finished = change(2, "done", None).unwrap();
        assert!(
            finished
                .text
                .contains("remind you again Sunday 27 December at 9:30")
        );
        assert_eq!(change(2, "stop", None).unwrap().summary, "Ended `Pills`");
        assert_eq!(
            change(3, "text", Some("Milk")).unwrap().summary,
            "Renamed `Milk`"
        );
        assert_eq!(change(3, "done", None).unwrap().summary, "Finished `Milk`");
        let gone = change(3, "done", None).unwrap_err().to_string();
        assert!(gone.contains("no open reminder 3") && gone.contains("1. Call the bank"));
        assert!(change(1, "time", None).is_err() && change(1, "text", None).is_err());
        // What it ended is still among the finished ones.
        assert_eq!(mine.list().unwrap().len(), 3);
    }

    #[test]
    fn a_time_the_model_misplaced_is_found() {
        let home = tempfile::tempdir().unwrap();
        let mine = Reminders::at(home.path());
        let noon: DateTime = "2026-12-25T12:00".parse().unwrap();
        for (text, when, message, right) in [
            (
                "Call the bank tomorrow at 10",
                "",
                "",
                "Added `Call the bank`: tomorrow at 10:00",
            ),
            (
                "Remind me to go out in 25 minutes",
                "none",
                "",
                "Added `Go out`: today at 12:25",
            ),
            (
                "Pills every day at 8",
                "every day at 8:00",
                "",
                "Added `Pills`: tomorrow at 8:00, every day",
            ),
            (
                "Tomorrow",
                "tomorrow",
                "",
                "Added `Tomorrow`: tomorrow at 9:00",
            ),
            (
                "Eat",
                "",
                "Can you remind me at 6 pm to eat?",
                "Added `Eat`: today at 18:00",
            ),
            ("Buy milk", "", "Put milk on my list", "Added `Buy milk`"),
            ("Tea", "3 minutes", "", "Added `Tea`: today at 12:03"),
            (
                "Rest",
                "whenever",
                "Remind me to rest at 6 pm",
                "Added `Rest`: today at 18:00",
            ),
        ] {
            let call = RemindersCall::AddReminder {
                text: text.into(),
                when: when.into(),
            };
            assert_eq!(run_at(&mine, &call, message, noon).unwrap().summary, right);
        }
        // Asked to move it, a small model said it was done.
        let done = RemindersCall::ChangeReminder {
            number: 1,
            change: ReminderChange::Done,
            to: String::new(),
        };
        let moved = run_at(&mine, &done, "Move the bank call to Monday at 9", noon).unwrap();
        assert_eq!(
            moved.summary,
            "Moved `Call the bank`: Monday 28 December at 9:00"
        );
        // Only what the message may be about is shown before it.
        let about = |message| about_at(&mine, message, noon);
        let bank = about("Move the bank call to Monday").unwrap();
        assert!(
            bank.contains("1. Call the bank: Monday 28 December at 9:00\n"),
            "{bank}"
        );
        assert!(!bank.contains("Pills"), "{bank}");
        assert!(about("I took my pill").unwrap().contains("3. Pills"));
        assert_eq!(about("What will the weather be tomorrow?"), None);
    }
}
