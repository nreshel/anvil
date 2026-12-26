//! The user's flashcards (anvil-cards), as a tool: the model writes the cards,
//! the user says yes, and Anvil keeps them and works out when each comes back.

use anvil_cards::{Decks, Words};
use anvil_tools::{Flashcard, FlashcardsCall, ToolError, ToolOutput};

use crate::extras::{about_plugins, goes_ahead, making_one, said, wants_a_plugin, words_of};
use crate::{plugins, prompt};

/// Whether a message is about the user's flashcards: words alone can't save
/// one. `asked` is what they wrote, `conversation` the chat before it.
pub fn is_about_flashcards(asked: &str, conversation: &str, decks: &Decks) -> bool {
    if names_them(asked) {
        return true;
    }
    let words = words_of(asked);
    let has = |any: &[&str]| words.iter().any(|word| any.contains(&&**word));
    // "Put 水 in my Japanese deck": other things are called so too.
    let some = decks.names().is_ok_and(|names| !names.is_empty());
    if some && has(&["card", "cards", "deck", "decks"]) {
        return true;
    }
    // "Yes", or "five more", where the chat was just about them.
    const MORE: &[&str] = &["more", "again", "another", "add", "save"];
    let (before, answer) = said(conversation);
    let on_them = names_them(&answer) || before.last().is_some_and(|last| names_them(last));
    on_them && (goes_ahead(asked) || words.len() <= 8 && has(MORE))
}

/// The text says "flashcards".
pub(crate) fn names_them(text: &str) -> bool {
    let text = text.to_lowercase();
    ["flashcard", "flash card", "flash-card"]
        .iter()
        .any(|name| text.contains(name))
}

/// What a message is about: `(plugins, flashcards)`. "Build a tutor bundle
/// with flashcards" is about a plugin only: offered both, a model may write
/// the cards instead.
pub(crate) fn which(
    asked: &str,
    conversation: &str,
    names: &[String],
    decks: Option<&Decks>,
) -> (bool, bool) {
    let plugin = wants_a_plugin(asked, conversation, names);
    let cards = decks.is_some_and(|decks| is_about_flashcards(asked, conversation, decks));
    if !(plugin && cards) {
        return (plugin, cards);
    }
    if !names_them(asked) || about_plugins(asked) {
        return (true, false);
    }
    // "Now add the flashcards", while the chat makes a plugin, could be either.
    (making_one(conversation, names), true)
}

/// The flashcards, in a run where the model may add some.
pub(crate) struct Offer {
    decks: Decks,
    /// The message is about them, not only a skill that's on.
    pub asked: bool,
}

impl Offer {
    pub(crate) fn new(decks: Decks, asked: bool) -> Self {
        Self { decks, asked }
    }

    /// Makes `call` what would be saved, so that what you approve is what's
    /// added. One that can't be stays as it is: `refuse` says why.
    pub(crate) fn settle(&self, call: &mut FlashcardsCall) {
        let FlashcardsCall::AddFlashcards {
            deck,
            cards,
            already,
        } = call;
        if let Ok(plan) = self.decks.plan(deck, cards.iter().map(words).collect()) {
            *deck = plan.deck;
            *cards = plan.new.into_iter().map(card).collect();
            *already = plan.already;
        }
    }

    /// Why these can't be added, before you're asked.
    pub(crate) fn refuse(&self, call: &FlashcardsCall) -> Option<String> {
        let FlashcardsCall::AddFlashcards {
            deck,
            cards,
            already,
        } = call;
        let plan = match self.decks.plan(deck, cards.iter().map(words).collect()) {
            Ok(plan) => plan,
            Err(error) => return Some(error.to_string()),
        };
        if plan.new.is_empty() {
            return Some(prompt::cards_there(deck, already));
        }
        let wrong = without_kana(&plan.new);
        (!wrong.is_empty()).then(|| prompt::without_kana(&wrong))
    }

    pub(crate) fn run(&self, call: &FlashcardsCall) -> Result<ToolOutput, ToolError> {
        let FlashcardsCall::AddFlashcards { deck, cards, .. } = call;
        let added = (self.decks)
            .add(deck, cards.iter().map(words).collect())
            .map_err(|error| ToolError::Rejected(error.to_string()))?;
        let new: Vec<_> = added.cards.iter().map(|card| &*card.words.word).collect();
        Ok(ToolOutput {
            summary: format!("Added {} to {deck}", call.count()),
            text: prompt::cards_added(deck, &new),
            exit_code: None,
        })
    }

    /// What the system prompt says about them.
    pub(crate) fn guidance(&self) -> String {
        prompt::flashcards(&self.decks.names().unwrap_or_default())
    }
}

/// The Japanese words without a reading in kana: たべる written as "taberu",
/// which the user wants to learn to do without, or 寿司 read as 寿司. Only where
/// Japanese is sure, from kana on one of the cards: a Chinese word has its
/// reading in Latin letters.
fn without_kana(cards: &[Words]) -> Vec<&str> {
    let kana = |text: &str| text.chars().any(|c| ('\u{3041}'..='\u{30ff}').contains(&c));
    let kanji =
        |text: &str| (text.chars()).any(|c| c == '々' || ('\u{3400}'..='\u{9fff}').contains(&c));
    if !cards
        .iter()
        .any(|card| kana(&card.word) || kana(&card.example))
    {
        return Vec::new();
    }
    let wrong = |card: &&Words| {
        let latin = card.reading.chars().any(|c| c.is_ascii_alphabetic());
        // すし needs no reading, and JR may be read as JR.
        kanji(&card.word) && !kana(&card.reading)
            || kanji(&card.reading)
            || kana(&card.word) && latin && !kana(&card.reading)
    };
    let wrong = cards.iter().filter(wrong);
    wrong.map(|card| &*card.word).collect()
}

fn words(card: &Flashcard) -> Words {
    Words {
        word: card.word.clone(),
        reading: card.reading.clone(),
        meaning: card.meaning.clone(),
        example: card.example.clone(),
    }
}

fn card(words: Words) -> Flashcard {
    Flashcard {
        word: words.word,
        reading: words.reading,
        meaning: words.meaning,
        example: words.example,
    }
}

/// A plugin that's on says to save words as flashcards.
pub(crate) fn in_a_skill(plugins: &[plugins::Plugin]) -> bool {
    names_them(&plugins::for_conversation(plugins))
}
