//! What Anvil did on its own, without asking: what it changed in your notes
//! and lists, the reminders it set, the scheduled tasks it started, and the
//! tools you said it may always use. Kept in `~/.anvil/activity.json`, the
//! newest last, with what it takes to undo each change.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Notes, Reminders, seconds_now};

/// The most kept: older ones go.
const KEPT: usize = 500;

/// The file of what Anvil did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    home: PathBuf,
}

/// One thing Anvil did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: u64,
    /// When, in seconds since 1970.
    pub at: i64,
    /// What, in a line: "Added to Groceries: milk, eggs".
    pub what: String,
    /// The message it was doing it for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// How to take it back. None: it can't be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Undo>,
    /// Taken back.
    #[serde(default)]
    pub undone: bool,
}

/// How to take a change back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Undo {
    /// Notes' files as they were before, and as Anvil left them.
    Notes(Vec<Before>),
    /// The reminder with this id: deleting it.
    Reminder(u64),
}

/// A note's file before a change, and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    pub path: PathBuf,
    /// None: Anvil made it.
    pub before: Option<String>,
    pub after: String,
}

impl Activity {
    /// The one in `home`, Anvil's own folder.
    pub fn at(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
        }
    }

    fn path(&self) -> PathBuf {
        self.home.join("activity.json")
    }

    /// All of it, the newest last.
    pub fn all(&self) -> Vec<Done> {
        std::fs::read_to_string(self.path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Notes `what` Anvil did just now, while doing `asked`.
    pub fn add(&self, what: &str, asked: Option<&str>, undo: Option<Undo>) -> io::Result<()> {
        let mut all = self.all();
        let id = all.iter().map(|done| done.id).max().unwrap_or(0) + 1;
        all.push(Done {
            id,
            at: seconds_now(),
            what: what.to_string(),
            asked: asked.map(str::to_string),
            undo,
            undone: false,
        });
        let over = all.len().saturating_sub(KEPT);
        all.drain(..over);
        self.save(&all)
    }

    /// Whether `done` can be taken back now, and if not, why.
    pub fn can_undo(&self, done: &Done) -> Result<(), String> {
        if done.undone {
            return Err("It's undone already.".into());
        }
        match &done.undo {
            None => Err("This can't be undone.".into()),
            Some(Undo::Notes(files)) => {
                for file in files {
                    let now = std::fs::read_to_string(&file.path).ok();
                    if now.as_deref() != Some(file.after.as_str()) {
                        return Err(format!("{} changed since.", title(&file.after)));
                    }
                }
                Ok(())
            }
            Some(Undo::Reminder(id)) => {
                let reminders = Reminders::at(&self.home).all();
                match reminders.iter().find(|reminder| reminder.id == *id) {
                    Some(reminder) if !reminder.done => Ok(()),
                    _ => Err("That reminder is done or deleted already.".into()),
                }
            }
        }
    }

    /// Takes back what Anvil did with `id`: what's done, in a line.
    pub fn undo(&self, id: u64) -> Result<String, String> {
        let mut all = self.all();
        let Some(done) = all.iter_mut().find(|done| done.id == id) else {
            return Err("It's not in the list anymore.".into());
        };
        self.can_undo(done)?;
        let failed = |error: io::Error| format!("Anvil couldn't undo it: {error}");
        match &done.undo {
            Some(Undo::Notes(files)) => {
                let notes = Notes::at(&self.home);
                for file in files {
                    match &file.before {
                        Some(before) => std::fs::write(&file.path, before).map_err(failed)?,
                        None => notes.throw_away(&file.path).map_err(failed)?,
                    }
                }
            }
            Some(Undo::Reminder(id)) => {
                Reminders::at(&self.home).delete(*id).map_err(failed)?;
            }
            None => {}
        }
        done.undone = true;
        let undone = format!("Undone: {}", done.what);
        self.save(&all).map_err(failed)?;
        Ok(undone)
    }

    fn save(&self, all: &[Done]) -> io::Result<()> {
        std::fs::create_dir_all(&self.home)?;
        let text = serde_json::to_string_pretty(all).map_err(io::Error::other)?;
        std::fs::write(self.path(), text + "\n")
    }
}

/// What changed in the notes' files between `before` and `after`.
pub fn changed(
    before: &BTreeMap<PathBuf, String>,
    after: &BTreeMap<PathBuf, String>,
) -> Vec<Before> {
    after
        .iter()
        .filter(|(path, text)| before.get(*path) != Some(*text))
        .map(|(path, text)| Before {
            path: path.clone(),
            before: before.get(path).cloned(),
            after: text.clone(),
        })
        .collect()
}

/// A note's title, from its file.
fn title(text: &str) -> &str {
    let first = text.lines().next().unwrap_or_default();
    first.strip_prefix("# ").unwrap_or("That note").trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_string()).collect()
    }

    /// Changes `notes` as the assistant does, and notes what changed.
    fn change(
        activity: &Activity,
        notes: &Notes,
        act: impl FnOnce(&Notes) -> Result<(String, String), String>,
    ) {
        let before = notes.snapshot();
        let (summary, _) = act(notes).unwrap();
        let undo = Undo::Notes(changed(&before, &notes.snapshot()));
        activity
            .add(&summary, Some("Shopping"), Some(undo))
            .unwrap();
    }

    #[test]
    fn changes_to_notes_are_undone_newest_first() {
        let home = tempfile::tempdir().unwrap();
        let (notes, activity) = (Notes::at(home.path()), Activity::at(home.path()));
        change(&activity, &notes, |notes| {
            notes.add_to_list("Groceries", &items(&["Milk"]))
        });
        change(&activity, &notes, |notes| {
            notes.add_to_list("Groceries", &items(&["Eggs"]))
        });
        change(&activity, &notes, |notes| {
            notes.check_off("Groceries", &items(&["milk"]))
        });
        let all = activity.all();
        let what: Vec<&str> = all.iter().map(|done| done.what.as_str()).collect();
        assert_eq!(
            what,
            [
                "Started the list Groceries: Milk",
                "Added to Groceries: Eggs",
                "Ticked off on Groceries: milk"
            ]
        );
        assert_eq!(all[0].asked.as_deref(), Some("Shopping"));

        // An older one waits for the newer ones.
        let error = activity.can_undo(&all[1]).unwrap_err();
        assert_eq!(error, "Groceries changed since.");
        assert_eq!(
            activity.undo(3).unwrap(),
            "Undone: Ticked off on Groceries: milk"
        );
        assert_eq!(notes.find("Groceries").unwrap().items(), (2, 2));
        activity.undo(2).unwrap();
        assert_eq!(notes.find("Groceries").unwrap().body, "- [ ] Milk");
        // Made by Anvil: undone, it goes to the bin.
        activity.undo(1).unwrap();
        assert!(notes.find("Groceries").is_none());
        assert!(notes.folder().join(".deleted/groceries.md").exists());
        assert!(activity.all().iter().all(|done| done.undone));
        assert_eq!(activity.undo(1).unwrap_err(), "It's undone already.");
    }

    #[test]
    fn a_reminder_is_undone_and_what_cant_be_is_said() {
        let home = tempfile::tempdir().unwrap();
        let activity = Activity::at(home.path());
        let reminders = Reminders::at(home.path());
        let reminder = reminders.add("Call mum", seconds_now() + 600).unwrap();
        activity
            .add(
                "Reminder set: Call mum",
                None,
                Some(Undo::Reminder(reminder.id)),
            )
            .unwrap();
        activity
            .add("Started Plan my week, as scheduled", None, None)
            .unwrap();
        let all = activity.all();
        assert_eq!(
            activity.can_undo(&all[1]).unwrap_err(),
            "This can't be undone."
        );
        activity.undo(all[0].id).unwrap();
        assert!(reminders.all().is_empty());
        // Gone some other way: nothing to undo.
        let reminder = reminders.add("Bins", seconds_now() + 600).unwrap();
        activity
            .add(
                "Reminder set: Bins",
                None,
                Some(Undo::Reminder(reminder.id)),
            )
            .unwrap();
        reminders.done(reminder.id).unwrap();
        let last = activity.all().pop().unwrap();
        let error = activity.can_undo(&last).unwrap_err();
        assert_eq!(error, "That reminder is done or deleted already.");
    }

    #[test]
    fn only_the_newest_are_kept() {
        let home = tempfile::tempdir().unwrap();
        let activity = Activity::at(home.path());
        for n in 0..KEPT + 3 {
            activity.add(&format!("Thing {n}"), None, None).unwrap();
        }
        let all = activity.all();
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0].what, "Thing 3");
    }
}
