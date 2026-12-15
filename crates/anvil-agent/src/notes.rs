//! Your notes and lists, kept by Anvil: one Markdown file each, in
//! `~/.anvil/notes/`. A list is a note with lines like `- [ ] Milk`.
//!
//! The assistant reads them, adds to them and ticks items off. Only you
//! rewrite or delete them, on the Notes page; a deleted one goes to
//! `notes/.deleted/`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::reminders::Reminders;

/// The longest name a note may have.
const TITLE: usize = 80;
/// The most the assistant adds to a note at once, in characters.
const WRITE: usize = 4000;
/// The most of a note the model reads, in characters.
const READ: usize = 6000;
/// Notes named in the assistant's system prompt, at most.
const NAMED: usize = 15;

/// The folder of notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notes {
    /// Anvil's own folder, where the reminders are too.
    home: PathBuf,
    folder: PathBuf,
}

/// One note, or one list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub path: PathBuf,
    pub title: String,
    /// What's under the title.
    pub body: String,
}

/// An item of a list: `- [ ] Milk`. Whether it's done, and what it says.
pub fn item(line: &str) -> Option<(bool, &str)> {
    let rest = line.trim_start();
    let rest = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))?;
    if let Some(text) = rest.strip_prefix("[ ]") {
        return Some((false, text.trim()));
    }
    let text = rest
        .strip_prefix("[x]")
        .or_else(|| rest.strip_prefix("[X]"))?;
    Some((true, text.trim()))
}

/// `line`, an item of a list, done or not.
pub fn ticked(line: &str, done: bool) -> String {
    let Some((_, text)) = item(line) else {
        return line.to_string();
    };
    let indent = &line[..line.len() - line.trim_start().len()];
    let mark = if done { "x" } else { " " };
    format!("{indent}- [{mark}] {text}")
}

impl Note {
    /// The items still to do, and all of them.
    pub fn items(&self) -> (usize, usize) {
        let items: Vec<bool> = self
            .body
            .lines()
            .filter_map(item)
            .map(|(done, _)| done)
            .collect();
        (items.iter().filter(|done| !**done).count(), items.len())
    }

    /// The whole file.
    pub fn text(&self) -> String {
        let body = self.body.trim_end();
        if body.is_empty() {
            format!("# {}\n", self.title)
        } else {
            format!("# {}\n\n{body}\n", self.title)
        }
    }

    /// Its name, and how much is left to do if it's a list.
    fn named(&self) -> String {
        match self.items() {
            (_, 0) => self.title.clone(),
            (0, _) => format!("{} (all done)", self.title),
            (left, _) => format!("{} ({left} to do)", self.title),
        }
    }

    fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let (title, body) = match text.split_once('\n') {
            Some((first, rest)) if first.starts_with("# ") => (first[2..].trim().to_string(), rest),
            None if text.starts_with("# ") => (text[2..].trim().to_string(), ""),
            _ => (stem, text.as_str()),
        };
        Some(Self {
            path: path.to_path_buf(),
            title,
            body: body.trim_start_matches(['\n', '\r']).trim_end().to_string(),
        })
    }
}

