use super::*;
use Grade::{Again, Easy, Good, Hard};
use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::{Offset, TimeZone};

const DECK: &str = "Japanese";

/// Some decks in a folder of their own, which goes when it's dropped.
struct Desk {
    home: tempfile::TempDir,
    decks: Decks,
}

fn desk() -> Desk {
    let home = tempfile::tempdir().unwrap();
    let decks = Decks::at(home.path());
    Desk { home, decks }
}

impl Desk {
    /// Adds these words and says their ids.
    fn with(&self, words: &[&str]) -> Vec<u32> {
        let cards = words.iter().map(|word| card(word, "", "a word")).collect();
        let added = self.decks.add(DECK, cards).unwrap();
        added.cards.iter().map(|card| card.id).collect()
    }

    fn to_do(&self, today: Date) -> Vec<String> {
        let cards = self.decks.to_do(DECK, today).unwrap();
        cards.into_iter().map(|card| card.words.word).collect()
    }

    fn answer(&self, id: u32, grade: Grade, today: Date) -> Progress {
        let card = self.decks.answer(id, grade, today).unwrap();
        card.progress.unwrap()
    }

    fn file(&self) -> PathBuf {
        self.home.path().join("flashcards.json")
    }
}

fn card(word: &str, reading: &str, meaning: &str) -> Words {
    Words {
        word: word.into(),
        reading: reading.into(),
        meaning: meaning.into(),
        example: String::new(),
    }
}

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

/// The day each of these answers brings a card back, each given on the day it
/// was due.
fn dates(from: &str, grades: &[Grade]) -> Vec<String> {
    let (mut today, mut progress) = (day(from), None);
    let mut dates = Vec::new();
    for grade in grades {
        let next = schedule::after(progress, *grade, today);
        dates.push(next.due.to_string());
        (today, progress) = (next.due, Some(next));
    }
    dates
}

/// The waits, in days.
fn waits(grades: &[Grade]) -> Vec<u32> {
    let (mut today, mut progress) = (date(2027, 3, 1), None);
    let mut waits = Vec::new();
    for grade in grades {
        let next = schedule::after(progress, *grade, today);
        waits.push(next.days);
        (today, progress) = (next.due, Some(next));
    }
    waits
}

#[test]
fn good_comes_back_after_one_day_then_three_then_more() {
    assert_eq!(waits(&[Good; 6]), [1, 3, 8, 20, 50, 125]);
}

#[test]
fn easy_waits_longer_and_hard_waits_less() {
    assert_eq!(waits(&[Easy, Easy, Easy]), [3, 11, 41]);
    assert_eq!(waits(&[Hard, Hard, Hard]), [1, 2, 3]);
    // Whatever came before, a better answer never comes back sooner.
    for before in [
        vec![Good],
        vec![Good, Good],
        vec![Hard; 12],
        vec![Easy; 3],
        vec![Good, Again, Good],
    ] {
        let next = [Again, Hard, Good, Easy].map(|grade| {
            let grades = [before.as_slice(), &[grade]].concat();
            waits(&grades).pop().unwrap()
        });
        assert!(next.is_sorted_by(|a, b| a < b), "{before:?}: {next:?}");
    }
}

#[test]
fn a_forgotten_card_comes_back_today_and_then_more_slowly() {
    let waits = waits(&[Good, Good, Good, Again, Good, Good, Good]);
    assert_eq!(waits, [1, 3, 8, 0, 1, 3, 7]);
}

#[test]
fn an_answer_is_counted_and_only_a_known_card_is_forgotten() {
    let today = date(2027, 1, 10);
    let new = schedule::after(None, Again, today);
    assert_eq!((new.answers, new.forgotten, new.due), (1, 0, today));
    let known = schedule::after(Some(new), Good, today);
    let forgotten = schedule::after(Some(known), Again, known.due);
    assert_eq!((forgotten.answers, forgotten.forgotten), (3, 1));
    assert_eq!((forgotten.first, forgotten.last), (today, known.due));
}

#[test]
fn a_late_answer_counts_half_of_the_days_it_was_late() {
    let known = schedule::after(None, Good, date(2027, 1, 1));
    let on_time = schedule::after(Some(known), Good, date(2027, 1, 2));
    // 10 days late: as if it had waited 1 + 5 days.
    let late = schedule::after(Some(known), Good, date(2027, 1, 12));
    assert_eq!((on_time.days, late.days), (3, 15));
}

