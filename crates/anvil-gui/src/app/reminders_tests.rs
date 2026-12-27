//! The reminders in the window, driven like in `ui_tests`.

use anvil_agent::Reminders;
use anvil_reminders::{Repeat, now, soon};
use eframe::egui::{self, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::App;
use super::ui_tests::{demo, frames, picture};

fn type_in(harness: &mut Harness<'_, App>, field: &str, text: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .click();
    frames(harness, 2);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .type_text(text);
    frames(harness, 3);
}

#[test]
fn reminders_are_added_changed_and_finished() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mine = Reminders::at(home.path());
    let mut harness = demo(project.path());
    // In the demo, and for developers without any, it isn't there.
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Reminders").is_none());
    harness.state_mut().prefs.developer = false;
    harness.state_mut().reminders.store = Some(mine.clone());
    frames(&mut harness, 3);
    harness
        .get_by_role_and_label(Role::Button, "Reminders")
        .click();
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Nothing to remember yet.").is_some());

    // What Anvil makes of it shows while you type.
    type_in(&mut harness, "New reminder", "Call the bank tomorrow at 10");
    let made = "Call the bank: tomorrow at 10:00";
    assert!(harness.query_by_label(made).is_some());
    picture(&mut harness, "reminders-1-adding");
    harness.key_press(egui::Key::Enter);
    frames(&mut harness, 3);
    type_in(&mut harness, "New reminder", "Buy oat milk");
    harness.get_by_label("Add").click();
    frames(&mut harness, 3);
    type_in(
        &mut harness,
        "New reminder",
        "take my pills every weekday at 8:30",
    );
    harness.key_press(egui::Key::Enter);
    frames(&mut harness, 3);
    let names = |mine: &Reminders| -> Vec<String> {
        let list = mine.open().unwrap();
        list.into_iter().map(|one| one.text).collect()
    };
    assert_eq!(names(&mine).len(), 3);

    // One whose time has come.
    let past = Some(soon(now(), -3));
    mine.add("Take the pizza out", past, Repeat::Never).unwrap();
    frames(&mut harness, 3);
    picture(&mut harness, "reminders-2-list");

    // Changed, but not to something that isn't a time.
    harness.get_by_label("Change Call the bank").click();
    frames(&mut harness, 3);
    type_in(&mut harness, "When", "whenever");
    harness.get_by_label("Save the change").click();
    frames(&mut harness, 3);
    assert!(harness.query_by_label_contains("isn't a time").is_some());
    picture(&mut harness, "reminders-3-changing");
    type_in(&mut harness, "When", "every month at 9:00");
    type_in(&mut harness, "What", "Call my bank");
    harness.get_by_label("Save the change").click();
    frames(&mut harness, 3);
    let bank = mine.open().unwrap();
    let bank = bank.iter().find(|one| one.text == "Call my bank").unwrap();
    assert_eq!(bank.repeat, Repeat::Monthly);

    harness.get_by_label("Finish Buy oat milk").click();
    frames(&mut harness, 3);
    assert!(!names(&mine).contains(&"Buy oat milk".to_string()));
    harness.get_by_label("Put back Buy oat milk").click();
    frames(&mut harness, 3);
    assert!(names(&mine).contains(&"Buy oat milk".to_string()));
    harness.get_by_label("Delete Buy oat milk").click();
    frames(&mut harness, 3);
    assert_eq!(mine.list().unwrap().len(), 3);
    harness.get_by_label("Close").click();
    frames(&mut harness, 3);

    // The one that's due is above the composer until you've done something.
    picture(&mut harness, "reminders-4-due");
    harness.get_by_label("Later").click();
    frames(&mut harness, 3);
    harness.get_by_label("In an hour").click();
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Done").is_none());
    assert!(names(&mine).contains(&"Take the pizza out".to_string()));
    let id = mine
        .open()
        .unwrap()
        .iter()
        .find(|one| one.text.starts_with("Take the"))
        .unwrap()
        .id;
    mine.later(id, soon(now(), -1)).unwrap();
    frames(&mut harness, 3);
    harness.get_by_label("Done").click();
    frames(&mut harness, 3);
    assert!(!names(&mine).contains(&"Take the pizza out".to_string()));
}

#[test]
fn esc_closes_the_reminders_and_nothing_behind_them() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut harness = demo(project.path());
    harness.state_mut().prefs.developer = false;
    harness.state_mut().reminders.store = Some(Reminders::at(home.path()));
    harness.state_mut().flashcards.open = true;
    harness.state_mut().reminders.open = true;
    frames(&mut harness, 3);
    harness.key_press(egui::Key::Escape);
    frames(&mut harness, 3);
    assert!(!harness.state().reminders.open);
    assert!(harness.state().flashcards.open);
    harness.key_press(egui::Key::Escape);
    frames(&mut harness, 3);
    assert!(!harness.state().flashcards.open);
}