impl Notes {
    /// The ones in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            folder: home.join("notes"),
        }
    }

    /// The reminders, kept next to the notes.
    pub fn reminders(&self) -> Reminders {
        Reminders::at(&self.home)
    }

    /// What the assistant does on its own, at set times.
    pub fn schedules(&self) -> crate::Schedules {
        crate::Schedules::at(&self.home)
    }

    /// The ones in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// All of them, by name.
    pub fn all(&self) -> Vec<Note> {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return Vec::new();
        };
        let mut notes: Vec<Note> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .filter_map(|path| Note::read(&path))
            .collect();
        notes.sort_by_key(|note| note.title.to_lowercase());
        notes
    }

    /// The one called `title`: the same name, or one that has it in its
    /// name if only one does ("grocery list" finds "Groceries" too).
    pub fn find(&self, title: &str) -> Option<Note> {
        let all = self.all();
        let wanted = title.trim().to_lowercase();
        if let Some(note) = all.iter().find(|note| note.title.to_lowercase() == wanted) {
            return Some(note.clone());
        }
        let slug = file_name(title);
        if let Some(note) = all.iter().find(|note| file_name(&note.title) == slug) {
            return Some(note.clone());
        }
        // "groceries" and "grocery" are both "grocer".
        let stem = |word: &str| {
            let word = match word.strip_suffix("ies") {
                Some(base) => base,
                None => word.strip_suffix(['y', 's']).unwrap_or(word),
            };
            word.to_string()
        };
        let words: Vec<String> = wanted
            .split_whitespace()
            .filter(|word| !matches!(*word, "list" | "the" | "my" | "note" | "notes"))
            .map(stem)
            .filter(|word| word.chars().count() >= 3)
            .collect();
        if words.is_empty() {
            return None;
        }
        let mut like = all.iter().filter(|note| {
            let name = note.title.to_lowercase();
            words.iter().all(|word| name.contains(word.as_str()))
        });
        match (like.next(), like.next()) {
            (Some(note), None) => Some(note.clone()),
            _ => None,
        }
    }

    /// A new, empty note called `title`.
    pub fn create(&self, title: &str) -> Result<Note, String> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            return Err("A note needs a name.".into());
        }
        if title.chars().count() > TITLE {
            return Err(format!(
                "That name is too long: keep it under {TITLE} characters."
            ));
        }
        if self.find_exact(&title).is_some() {
            return Err(format!("There's a note called {title} already."));
        }
        let base = file_name(&title);
        let mut path = self.folder.join(format!("{base}.md"));
        let mut n = 2;
        while path.exists() {
            path = self.folder.join(format!("{base}-{n}.md"));
            n += 1;
        }
        let note = Note {
            path,
            title,
            body: String::new(),
        };
        self.save(&note)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        Ok(note)
    }

    /// Writes `note` to its file.
    pub fn save(&self, note: &Note) -> io::Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        std::fs::write(&note.path, note.text())
    }

    /// Moves `note` to `.deleted/` in the notes' folder, where it can be
    /// found again.
    pub fn delete(&self, note: &Note) -> io::Result<()> {
        self.throw_away(&note.path)
    }

    /// Moves the note's file at `path` to `.deleted/`. One of the same name
    /// there is replaced.
    pub fn throw_away(&self, path: &Path) -> io::Result<()> {
        let bin = self.folder.join(".deleted");
        std::fs::create_dir_all(&bin)?;
        let name = path.file_name().unwrap_or_default();
        std::fs::rename(path, bin.join(name))
    }

    /// Each note's file, and what's in it: what a change changed is told
    /// by two of these.
    pub fn snapshot(&self) -> BTreeMap<PathBuf, String> {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return BTreeMap::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .filter_map(|path| Some((path.clone(), std::fs::read_to_string(&path).ok()?)))
            .collect()
    }

    /// What Anvil did on its own, kept next to the notes.
    pub fn activity(&self) -> crate::Activity {
        crate::Activity::at(&self.home)
    }

    /// The names of all of them, for the assistant's system prompt.
    pub fn summary(&self) -> String {
        let all = self.all();
        if all.is_empty() {
            return "none yet".into();
        }
        let mut names: Vec<String> = all.iter().take(NAMED).map(Note::named).collect();
        if all.len() > NAMED {
            names.push(format!("and {} more", all.len() - NAMED));
        }
        names.join(", ")
    }

    /// Adds `items` to the list called `list`, made if it isn't there. An
    /// item that's done already is to do again. What's done, for you, and
    /// for the model.
    pub fn add_to_list(&self, list: &str, items: &[String]) -> Result<(String, String), String> {
        let (mut note, made) = self.find_or_make(list)?;
        let mut lines: Vec<String> = note.body.lines().map(str::to_string).collect();
        let mut added = Vec::new();
        for new in items
            .iter()
            .map(|item| one_line(item))
            .filter(|item| !item.is_empty())
        {
            let same = lines.iter().position(|line| {
                item(line).is_some_and(|(_, text)| text.eq_ignore_ascii_case(&new))
            });
            match same {
                Some(index) => lines[index] = ticked(&lines[index], false),
                None => lines.push(format!("- [ ] {new}")),
            }
            added.push(new);
        }
        if added.is_empty() {
            return Err("items must not be empty".into());
        }
        note.body = lines.join("\n");
        self.save(&note)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        let started = if made { "Started the list" } else { "Added to" };
        let summary = format!("{started} {}: {}", note.title, added.join(", "));
        Ok((summary.clone(), format!("{summary}\n\n{}", shown(&note))))
    }

    /// Ticks `items` off the list called `list`.
    pub fn check_off(&self, list: &str, items: &[String]) -> Result<(String, String), String> {
        let Some(mut note) = self.find(list) else {
            return Err(self.missing(list));
        };
        let mut lines: Vec<String> = note.body.lines().map(str::to_string).collect();
        let (mut done, mut missing) = (Vec::new(), Vec::new());
        for wanted in items
            .iter()
            .map(|item| one_line(item))
            .filter(|item| !item.is_empty())
        {
            let lower = wanted.to_lowercase();
            let text = |line: &String| item(line).map(|(_, text)| text.to_lowercase());
            let index = lines
                .iter()
                .position(|line| text(line).is_some_and(|text| text == lower))
                .or_else(|| {
                    lines.iter().position(|line| {
                        text(line)
                            .is_some_and(|text| text.contains(&lower) || lower.contains(&text))
                    })
                });
            match index {
                Some(index) => {
                    lines[index] = ticked(&lines[index], true);
                    done.push(wanted);
                }
                None => missing.push(wanted),
            }
        }
        if done.is_empty() {
            return Err(format!(
                "None of those are on {}. It has:\n{}",
                note.title,
                shown(&note)
            ));
        }
        note.body = lines.join("\n");
        self.save(&note)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        let mut summary = format!("Ticked off on {}: {}", note.title, done.join(", "));
        if !missing.is_empty() {
            summary.push_str(&format!(". Not on it: {}", missing.join(", ")));
        }
        Ok((summary.clone(), format!("{summary}\n\n{}", shown(&note))))
    }

    /// Adds `text` to the end of the note called `title`, made if it isn't
    /// there.
    pub fn write(&self, title: &str, text: &str) -> Result<(String, String), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("text must not be empty".into());
        }
        if text.chars().count() > WRITE {
            return Err(format!(
                "That's too much at once: add at most {WRITE} characters, then the rest."
            ));
        }
        let (mut note, made) = self.find_or_make(title)?;
        let body = note.body.trim_end();
        note.body = if body.is_empty() {
            text.to_string()
        } else {
            format!("{body}\n\n{text}")
        };
        self.save(&note)
            .map_err(|error| format!("It couldn't be saved: {error}"))?;
        let summary = if made {
            format!("Started the note {}", note.title)
        } else {
            format!("Wrote in {}", note.title)
        };
        Ok((summary.clone(), summary))
    }

    /// The note called `title`, or with none, the names of all of them.
    pub fn read(&self, title: Option<&str>) -> Result<(String, String), String> {
        let Some(title) = title else {
            let all = self.all();
            let summary = format!("Looked at the names of {} notes", all.len());
            return Ok((
                summary,
                format!("The user's notes and lists: {}", self.summary()),
            ));
        };
        let note = self.find(title).ok_or_else(|| self.missing(title))?;
        Ok((format!("Read {}", note.title), shown(&note)))
    }

    fn find_exact(&self, title: &str) -> Option<Note> {
        let wanted = title.trim().to_lowercase();
        self.all()
            .into_iter()
            .find(|note| note.title.to_lowercase() == wanted)
    }

    /// The note called `title`, or a new one. True: it's new.
    fn find_or_make(&self, title: &str) -> Result<(Note, bool), String> {
        match self.find(title) {
            Some(note) => Ok((note, false)),
            None => Ok((self.create(title)?, true)),
        }
    }

    /// For the model: there's no such note, and which there are.
    fn missing(&self, title: &str) -> String {
        format!(
            "There's no note or list called {}. The user's notes and lists: {}",
            one_line(title),
            self.summary()
        )
    }
}

