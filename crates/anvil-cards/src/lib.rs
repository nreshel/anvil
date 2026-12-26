//! Your flashcards: one file, `~/.anvil/flashcards.json`, that stays on this
//! device. The assistant suggests cards and you say yes; which come back, and
//! when, is worked out here (see [`schedule`]).
//!
//! The file isn't in a plugin's folder: when you remove the plugin that made
//! a deck, the deck stays, until [`Decks::remove_deck`].
//!
//! Every date is given by the caller: the day on the calendar where you are.
//! An iPhone app asks iOS for it, since the time zone's file may be out of
//! its reach.

pub mod schedule;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

pub use schedule::{Grade, Progress};

/// How many cards you haven't seen a deck gives you in a day, at first.
pub const NEW_A_DAY: u32 = 10;
/// The most cards there can be: a model in a loop can't fill the disk.
const MOST: usize = 10_000;

/// What's written on a card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Words {
    /// The side you see first: 食べる.
    pub word: String,
    /// How it's read: たべる. Apart from the word, so that it can be hidden,
    /// or spoken. Empty if there's nothing to say.
    #[serde(default)]
    pub reading: String,
    pub meaning: String,
    #[serde(default)]
    pub example: String,
}

impl Words {
    /// Tidied up, or why it can't be a card.
    fn tidy(self) -> Result<Self, CardsError> {
        let tidy = |text: &str| {
            let words: Vec<_> = text.split_whitespace().collect();
            words.join(" ").nfc().collect::<String>()
        };
        let new = Self {
            word: tidy(&self.word),
            reading: tidy(&self.reading),
            meaning: tidy(&self.meaning),
            example: tidy(&self.example),
        };
        if new.word.is_empty() || new.meaning.is_empty() {
            let there = [new.word, new.meaning].concat();
            return Err(CardsError::Empty(there));
        }
        for (what, text, most) in [
            ("word", &new.word, 100),
            ("reading", &new.reading, 100),
            ("meaning", &new.meaning, 300),
            ("example", &new.example, 500),
        ] {
            if text.chars().count() > most {
                let word = new.word.chars().take(30).collect();
                return Err(CardsError::TooLong { word, what, most });
            }
        }
        Ok(new)
    }

    /// The same word. 今日 read きょう and 今日 read こんにち are two; one
    /// without a reading could be either, so it's no new card.
    fn same(&self, other: &Self) -> bool {
        let read =
            self.reading.is_empty() || other.reading.is_empty() || self.reading == other.reading;
        self.word == other.word && read
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    /// No two cards ever have the same, in any deck.
    pub id: u32,
    pub words: Words,
    /// None: you haven't seen it yet.
    #[serde(default)]
    pub progress: Option<Progress>,
}

impl Card {
    /// It's time to see it again. Never for one you haven't seen.
    fn is_due(&self, today: Date) -> bool {
        self.progress.is_some_and(|progress| progress.due <= today)
    }
}

/// A deck, in numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deck {
    pub name: String,
    pub cards: usize,
    /// How many you haven't seen yet.
    pub unseen: usize,
    /// How many there are to do today, new ones too.
    pub today: usize,
    pub new_a_day: u32,
}

/// What adding cards would come to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// The deck they go in, by the name it has if it's there.
    pub deck: String,
    /// The new ones, tidied up.
    pub new: Vec<Words>,
    /// Words the deck has already, or that came twice.
    pub already: Vec<String>,
}

/// What became of the cards you added.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Added {
    pub cards: Vec<Card>,
    /// Words the deck has already: those cards, and how far you are with
    /// them, stay as they are.
    pub already: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum CardsError {
    #[error("Give the deck a name of at most 60 characters.")]
    Name,
    #[error("A card needs a word and a meaning. This one has only \"{0}\".")]
    Empty(String),
    #[error("The {what} of the card \"{word}\" is too long: keep it under {most} characters.")]
    TooLong {
        word: String,
        what: &'static str,
        most: usize,
    },
    #[error("There's no room for more than {MOST} cards. Delete some first.")]
    Full,
    #[error("The deck has another card for \"{0}\".")]
    Twice(String),
    #[error("There's no deck called \"{0}\".")]
    UnknownDeck(String),
    #[error("There's no card {0}.")]
    Unknown(u32),
    #[error("That card comes back on {0}.")]
    NotDue(Date),
    #[error(
        "The flashcards couldn't be read ({0}): the file {1} is damaged, or from a newer Anvil. \
         Nothing was changed."
    )]
    Unreadable(serde_json::Error, PathBuf),
    #[error("The flashcards couldn't be kept: {0}")]
    Io(#[from] io::Error),
}