#[test]
fn a_card_never_stays_away_longer_than_a_year() {
    assert_eq!(waits(&[Easy; 30]).pop(), Some(schedule::LONGEST));
    // Nor at the end of the calendar.
    let end = schedule::after(None, Easy, Date::MAX);
    assert_eq!(end.due, Date::MAX);
}

#[test]
fn dates_go_over_the_end_of_a_month_and_a_year() {
    assert_eq!(
        dates("2027-01-30", &[Good; 3]),
        ["2027-01-31", "2027-02-03", "2027-02-11"]
    );
    assert_eq!(
        dates("2026-12-28", &[Good; 3]),
        ["2026-12-29", "2027-01-01", "2027-01-09"]
    );
    assert_eq!(dates("2027-04-30", &[Good]), ["2027-05-01"]);
}

#[test]
fn dates_count_the_29th_of_february_when_there_is_one() {
    assert_eq!(
        dates("2028-02-28", &[Good, Good]),
        ["2028-02-29", "2028-03-03"]
    );
    assert_eq!(
        dates("2027-02-28", &[Good, Good]),
        ["2027-03-01", "2027-03-04"]
    );
    // 2100 has none.
    assert_eq!(dates("2100-02-28", &[Good]), ["2100-03-01"]);
}

/// The day on the calendar at this moment, so many hours from Greenwich.
fn here(moment: &str, hours: i8) -> Date {
    let moment: Timestamp = moment.parse().unwrap();
    let zone = TimeZone::fixed(Offset::constant(hours));
    moment.to_zoned_datetime(zone).date()
}

#[test]
fn the_day_is_the_one_where_you_are() {
    // Chicago (-6) in the evening is Tokyo's (+9) next morning.
    let moment = "2027-01-15T02:00:00Z";
    let (chicago, tokyo) = (here(moment, -6), here(moment, 9));
    assert_eq!((chicago, tokyo), (date(2027, 1, 14), date(2027, 1, 15)));

    let desk = desk();
    let id = desk.with(&["駅"])[0];
    // 8 in the morning in Tokyo, while Greenwich still has the day before.
    let morning = here("2027-01-15T23:00:00Z", 9);
    assert_eq!(desk.answer(id, Good, morning).due, date(2027, 1, 17));
}

#[test]
fn flying_across_the_date_line_neither_loses_nor_doubles_a_card() {
    let desk = desk();
    let ids = desk.with(&["駅", "水"]);
    // To Japan: the calendar jumps ahead, and the card is there on time.
    desk.answer(ids[0], Good, date(2027, 1, 14));
    assert_eq!(desk.to_do(date(2027, 1, 15)), ["駅", "水"]);
    // And home, where it's the day before: not due again, until it is.
    assert_eq!(desk.answer(ids[0], Good, date(2027, 1, 28)).days, 18);
    desk.answer(ids[1], Good, date(2027, 1, 28));
    assert!(desk.to_do(date(2027, 1, 27)).is_empty());
    assert!(desk.to_do(date(2027, 1, 28)).is_empty());
    assert_eq!(desk.to_do(date(2027, 1, 29)), ["水"]);
    // One due that day, answered a day "before" it was: no trouble.
    let back = desk.answer(ids[1], Again, date(2027, 1, 29));
    let earlier = schedule::after(Some(back), Good, date(2027, 1, 28));
    assert_eq!(earlier.due, date(2027, 1, 29));
}

#[test]
fn a_day_has_its_old_cards_then_new_ones_then_those_you_missed() {
    let desk = desk();
    let ids = desk.with(&["一", "二", "三", "四"]);
    let (monday, tuesday) = (date(2027, 1, 4), date(2027, 1, 5));
    desk.answer(ids[0], Good, monday);
    assert_eq!(desk.to_do(monday), ["二", "三", "四"]);
    assert_eq!(desk.to_do(tuesday), ["一", "二", "三", "四"]);
    // Those you miss come round again in turn, not one over and over.
    desk.answer(ids[1], Again, tuesday);
    desk.answer(ids[0], Again, tuesday);
    assert_eq!(desk.to_do(tuesday), ["三", "四", "二", "一"]);
    desk.answer(ids[1], Again, tuesday);
    assert_eq!(desk.to_do(tuesday), ["三", "四", "一", "二"]);
    // The longest due comes first.
    desk.answer(ids[2], Good, tuesday);
    assert_eq!(desk.to_do(date(2027, 1, 9)), ["一", "二", "三", "四"]);
}