/// A note as the model reads it: its name, then its text, the start of it
/// if it's long.
fn shown(note: &Note) -> String {
    let body = note.body.trim();
    let body = match body.char_indices().nth(READ) {
        Some((end, _)) => format!("{}\n[It goes on.]", &body[..end]),
        None if body.is_empty() => "(empty)".to_string(),
        None => body.to_string(),
    };
    format!("{}:\n{body}", note.title)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A file name for a note called `title`: "Gift ideas!" is gift-ideas.
fn file_name(title: &str) -> String {
    let mut name = String::new();
    for c in title.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            name.push(c);
        } else if !name.ends_with('-') && !name.is_empty() {
            name.push('-');
        }
    }
    let name: String = name.trim_end_matches('-').chars().take(60).collect();
    if name.is_empty() { "note".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn a_list_is_made_added_to_and_ticked_off() {
        let home = tempfile::tempdir().unwrap();
        let notes = Notes::at(home.path());
        assert_eq!(notes.summary(), "none yet");
        let (summary, _) = notes
            .add_to_list("Groceries", &items(&["Milk", " eggs "]))
            .unwrap();
        assert_eq!(summary, "Started the list Groceries: Milk, eggs");
        let path = home.path().join("notes/groceries.md");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Groceries\n\n- [ ] Milk\n- [ ] eggs\n"
        );
        // Found by another way of saying it.
        let (summary, told) = notes
            .check_off("grocery list", &items(&["milk", "bread"]))
            .unwrap();
        assert_eq!(summary, "Ticked off on Groceries: milk. Not on it: bread");
        assert!(
            told.ends_with("Groceries:\n- [x] Milk\n- [ ] eggs"),
            "{told}"
        );
        assert_eq!(notes.summary(), "Groceries (1 to do)");
        // Milk again: to do again, not twice.
        notes.add_to_list("groceries", &items(&["milk"])).unwrap();
        let note = notes.find("Groceries").unwrap();
        assert_eq!(note.body, "- [ ] Milk\n- [ ] eggs");
        assert_eq!(note.items(), (2, 2));
        assert!(
            notes
                .check_off("Groceries", &items(&["bread"]))
                .unwrap_err()
                .contains("- [ ] eggs")
        );
        assert!(
            notes
                .check_off("Hardware", &items(&["nails"]))
                .unwrap_err()
                .contains("Groceries")
        );
    }

    #[test]
    fn notes_are_written_to_read_and_deleted_to_a_bin() {
        let home = tempfile::tempdir().unwrap();
        let notes = Notes::at(home.path());
        let (summary, _) = notes.write("Gift ideas!", "A scarf for Dana.").unwrap();
        assert_eq!(summary, "Started the note Gift ideas!");
        notes.write("gift ideas!", "Socks.").unwrap();
        let (_, told) = notes.read(Some("Gift ideas!")).unwrap();
        assert_eq!(told, "Gift ideas!:\nA scarf for Dana.\n\nSocks.");
        let (_, names) = notes.read(None).unwrap();
        assert_eq!(names, "The user's notes and lists: Gift ideas!");
        assert!(notes.create("Gift ideas!").is_err());
        // A file written by hand, with no title line, is named by its file.
        std::fs::write(notes.folder().join("todo.md"), "- [x] Call mum\n").unwrap();
        assert_eq!(
            notes.summary(),
            "Gift ideas! , todo (all done)".replace(" ,", ",")
        );
        let note = notes.find("Gift ideas").unwrap();
        notes.delete(&note).unwrap();
        assert!(notes.folder().join(".deleted/gift-ideas.md").exists());
        assert_eq!(notes.all().len(), 1);
    }

    #[test]
    fn items_are_read_and_ticked_in_any_common_form() {
        assert_eq!(item("- [ ] Milk"), Some((false, "Milk")));
        assert_eq!(item("  * [X] Eggs "), Some((true, "Eggs")));
        assert_eq!(item("- Milk"), None);
        assert_eq!(ticked("  - [ ] Milk", true), "  - [x] Milk");
        assert_eq!(ticked("text", true), "text");
    }
}