/// What's in the file. What this Anvil doesn't know in it is an error: writing
/// the file again would lose it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    /// The latest card's id.
    latest: u32,
    decks: Vec<KeptDeck>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptDeck {
    name: String,
    new_a_day: u32,
    /// The one you answered last is the last.
    cards: Vec<Card>,
}

impl KeptDeck {
    /// The cards to do: those from before today, the longest due first, then
    /// new ones, then those you didn't know a moment ago.
    fn to_do(&self, today: Date) -> Vec<&Card> {
        let answered = |card: &Card| card.progress.is_some_and(|p| p.last == today);
        let (again, mut before): (Vec<_>, Vec<_>) = self
            .cards
            .iter()
            .filter(|card| card.is_due(today))
            .partition(|card| answered(card));
        before.sort_by_key(|card| (card.progress.map(|p| p.due), card.id));
        let begun = (self.cards.iter())
            .filter(|card| card.progress.is_some_and(|p| p.first == today))
            .count();
        let room = usize::try_from(self.new_a_day).unwrap_or(usize::MAX);
        let new = (self.cards.iter())
            .filter(|card| card.progress.is_none())
            .take(room.saturating_sub(begun));
        before.into_iter().chain(new).chain(again).collect()
    }
}

impl Kept {
    /// What adding `cards` to the deck `name` comes to, or why they can't be
    /// added: all of them or none.
    fn plan(&self, name: &str, cards: Vec<Words>) -> Result<Plan, CardsError> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || name.chars().count() > 60 {
            return Err(CardsError::Name);
        }
        let deck = self.decks.iter().find(|deck| same_name(deck, &name));
        let mut plan = Plan {
            deck: deck.map_or(name, |deck| deck.name.clone()),
            ..Plan::default()
        };
        let there = deck.map_or(&[][..], |deck| &deck.cards);
        for words in cards {
            let words = words.tidy()?;
            let mut known = there.iter().map(|card| &card.words).chain(&plan.new);
            if known.any(|other| other.same(&words)) {
                plan.already.push(words.word);
            } else {
                plan.new.push(words);
            }
        }
        let all: usize = self.decks.iter().map(|deck| deck.cards.len()).sum();
        if all + plan.new.len() > MOST {
            return Err(CardsError::Full);
        }
        Ok(plan)
    }

    fn deck(&mut self, name: &str) -> Result<&mut KeptDeck, CardsError> {
        let name = name.trim();
        let deck = self.decks.iter_mut().find(|deck| same_name(deck, name));
        deck.ok_or_else(|| CardsError::UnknownDeck(name.into()))
    }

    /// The deck a card is in, and where.
    fn find(&mut self, id: u32) -> Result<(&mut KeptDeck, usize), CardsError> {
        self.decks
            .iter_mut()
            .find_map(|deck| {
                let place = deck.cards.iter().position(|card| card.id == id)?;
                Some((deck, place))
            })
            .ok_or(CardsError::Unknown(id))
    }
}

fn same_name(deck: &KeptDeck, name: &str) -> bool {
    deck.name.to_lowercase() == name.to_lowercase()
}

/// Your decks. Nothing is kept in memory: another window of Anvil may change
/// them too.
#[derive(Debug, Clone)]
pub struct Decks {
    path: PathBuf,
}

