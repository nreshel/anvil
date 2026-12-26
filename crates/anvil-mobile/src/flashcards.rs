//! Your flashcards on the phone (anvil-cards): the decks, and the cards to do
//! today. The model adds to them in a chat, once you say yes. They're in
//! `flashcards.json` in the app's folder, not in a plugin's: removing the
//! tutor that made a deck leaves the deck.
//!
//! The app says what day it is, as iOS knows it where you are.

use std::path::Path;

use anvil_agent::Decks;
use anvil_cards::{Card, Date, Grade, Words, schedule};

use crate::{MobileError, failed};

/// A day on the calendar (the Gregorian one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct Day {
    pub year: i16,
    pub month: i8,
    pub day: i8,
}

impl Day {
    fn date(self) -> Result<Date, MobileError> {
        Date::new(self.year, self.month, self.day).map_err(failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FlashcardDeck {
    pub name: String,
    pub cards: u32,
    /// How many you haven't seen yet.
    pub unseen: u32,
    /// How many there are to do today.
    pub today: u32,
    /// How many of the unseen ones come in a day.
    pub new_a_day: u32,
}

/// What's written on a card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FlashcardWords {
    pub word: String,
    /// How it's read. Empty if there's nothing to say.
    pub reading: String,
    pub meaning: String,
    pub example: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Flashcard {
    pub id: u32,
    pub words: FlashcardWords,
    /// In how many days it comes back: 0 or less is today. None: you haven't
    /// seen it yet.
    pub comes_back: Option<i32>,
    /// The days until it would, after each answer, in the order of
    /// `FlashcardGrade`. 0 is today.
    pub waits: Vec<u32>,
}

/// How well you knew a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FlashcardGrade {
    Again,
    Hard,
    Good,
    Easy,
}

const GRADES: [Grade; 4] = [Grade::Again, Grade::Hard, Grade::Good, Grade::Easy];

fn decks(folder: &str) -> Decks {
    Decks::at(Path::new(folder))
}

fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn shown(card: Card, today: Date) -> Flashcard {
    let progress = card.progress;
    let comes_back = progress.map(|progress| {
        let days = today.until(progress.due);
        days.map_or(0, |days| days.get_days())
    });
    Flashcard {
        id: card.id,
        words: FlashcardWords {
            word: card.words.word,
            reading: card.words.reading,
            meaning: card.words.meaning,
            example: card.words.example,
        },
        comes_back,
        waits: GRADES
            .map(|grade| schedule::after(progress, grade, today).days)
            .to_vec(),
    }
}

/// Your decks, in the order you made them. An error if the file can't be
/// read: nothing is written over it then.
#[uniffi::export]
pub fn flashcard_decks(folder: String, today: Day) -> Result<Vec<FlashcardDeck>, MobileError> {
    let decks = decks(&folder).decks(today.date()?).map_err(failed)?;
    let shown = decks.into_iter().map(|deck| FlashcardDeck {
        name: deck.name,
        cards: count(deck.cards),
        unseen: count(deck.unseen),
        today: count(deck.today),
        new_a_day: deck.new_a_day,
    });
    Ok(shown.collect())
}

/// All the cards of a deck, the oldest first.
#[uniffi::export]
pub fn flashcards(folder: String, deck: String, today: Day) -> Result<Vec<Flashcard>, MobileError> {
    let today = today.date()?;
    let cards = decks(&folder).cards(&deck).map_err(failed)?;
    Ok(cards.into_iter().map(|card| shown(card, today)).collect())
}

/// The cards to do today, in order. Ask again after each answer.
#[uniffi::export]
pub fn flashcards_to_do(
    folder: String,
    deck: String,
    today: Day,
) -> Result<Vec<Flashcard>, MobileError> {
    let today = today.date()?;
    let cards = decks(&folder).to_do(&deck, today).map_err(failed)?;
    Ok(cards.into_iter().map(|card| shown(card, today)).collect())
}

/// Your answer to a card that's due, or that you hadn't seen.
#[uniffi::export]
pub fn answer_flashcard(
    folder: String,
    id: u32,
    grade: FlashcardGrade,
    today: Day,
) -> Result<Flashcard, MobileError> {
    let today = today.date()?;
    let grade = match grade {
        FlashcardGrade::Again => Grade::Again,
        FlashcardGrade::Hard => Grade::Hard,
        FlashcardGrade::Good => Grade::Good,
        FlashcardGrade::Easy => Grade::Easy,
    };
    let card = decks(&folder).answer(id, grade, today).map_err(failed)?;
    Ok(shown(card, today))
}

/// Writes something else on a card. How far you are with it stays.
#[uniffi::export]
pub fn edit_flashcard(folder: String, id: u32, words: FlashcardWords) -> Result<(), MobileError> {
    let words = Words {
        word: words.word,
        reading: words.reading,
        meaning: words.meaning,
        example: words.example,
    };
    decks(&folder).edit(id, words).map_err(failed)?;
    Ok(())
}

#[uniffi::export]
pub fn delete_flashcard(folder: String, id: u32) -> Result<(), MobileError> {
    decks(&folder).delete(id).map_err(failed)
}

/// How many cards you haven't seen the deck gives you in a day.
#[uniffi::export]
pub fn set_new_flashcards(folder: String, deck: String, new_a_day: u32) -> Result<(), MobileError> {
    (decks(&folder).set_new_a_day(&deck, new_a_day)).map_err(failed)
}

/// Deletes a deck, its cards and how far you are with them. Ask first.
#[uniffi::export]
pub fn remove_flashcard_deck(folder: String, deck: String) -> Result<(), MobileError> {
    decks(&folder).remove_deck(&deck).map_err(failed)
}
