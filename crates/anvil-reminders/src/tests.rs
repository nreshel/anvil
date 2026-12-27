use super::*;
use jiff::civil::datetime;

/// A Friday, at noon.
fn noon() -> DateTime {
    datetime(2026, 12, 25, 12, 0, 40, 0)
}

fn at(text: &str) -> DateTime {
    text.parse().unwrap()
}

#[test]
fn words_become_a_time() {
    let cases = [
        ("tomorrow at 10", "2026-12-26T10:00"),
        ("Tomorrow, 10:00", "2026-12-26T10:00"),
        ("tomorrow 10", "2026-12-26T10:00"),
        ("at 10 am tomorrow", "2026-12-26T10:00"),
        ("10 p.m.", "2026-12-25T22:00"),
        ("today at 5", "2026-12-25T17:00"),
        ("today at 5:30 pm", "2026-12-25T17:30"),
        ("at 7", "2026-12-25T19:00"),
        ("at 11:30", "2026-12-25T23:30"),
        ("at 11:30 am", "2026-12-26T11:30"),
        ("15:00", "2026-12-25T15:00"),
        ("08:00", "2026-12-26T08:00"),
        ("noon tomorrow", "2026-12-26T12:00"),
        ("at 12:30", "2026-12-25T12:30"),
        ("tonight", "2026-12-25T19:00"),
        ("tonight at 10", "2026-12-25T22:00"),
        ("midnight", "2026-12-26T00:00"),
        ("midnight tonight", "2026-12-26T00:00"),
        ("today", "2026-12-25T18:00"),
        ("this evening at 8", "2026-12-25T20:00"),
        ("tomorrow morning", "2026-12-26T09:00"),
        ("tomorrow morning at 5:30", "2026-12-26T05:30"),
        ("in the morning", "2026-12-26T09:00"),
        ("7 o'clock in the evening", "2026-12-25T19:00"),
        ("half past 7 tomorrow", "2026-12-26T07:30"),
        ("tomorrow at quarter to 1", "2026-12-26T12:45"),
        ("at half past 5 in the morning", "2026-12-26T05:30"),
        ("day after tomorrow at noon", "2026-12-27T12:00"),
        ("in 20 minutes", "2026-12-25T12:20"),
        ("in 20min", "2026-12-25T12:20"),
        ("in an hour", "2026-12-25T13:00"),
        ("in half an hour", "2026-12-25T12:30"),
        ("in an hour and a half", "2026-12-25T13:30"),
        ("in 1 hour and 15 minutes", "2026-12-25T13:15"),
        ("in 1.5 hours", "2026-12-25T13:30"),
        ("in a couple of hours", "2026-12-25T14:00"),
        ("in 3 days", "2026-12-28T12:00"),
        ("in 3 days at 9 am", "2026-12-28T09:00"),
        ("in two weeks", "2027-01-08T12:00"),
        ("monday", "2026-12-28T09:00"),
        ("on Monday at 18:30", "2026-12-28T18:30"),
        ("friday at 18:30", "2026-12-25T18:30"),
        ("friday", "2027-01-01T09:00"),
        ("next friday at 9 am", "2027-01-01T09:00"),
        ("next monday", "2026-12-28T09:00"),
        ("sun at 10:00", "2026-12-27T10:00"),
        ("this weekend", "2026-12-26T09:00"),
        ("next week", "2027-01-01T09:00"),
        ("next month", "2027-01-25T09:00"),
        ("26 december at 8 am", "2026-12-26T08:00"),
        ("saturday 26 december", "2026-12-26T09:00"),
        ("on the 1st", "2027-01-01T09:00"),
        ("dec 31st 18:00", "2026-12-31T18:00"),
        ("may 5", "2027-05-05T09:00"),
        ("5 may 2028 at 14:00", "2028-05-05T14:00"),
        ("29 february", "2028-02-29T09:00"),
        ("2026-12-31", "2026-12-31T09:00"),
        ("2026-12-31 18:00", "2026-12-31T18:00"),
        ("2026-12-31T18:00:00Z", "2026-12-31T18:00"),
    ];
    let mut wrong = Vec::new();
    for (words, right) in cases {
        match parse(words, noon()) {
            Ok((due, Repeat::Never)) if due == at(right) => {}
            other => wrong.push(format!("{words}: {other:?}, not {right}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn words_say_how_often() {
    let cases = [
        ("every day at 8", Repeat::Daily, "2026-12-26T08:00"),
        ("daily at 20:00", Repeat::Daily, "2026-12-25T20:00"),
        ("every evening", Repeat::Daily, "2026-12-25T19:00"),
        (
            "every weekday at 8:30",
            Repeat::Weekdays,
            "2026-12-28T08:30",
        ),
        ("every monday at 9 am", Repeat::Weekly, "2026-12-28T09:00"),
        (
            "every month on the 1st",
            Repeat::Monthly,
            "2027-01-01T09:00",
        ),
        ("every year on may 5", Repeat::Yearly, "2027-05-05T09:00"),
        (
            "tomorrow at 7 am every week",
            Repeat::Weekly,
            "2026-12-26T07:00",
        ),
    ];
    for (words, repeat, right) in cases {
        assert_eq!(parse(words, noon()), Ok((at(right), repeat)), "{words}");
    }
}

#[test]
fn what_isnt_a_time_is_told() {
    for words in [
        "",
        "soon",
        "the bank",
        "at",
        "in",
        "in a while",
        "10",
        "sun",
        "may",
        "25:00",
        "at 10:75",
        "today at 9:30 am",
        "2026-01-01",
        "2026-02-30",
        "31 february",
        "3/4",
        "every 2 hours",
        "tomorrow friday",
        "tomorrow at 10 at 11",
        "monday 26 december",
        "in 20 minutes tomorrow",
        "every monday and thursday",
        "in 99999999999 days",
        "é2026-12",
        "13 pm",
    ] {
        let read = parse(words, noon());
        assert!(read.is_err(), "{words:?} became {read:?}");
    }
    let past = parse("today at 9:30 am", noon()).unwrap_err();
    assert!(past.contains("today at 12:00"), "{past}");
}

#[test]
fn a_line_says_what_and_when() {
    let cases = [
        (
            "Can you remind me every weekday at 8:30 to take my pills?",
            "Take my pills",
            Some("2026-12-28T08:30"),
        ),
        (
            "Remind me that I need to pay the rent on the 1st",
            "Pay the rent",
            Some("2027-01-01T09:00"),
        ),
        ("I need to buy oat milk", "Buy oat milk", None),
        (
            "état des lieux tomorrow",
            "État des lieux",
            Some("2026-12-26T09:00"),
        ),
        (
            "Call the bank tomorrow at 10",
            "Call the bank",
            Some("2026-12-26T10:00"),
        ),
        (
            "remind me to call the bank on Monday.",
            "Call the bank",
            Some("2026-12-28T09:00"),
        ),
        (
            "tomorrow at 10: call the bank",
            "Call the bank",
            Some("2026-12-26T10:00"),
        ),
        (
            "In 20 minutes take out the pizza",
            "Take out the pizza",
            Some("2026-12-25T12:20"),
        ),
        (
            "Walk in the park in the evening",
            "Walk in the park",
            Some("2026-12-25T19:00"),
        ),
        ("Buy 2 apples", "Buy 2 apples", None),
        ("Read chapter 5", "Read chapter 5", None),
        ("Look at the sun", "Look at the sun", None),
        ("Plan the trip in May", "Plan the trip in May", None),
        ("Tomorrow", "Tomorrow", None),
        ("", "", None),
    ];
    for (line, what, when) in cases {
        let (text, due) = split_off(line, noon());
        assert_eq!(text, what, "{line}");
        assert_eq!(due.map(|(due, _)| due), when.map(at), "{line}");
    }
}

#[test]
fn times_read_as_people_say_them() {
    let cases = [
        ("2026-12-25T18:00", "today at 18:00"),
        ("2026-12-26T09:05", "tomorrow at 9:05"),
        ("2026-12-24T09:00", "yesterday at 9:00"),
        ("2026-12-28T10:00", "Monday 28 December at 10:00"),
        ("2027-01-02T10:00", "Saturday 2 January 2027 at 10:00"),
    ];
    for (time, right) in cases {
        assert_eq!(words(at(time), noon()), right);
    }
}

#[test]
fn they_are_kept_changed_and_finished() {
    let home = tempfile::tempdir().unwrap();
    let mine = Reminders::at(&home.path().join("new"));
    assert_eq!(mine.list().unwrap(), []);
    let bank = mine.add(
        "  Call \n the bank ",
        Some(at("2026-12-26T10:00")),
        Repeat::Never,
    );
    assert_eq!(bank.unwrap().text, "Call the bank");
    let milk = mine.add("Buy milk", None, Repeat::Daily).unwrap();
    assert_eq!(
        (milk.id, milk.repeat),
        (2, Repeat::Never),
        "no time to repeat"
    );
    mine.add(
        "Water the plants",
        Some(at("2026-12-25T18:00")),
        Repeat::Never,
    )
    .unwrap();

    // Another window reads the same file.
    let other = Reminders::at(&home.path().join("new"));
    let order = |list: &[Reminder]| list.iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(order(&other.list().unwrap()), [3, 1, 2]);
    other.finish(1, noon()).unwrap();
    assert_eq!(order(&mine.list().unwrap()), [3, 2, 1]);
    assert_eq!(order(&mine.open().unwrap()), [3, 2]);
    mine.reopen(1).unwrap();
    mine.move_to(2, Some(at("2026-12-25T13:00")), Repeat::Never)
        .unwrap();
    mine.rename(2, "Buy oat milk").unwrap();
    assert_eq!(order(&mine.open().unwrap()), [2, 3, 1]);
    mine.delete(3).unwrap();
    assert!(matches!(mine.delete(3), Err(RemindersError::Unknown(3))));
    // A number is never given twice: the assistant may still mean the old one.
    assert_eq!(mine.add("New", None, Repeat::Never).unwrap().id, 4);
    assert!(mine.add(" ", None, Repeat::Never).is_err());
    assert!(
        mine.add(&"x".repeat(LONGEST + 1), None, Repeat::Never)
            .is_err()
    );
}

#[test]
fn a_damaged_file_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("reminders.json");
    std::fs::write(&path, "{\"next\": 3, \"remin").unwrap();
    let mine = Reminders::at(home.path());
    assert!(matches!(mine.list(), Err(RemindersError::Damaged(..))));
    assert!(mine.add("New", None, Repeat::Never).is_err());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"next\": 3, \"remin"
    );
}

#[test]
fn you_are_told_once_each_time() {
    let home = tempfile::tempdir().unwrap();
    let mine = Reminders::at(home.path());
    mine.add("Bank", Some(at("2026-12-26T10:00")), Repeat::Never)
        .unwrap();
    mine.add("Pills", Some(at("2026-12-26T08:00")), Repeat::Daily)
        .unwrap();
    let told = |time: &str| {
        let told = mine.tell(at(time)).unwrap();
        told.into_iter().map(|r| r.text).collect::<Vec<_>>()
    };
    assert_eq!(told("2026-12-26T07:59"), [""; 0]);
    assert_eq!(told("2026-12-26T08:00"), ["Pills"]);
    assert_eq!(told("2026-12-26T08:01"), [""; 0]);
    assert_eq!(told("2026-12-26T10:03"), ["Bank"]);
    // Again in ten minutes, and then no more.
    mine.later(1, at("2026-12-26T10:13")).unwrap();
    assert_eq!(told("2026-12-26T10:12"), [""; 0]);
    assert_eq!(told("2026-12-26T10:13"), ["Bank"]);
    assert_eq!(told("2026-12-26T10:14"), [""; 0]);
    // Anvil was closed for days, and yesterday's pills weren't ticked off:
    // the latest is told, not each of them.
    assert_eq!(told("2026-12-29T09:00"), ["Pills"]);
    let pills = &mine.list().unwrap()[1];
    assert_eq!(pills.at(), Some(at("2026-12-29T08:00")));
    // Ticked off, it comes back tomorrow, and is never "done".
    let next = mine.finish(2, at("2026-12-29T09:10")).unwrap();
    assert_eq!((next.at(), next.done), (Some(at("2026-12-30T08:00")), None));
    // Done early: the next one is after the one that's done.
    let next = mine.finish(2, at("2026-12-29T21:00")).unwrap();
    assert_eq!(next.at(), Some(at("2026-12-31T08:00")));
}

#[test]
fn the_31st_and_weekdays_come_back() {
    let next = |repeat: Repeat, first: &str, after: &str| repeat.next(at(first), at(after));
    let monthly = |after| next(Repeat::Monthly, "2026-01-31T09:00", after);
    assert_eq!(monthly("2026-01-31T09:00"), Some(at("2026-02-28T09:00")));
    assert_eq!(monthly("2026-02-28T09:00"), Some(at("2026-03-31T09:00")));
    assert_eq!(monthly("2036-04-01T00:00"), Some(at("2036-04-30T09:00")));
    let weekdays = |after| next(Repeat::Weekdays, "2026-12-24T09:00", after);
    assert_eq!(weekdays("2026-12-25T09:00"), Some(at("2026-12-28T09:00")));
    let yearly = next(Repeat::Yearly, "2024-02-29T09:00", "2027-03-01T00:00");
    assert_eq!(yearly, Some(at("2028-02-29T09:00")));
    let weekly = next(Repeat::Weekly, "2026-12-25T09:00", "2026-12-25T09:00");
    assert_eq!(weekly, Some(at("2027-01-01T09:00")));
}

#[test]
fn only_the_latest_finished_ones_stay() {
    let home = tempfile::tempdir().unwrap();
    let mine = Reminders::at(home.path());
    for index in 0..i64::try_from(KEPT).unwrap() + 3 {
        let added = mine.add("Task", None, Repeat::Never).unwrap();
        mine.finish(added.id, soon(noon(), index)).unwrap();
    }
    let list = mine.list().unwrap();
    assert_eq!(list.len(), KEPT);
    assert_eq!(list.last().unwrap().id, 4);
}

#[test]
fn a_plain_request_leaves_nothing_to_guess() {
    let cases = [
        (
            "Remind me to call the bank tomorrow at 10",
            "Call the bank",
            "tomorrow at 10",
        ),
        (
            "remind me every weekday at 8:30 to take my pills.",
            "Take my pills",
            "every weekday at 8:30",
        ),
        (
            "Hey Anvil, remind me in 20 minutes to check the oven!",
            "Check the oven",
            "in 20 minutes",
        ),
        (
            "Can you remind me to buy eggs and milk on friday?",
            "Buy eggs and milk",
            "on friday",
        ),
    ];
    for (message, text, when) in cases {
        let found = plain_request(message, noon());
        assert_eq!(found, Some((text.into(), when.into())), "{message}");
    }
    for message in [
        "Remind me to call the bank",
        "Remind me tomorrow",
        "Call the bank tomorrow at 10",
        "Did you remind me to call the bank on friday?",
        "Remind me to call Ana at 5 and Ben at 6",
        "Remind me at 6 pm to eat and at 9 pm to sleep",
        "Remind me what we said tomorrow\nand yesterday",
        "What does remind me tomorrow mean",
        "",
    ] {
        assert_eq!(plain_request(message, noon()), None, "{message}");
    }
}