impl Decks {
    /// The ones in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            path: home.join("flashcards.json"),
        }
    }

    /// The ones in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    fn read(&self) -> Result<Kept, CardsError> {
        match fs::read(&self.path) {
            Ok(text) => serde_json::from_slice(&text)
                .map_err(|error| CardsError::Unreadable(error, self.path.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Kept::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Changes them. The new file takes the old one's place once all of it is
    /// on the disk, so stopping halfway loses nothing.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Kept) -> Result<T, CardsError>,
    ) -> Result<T, CardsError> {
        let folder = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        // One change at a time, in any window of Anvil. Closing it unlocks it.
        let lock = File::create(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut kept = self.read()?;
        let result = change(&mut kept)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        let text = serde_json::to_vec_pretty(&kept).map_err(io::Error::from)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        Ok(result)
    }

    /// Your decks, in the order you made them.
    pub fn decks(&self, today: Date) -> Result<Vec<Deck>, CardsError> {
        let decks = self.read()?.decks;
        let numbers = decks.iter().map(|deck| Deck {
            name: deck.name.clone(),
            cards: deck.cards.len(),
            unseen: (deck.cards.iter())
                .filter(|card| card.progress.is_none())
                .count(),
            today: deck.to_do(today).len(),
            new_a_day: deck.new_a_day,
        });
        Ok(numbers.collect())
    }

    /// All the cards of a deck, the oldest first.
    pub fn cards(&self, deck: &str) -> Result<Vec<Card>, CardsError> {
        let mut kept = self.read()?;
        let mut cards = std::mem::take(&mut kept.deck(deck)?.cards);
        cards.sort_by_key(|card| card.id);
        Ok(cards)
    }

    /// The cards to do today, in order. Ask again after each answer: one you
    /// didn't know comes back at the end.
    pub fn to_do(&self, deck: &str, today: Date) -> Result<Vec<Card>, CardsError> {
        let mut kept = self.read()?;
        let deck = kept.deck(deck)?;
        Ok(deck.to_do(today).into_iter().cloned().collect())
    }

    /// The names of your decks, in the order you made them.
    pub fn names(&self) -> Result<Vec<String>, CardsError> {
        let decks = self.read()?.decks;
        Ok(decks.into_iter().map(|deck| deck.name).collect())
    }

    /// What [`Decks::add`] would do, to ask about it first.
    pub fn plan(&self, deck: &str, cards: Vec<Words>) -> Result<Plan, CardsError> {
        self.read()?.plan(deck, cards)
    }

    /// Adds cards to a deck, which is made if it's new. All of them or, if one
    /// can't be a card, none.
    pub fn add(&self, deck: &str, cards: Vec<Words>) -> Result<Added, CardsError> {
        // Nothing new: no empty deck, and the file stays as it is.
        let plan = self.plan(deck, cards.clone())?;
        if plan.new.is_empty() {
            return Ok(Added {
                cards: Vec::new(),
                already: plan.already,
            });
        }
        self.change(|kept| {
            let plan = kept.plan(deck, cards)?;
            if !kept.decks.iter().any(|deck| deck.name == plan.deck) {
                kept.decks.push(KeptDeck {
                    name: plan.deck.clone(),
                    new_a_day: NEW_A_DAY,
                    cards: Vec::new(),
                });
            }
            let mut id = kept.latest;
            let deck = kept.deck(&plan.deck)?;
            let mut cards = Vec::new();
            for words in plan.new {
                id = id.checked_add(1).ok_or(CardsError::Full)?;
                cards.push(Card {
                    id,
                    words,
                    progress: None,
                });
            }
            deck.cards.extend(cards.iter().cloned());
            kept.latest = id;
            Ok(Added {
                cards,
                already: plan.already,
            })
        })
    }

    /// Your answer to a card: it comes back on `progress.due`. Only one that's
    /// due, or that you haven't seen: a second tap changes nothing.
    pub fn answer(&self, id: u32, grade: Grade, today: Date) -> Result<Card, CardsError> {
        self.change(|kept| {
            let (deck, place) = kept.find(id)?;
            if let Some(progress) = deck.cards[place].progress
                && progress.due > today
            {
                return Err(CardsError::NotDue(progress.due));
            }
            let mut card = deck.cards.remove(place);
            card.progress = Some(schedule::after(card.progress, grade, today));
            deck.cards.push(card.clone());
            Ok(card)
        })
    }

    /// Writes something else on a card. How far you are with it stays.
    pub fn edit(&self, id: u32, words: Words) -> Result<Card, CardsError> {
        let words = words.tidy()?;
        self.change(|kept| {
            let (deck, place) = kept.find(id)?;
            let others = deck.cards.iter().filter(|card| card.id != id);
            if others.into_iter().any(|card| card.words.same(&words)) {
                return Err(CardsError::Twice(words.word));
            }
            deck.cards[place].words = words;
            Ok(deck.cards[place].clone())
        })
    }

    pub fn delete(&self, id: u32) -> Result<(), CardsError> {
        self.change(|kept| {
            let (deck, place) = kept.find(id)?;
            deck.cards.remove(place);
            Ok(())
        })
    }

    /// How many cards you haven't seen the deck gives you in a day.
    pub fn set_new_a_day(&self, deck: &str, new_a_day: u32) -> Result<(), CardsError> {
        self.change(|kept| {
            kept.deck(deck)?.new_a_day = new_a_day;
            Ok(())
        })
    }

    /// Deletes a deck, its cards and how far you are with them. Ask first:
    /// there's no way back.
    pub fn remove_deck(&self, deck: &str) -> Result<(), CardsError> {
        self.change(|kept| {
            let name = kept.deck(deck)?.name.clone();
            kept.decks.retain(|deck| deck.name != name);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
