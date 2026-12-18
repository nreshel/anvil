//! What the everyday assistant knows about you: one Markdown file,
//! `~/.anvil/memory.md`. It's read in every chat, and the assistant adds a
//! line to it when you tell it something worth keeping, once you say yes.
//! You can read and change all of it in Settings.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The most of the file the model reads, in characters. More is your own
/// writing: the model gets its start.
pub const MOST: usize = 4000;
/// The longest fact the model may add.
const FACT: usize = 200;

/// The file of what Anvil knows about you.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memory {
    path: PathBuf,
}

impl Memory {
    /// The one in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            path: home.join("memory.md"),
        }
    }

    /// The one in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All of it; empty if there's nothing yet.
    pub fn read(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_default()
    }

    /// What the model is shown: the start, if it's long, and nothing if
    /// there's nothing in it.
    pub fn for_model(&self) -> String {
        let text = self.read();
        let text = text.trim();
        match text.char_indices().nth(MOST) {
            Some((end, _)) => text[..end].to_string(),
            None => text.to_string(),
        }
    }

    /// Puts `text` in its place: what you wrote in Settings.
    pub fn write(&self, text: &str) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&self.path, text)
    }

    /// Adds `fact` as a line of its own. Says why not, for the model, when
    /// it's empty, too long, there already, looks like a secret, or there's
    /// no room. Returns the fact as it was added.
    pub fn add(&self, fact: &str) -> Result<String, String> {
        let fact = self.check(fact)?;
        let text = self.read();
        let mut new = text.trim_end().to_string();
        if !new.is_empty() {
            new.push('\n');
        }
        new.push_str(&format!("- {fact}\n"));
        self.write(&new)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        Ok(fact)
    }

    /// Whether `fact` can be added, before you're asked: the fact as it would
    /// be, or why not. Something already known, in other words too, isn't
    /// added again.
    pub fn check(&self, fact: &str) -> Result<String, String> {
        let fact = fact.split_whitespace().collect::<Vec<_>>().join(" ");
        let fact = fact.trim_start_matches(['-', '*', ' ']).to_string();
        if fact.is_empty() {
            return Err("The fact is empty: write it as one short sentence.".into());
        }
        if fact.chars().count() > FACT {
            return Err(format!(
                "That's too long to remember: keep it under {FACT} characters, one fact at a time."
            ));
        }
        if secret(&fact) {
            return Err(
                "That looks like a password or a number to keep safe. Anvil doesn't keep those."
                    .into(),
            );
        }
        let text = self.read();
        let same = |line: &str| {
            let line = line.trim().trim_start_matches(['-', '*', ' ']);
            !line.is_empty() && (line.eq_ignore_ascii_case(&fact) || alike(line, &fact))
        };
        if text.lines().any(same) {
            return Err(
                "That's remembered already: don't save it again. Answer the user's message.".into(),
            );
        }
        if text.chars().count() + fact.chars().count() + 3 > MOST {
            return Err(
                "There's no more room. Tell the user they can tidy what Anvil knows about them \
                 in Settings, under About you."
                    .into(),
            );
        }
        Ok(fact)
    }
}

/// Two facts that say the same in other words: "The user is anxious and
/// can't sleep" and "You're anxious, and can't sleep." Most of their words
/// are the same.
fn alike(a: &str, b: &str) -> bool {
    const SAY_NOTHING: &[&str] = &[
        "the", "user", "users", "user's", "you", "you're", "your", "they", "they're", "their",
        "and", "are", "is", "has", "have", "with", "that", "this", "for", "was", "who", "of",
    ];
    let words = |text: &str| -> BTreeSet<String> {
        text.to_lowercase()
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .filter(|word| word.chars().count() > 1 && !SAY_NOTHING.contains(word))
            .map(str::to_string)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    let (shared, all) = (a.intersection(&b).count(), a.union(&b).count());
    all > 0 && shared * 10 >= all * 7
}

/// A password, or a long number such as a card's or an account's.
fn secret(fact: &str) -> bool {
    let lower = fact.to_lowercase();
    let words = ["password", "passcode", "pin code", "cvv", "security code"];
    if words.iter().any(|word| lower.contains(word)) {
        return true;
    }
    // Digits in a row, spaces and dashes between them allowed: 4111 1111 1111.
    let mut run = 0;
    for c in fact.chars() {
        if c.is_ascii_digit() {
            run += 1;
            if run >= 9 {
                return true;
            }
        } else if !matches!(c, ' ' | '-') {
            run = 0;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_are_added_one_line_each() {
        let home = tempfile::tempdir().unwrap();
        let memory = Memory::at(home.path());
        assert_eq!(memory.for_model(), "");
        memory.write("# About me\nI live in Delft.").unwrap();
        assert_eq!(
            memory.add("  - Is   vegetarian. ").unwrap(),
            "Is vegetarian."
        );
        memory.add("Their sister is called Dana.").unwrap();
        assert_eq!(
            memory.read(),
            "# About me\nI live in Delft.\n- Is vegetarian.\n- Their sister is called Dana.\n"
        );
        // Not twice, not empty, not a secret.
        assert!(
            memory
                .add("is vegetarian.")
                .unwrap_err()
                .contains("already")
        );
        assert!(memory.add(" ").is_err());
        assert!(memory.add("Their password is hunter2").is_err());
        assert!(memory.add("Card 4111 1111 1111 1111").is_err());
        // A date or a phone's short number is fine.
        assert!(memory.add("Born on 1990-04-12.").is_ok());
        assert!(memory.add(&"long ".repeat(50)).is_err());
    }

    #[test]
    fn the_same_in_other_words_is_known_already() {
        let home = tempfile::tempdir().unwrap();
        let memory = Memory::at(home.path());
        memory
            .add("The user is anxious, overwhelmed, and struggling with sleep due to acid reflux.")
            .unwrap();
        let again = "You're anxious, overwhelmed, and struggling with sleep due to acid reflux.";
        assert!(memory.check(again).unwrap_err().contains("already"));
        // Something else about the same things is new.
        assert!(memory.check("Their sister is called Dana.").is_ok());
        assert!(memory.check("Sleeps better with the window open.").is_ok());
        assert_eq!(memory.read().lines().count(), 1);
    }

    #[test]
    fn the_model_reads_the_start_of_a_long_file_and_can_add_no_more() {
        let home = tempfile::tempdir().unwrap();
        let memory = Memory::at(home.path());
        memory.write(&"x".repeat(MOST + 10)).unwrap();
        assert_eq!(memory.for_model().len(), MOST);
        assert!(memory.add("Likes tea.").unwrap_err().contains("Settings"));
    }
}