#[test]
fn only_so_many_new_cards_come_in_a_day() {
    let desk = desk();
    let words: Vec<String> = (1..=25).map(|n| format!("word {n}")).collect();
    let ids = desk.with(&words.iter().map(String::as_str).collect::<Vec<_>>());
    let today = date(2027, 1, 4);
    assert_eq!(desk.to_do(today).len(), 10);
    for id in &ids[..4] {
        desk.answer(*id, Good, today);
    }
    // One you missed was new today too.
    desk.answer(ids[4], Again, today);
    assert_eq!(desk.to_do(today).len(), 5 + 1);
    // Tomorrow: the 5, and 10 new ones.
    assert_eq!(desk.to_do(date(2027, 1, 5)).len(), 15);

    desk.decks.set_new_a_day(DECK, 0).unwrap();
    assert_eq!(desk.to_do(today), ["word 5"]);
    desk.decks.set_new_a_day(DECK, 100).unwrap();
    let deck = &desk.decks.decks(today).unwrap()[0];
    assert_eq!((deck.cards, deck.unseen, deck.today), (25, 20, 21));
    assert_eq!(deck.new_a_day, 100);
}

#[test]
fn a_second_tap_changes_nothing() {
    let desk = desk();
    let id = desk.with(&["水"])[0];
    let today = date(2027, 1, 4);
    let first = desk.answer(id, Good, today);
    let second = desk.decks.answer(id, Good, today);
    assert!(matches!(second, Err(CardsError::NotDue(due)) if due == first.due));
    assert_eq!(desk.decks.cards(DECK).unwrap()[0].progress, Some(first));
}

#[test]
fn everything_is_there_after_a_restart() {
    let desk = desk();
    let today = date(2027, 1, 4);
    let mut words = card("食べる", "たべる", "to eat");
    words.example = "寿司を食べる。".into();
    let id = desk.decks.add(DECK, vec![words.clone()]).unwrap().cards[0].id;
    let before = desk.answer(id, Hard, today);
    desk.decks.set_new_a_day(DECK, 7).unwrap();

    // Another Anvil, which knows only the file.
    let again = Decks::at(desk.home.path());
    let kept = again.cards(DECK).unwrap();
    assert_eq!(kept[0].words, words);
    assert_eq!(kept[0].progress, Some(before));
    assert_eq!(again.decks(today).unwrap()[0].new_a_day, 7);
    // An id is never used twice, not even a deleted card's.
    again.delete(id).unwrap();
    let new = again.add(DECK, vec![card("水", "みず", "water")]).unwrap();
    assert_ne!(new.cards[0].id, id);
}

#[test]
fn a_file_that_cannot_be_read_is_never_written_over() {
    let desk = desk();
    let id = desk.with(&["水"])[0];
    let whole = fs::read_to_string(desk.file()).unwrap();
    let newer = whole.replacen('{', "{\n  \"voices\": [],", 1);
    for text in ["", "{", &whole[..whole.len() / 2], newer.as_str()] {
        fs::write(desk.file(), text).unwrap();
        let today = date(2027, 1, 4);
        let results = [
            desk.decks.decks(today).map(drop),
            desk.decks.to_do(DECK, today).map(drop),
            desk.decks.add(DECK, vec![card("火", "", "fire")]).map(drop),
            desk.decks.answer(id, Good, today).map(drop),
            desk.decks.delete(id),
            desk.decks.remove_deck(DECK),
        ];
        for result in results {
            assert!(
                matches!(result, Err(CardsError::Unreadable(..))),
                "{text:?}"
            );
        }
        assert_eq!(fs::read_to_string(desk.file()).unwrap(), text);
    }
}

#[test]
fn what_cannot_be_a_card_adds_none_of_them() {
    let desk = desk();
    let long = "あ".repeat(101);
    for bad in [
        card("", "みず", "water"),
        card("水", "みず", " "),
        card(&long, "", "too long"),
        card("水", &long, "too long"),
    ] {
        let cards = vec![card("火", "ひ", "fire"), bad];
        assert!(desk.decks.add(DECK, cards).is_err());
    }
    assert!(matches!(
        desk.decks.add("  ", vec![card("火", "ひ", "fire")]),
        Err(CardsError::Name)
    ));
    assert!(!desk.file().exists());
}

#[test]
fn a_word_the_deck_has_keeps_its_progress() {
    let desk = desk();
    let today = date(2027, 1, 4);
    let id = (desk.decks)
        .add(DECK, vec![card("今日", "きょう", "today")])
        .unwrap()
        .cards[0]
        .id;
    let progress = desk.answer(id, Good, today);
    // Again, in another case, with が as two letters, and twice at once.
    let cards = vec![
        card(" 今日 ", "きょう", "this day"),
        card("今日", "", "today"),
        card("今日", "こんにち", "these days"),
        card("が", "", "but"),
        card("か\u{3099}", "", "but"),
    ];
    let added = desk.decks.add("japanese", cards).unwrap();
    assert_eq!(added.already, ["今日", "今日", "が"]);
    assert_eq!(added.cards.len(), 2);
    let kept = desk.decks.cards(DECK).unwrap();
    assert_eq!(kept[0].words.meaning, "today");
    assert_eq!(kept[0].progress, Some(progress));
    assert_eq!(desk.decks.decks(today).unwrap().len(), 1);
}

#[test]
fn a_card_can_be_corrected_without_starting_over() {
    let desk = desk();
    let ids = desk.with(&["水", "火"]);
    let progress = desk.answer(ids[0], Good, date(2027, 1, 4));
    let right = card("水", "みず", "water");
    let edited = desk.decks.edit(ids[0], right.clone()).unwrap();
    assert_eq!((edited.words, edited.progress), (right, Some(progress)));
    // Not into another card's word.
    let twice = desk.decks.edit(ids[0], card("火", "", "fire"));
    assert!(matches!(twice, Err(CardsError::Twice(word)) if word == "火"));
    assert!(matches!(
        desk.decks.edit(99, card("木", "", "tree")),
        Err(CardsError::Unknown(99))
    ));
}

#[test]
fn there_is_an_end_to_how_many_cards_there_can_be() {
    let desk = desk();
    let many = |from: usize, to: usize| {
        let words = (from..to).map(|n| card(&n.to_string(), "", "a number"));
        words.collect::<Vec<_>>()
    };
    desk.decks.add(DECK, many(0, MOST)).unwrap();
    // In any deck, and then none of them is added.
    let more = desk.decks.add("Other", many(0, 2));
    assert!(matches!(more, Err(CardsError::Full)));
    assert_eq!(desk.decks.decks(date(2027, 1, 4)).unwrap().len(), 1);
}

#[test]
fn two_windows_at_once_lose_nothing() {
    let desk = desk();
    std::thread::scope(|scope| {
        for window in 0..4 {
            let decks = Decks::at(desk.home.path());
            scope.spawn(move || {
                for n in 0..10 {
                    let word = format!("{window}/{n}");
                    decks.add(DECK, vec![card(&word, "", "a word")]).unwrap();
                }
            });
        }
    });
    let cards = desk.decks.cards(DECK).unwrap();
    let ids: std::collections::BTreeSet<_> = cards.iter().map(|card| card.id).collect();
    assert_eq!((cards.len(), ids.len()), (40, 40));
}

#[test]
fn deleting_a_deck_leaves_the_others() {
    let desk = desk();
    let today = date(2027, 1, 4);
    let id = desk.with(&["水"])[0];
    desk.answer(id, Good, today);
    (desk.decks)
        .add("Spanish", vec![card("agua", "", "water")])
        .unwrap();
    desk.decks.remove_deck(DECK).unwrap();
    assert_eq!(desk.decks.names().unwrap(), ["Spanish"]);
    assert!(matches!(
        desk.decks.cards(DECK),
        Err(CardsError::UnknownDeck(_))
    ));
}

#[test]
fn what_adding_comes_to_is_known_before() {
    let desk = desk();
    desk.with(&["水"]);
    let cards = vec![
        card("水", "", "water"),
        card(" 火 ", "ひ", "fire"),
        card("火", "ひ", "fire"),
    ];
    let before = fs::read(desk.file()).unwrap();
    let plan = desk.decks.plan(" japanese ", cards.clone()).unwrap();
    assert_eq!(plan.deck, DECK);
    assert_eq!(plan.new, [card("火", "ひ", "fire")]);
    assert_eq!(plan.already, ["水", "火"]);
    assert_eq!(fs::read(desk.file()).unwrap(), before);
    let added = desk.decks.add(DECK, cards).unwrap();
    assert_eq!(added.cards[0].words, plan.new[0]);
    assert_eq!(added.already, plan.already);
    // Nothing new makes no deck.
    desk.decks.add("Empty", Vec::new()).unwrap();
    assert_eq!(desk.decks.names().unwrap(), [DECK]);
}
