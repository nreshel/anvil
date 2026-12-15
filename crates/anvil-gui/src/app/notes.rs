//! The Notes page: your notes and lists, which the everyday assistant keeps
//! with you. Items tick off here; any note can be changed, and deleted. Only
//! without Developer mode, like the assistant.

use std::path::PathBuf;

use anvil_agent::{Note, Notes, item, ticked};
use eframe::egui::{
    self, Align, Button, Key, Label, Layout, Margin, RichText, ScrollArea, TextEdit, Ui,
};

use super::App;
use crate::theme;
use crate::widgets::{self, Icon};

/// What the page shows, and what you're doing on it.
#[derive(Default)]
pub(super) struct NotesPage {
    pub open: bool,
    /// The notes, read when the page opens and after each change.
    shown: Vec<Note>,
    /// The note you're changing, and its text so far.
    editing: Option<(PathBuf, String)>,
    /// The note you asked to delete, waiting for a yes.
    deleting: Option<PathBuf>,
    /// The name of a new note, as you type it.
    new: Option<String>,
}

/// What you did to a note.
enum Change {
    Tick { line: usize, done: bool },
    Edit,
    Typed(String),
    Stop,
    AskDelete,
    Delete,
    KeepIt,
}

impl App {
    /// Opens the Notes page, with the notes as they are now.
    pub(super) fn show_notes(&mut self) {
        self.plugins.open = false;
        self.activity_page.open = false;
        self.notes_page.open = true;
        self.notes_page.editing = None;
        self.notes_page.deleting = None;
        self.reload_notes();
    }

    pub(super) fn reload_notes(&mut self) {
        self.notes_page.shown = self.notes.as_ref().map(Notes::all).unwrap_or_default();
    }

    /// The link to it, in the sidebar's foot.
    pub(super) fn notes_link(&mut self, ui: &mut Ui) {
        let open = self.notes_page.open && !self.activity_page.open;
        let (link, ()) = widgets::row(ui, open, 30.0, "Notes", |ui| {
            let t = theme::of(ui);
            widgets::icon(ui, Icon::File, 15.0, t.text_2);
            ui.label("Notes");
        });
        if link.clicked() {
            self.show_notes();
        }
    }

    pub(super) fn notes_page(&mut self, ui: &mut Ui) {
        if self.activity_page.open {
            self.activity_page(ui);
            return;
        }
        let t = theme::of(ui);
        let Some(notes) = self.notes.clone() else {
            ui.label("Anvil can't find your home folder, so it has nowhere to keep notes.");
            return;
        };
        ScrollArea::vertical().id_salt("notes page").show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(24, 20))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(theme::semibold("Notes, lists and reminders").size(20.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let new = (widgets::atom(Icon::Plus, 14.0), "New note");
                            if self.notes_page.new.is_none() && ui.button(new).clicked() {
                                self.notes_page.new = Some(String::new());
                            }
                        });
                    });
                    let text = "Anvil adds to these, ticks items off, and sets reminders and \
                                scheduled tasks when you ask in a chat. Only you change or delete \
                                them.";
                    ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
                    ui.add_space(14.0);
                    self.reminder_list(ui);
                    self.schedule_list(ui);
                    ui.label(theme::semibold("Notes").size(15.0));
                    ui.add_space(4.0);
                    self.new_note(ui, &notes);
                    if self.notes_page.shown.is_empty() && self.notes_page.new.is_none() {
                        let text = "Nothing yet. Ask in a chat, like \"Add milk to my \
                                    groceries\", or make one here.";
                        ui.label(RichText::new(text).size(13.5).color(t.text_3));
                    }
                    for index in 0..self.notes_page.shown.len() {
                        let note = self.notes_page.shown[index].clone();
                        if let Some(change) = self.note_card(ui, &note) {
                            self.change(&notes, note, change);
                        }
                        ui.add_space(10.0);
                    }
                });
        });
    }

    /// The name of a new note, and the buttons to make it or not.
    fn new_note(&mut self, ui: &mut Ui, notes: &Notes) {
        let Some(name) = &mut self.notes_page.new else {
            return;
        };
        let (mut create, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            let field = ui.add(
                TextEdit::singleline(name)
                    .hint_text("Its name, like Groceries")
                    .margin(Margin::symmetric(9, 6))
                    .desired_width(260.0),
            );
            widgets::name_widget(&field, egui::Role::TextInput, "New note's name");
            if field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                create = true;
            }
            let named = !name.trim().is_empty();
            create |= ui.add_enabled(named, Button::new("Create")).clicked();
            cancel = widgets::ghost_button(ui, "Cancel").clicked();
        });
        ui.add_space(14.0);
        if cancel {
            self.notes_page.new = None;
        } else if create {
            let name = self.notes_page.new.take().unwrap_or_default();
            match notes.create(&name) {
                Ok(note) => {
                    self.reload_notes();
                    self.notes_page.editing = Some((note.path, String::new()));
                }
                Err(why) => {
                    self.notes_page.new = Some(name);
                    self.error = Some(why);
                }
            }
        }
    }

    /// One note: its name, its items to tick and its text, or the text as
    /// you change it.
    fn note_card(&mut self, ui: &mut Ui, note: &Note) -> Option<Change> {
        let t = theme::of(ui);
        let page = &mut self.notes_page;
        let mut change = None;
        widgets::card(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(Label::new(theme::semibold(&note.title).size(15.0)).truncate());
                if let (left, all) = note.items()
                    && all > 0
                {
                    let text = if left == 0 {
                        "all done".to_string()
                    } else {
                        format!("{left} of {all} to do")
                    };
                    ui.label(RichText::new(text).size(12.0).color(t.text_3));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let delete = format!("Delete {}", note.title);
                    if widgets::icon_button(ui, Icon::Trash, &delete).clicked() {
                        change = Some(Change::AskDelete);
                    }
                    let editing = page.editing.as_ref().is_some_and(|(p, _)| *p == note.path);
                    if !editing
                        && widgets::icon_button(ui, Icon::Pencil, &format!("Change {}", note.title))
                            .clicked()
                    {
                        change = Some(Change::Edit);
                    }
                });
            });
            if page.deleting.as_ref() == Some(&note.path) {
                ui.add_space(6.0);
                let text = format!(
                    "Delete {}? It goes to the .deleted folder with your notes.",
                    note.title
                );
                ui.label(RichText::new(text).size(13.0).color(t.text_2));
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, "Delete").clicked() {
                        change = Some(Change::Delete);
                    }
                    if widgets::ghost_button(ui, "Cancel").clicked() {
                        change = Some(Change::KeepIt);
                    }
                });
            }
            ui.add_space(6.0);
            match &mut page.editing {
                Some((path, draft)) if *path == note.path => {
                    let field = ui.add(
                        TextEdit::multiline(draft)
                            .hint_text(
                                "Write here. A line like \"- [ ] Milk\" is an item to tick off.",
                            )
                            .desired_rows(6)
                            .desired_width(ui.available_width())
                            .margin(Margin::symmetric(9, 6)),
                    );
                    widgets::name_widget(
                        &field,
                        egui::Role::MultilineTextInput,
                        &format!("Text of {}", note.title),
                    );
                    if field.changed() {
                        change = Some(Change::Typed(draft.clone()));
                    }
                    ui.add_space(6.0);
                    if ui.button("Done").clicked() {
                        change = Some(Change::Stop);
                    }
                }
                _ => {
                    if let Some(ticked) = body(ui, note) {
                        change = Some(ticked);
                    }
                }
            }
        });
        change
    }

    fn change(&mut self, notes: &Notes, mut note: Note, change: Change) {
        let page = &mut self.notes_page;
        let saved = match change {
            Change::Tick { line, done } => {
                let mut lines: Vec<String> = note.body.lines().map(str::to_string).collect();
                if let Some(text) = lines.get_mut(line) {
                    *text = ticked(text, done);
                }
                note.body = lines.join("\n");
                notes.save(&note)
            }
            Change::Edit => {
                page.editing = Some((note.path.clone(), note.body.clone()));
                return;
            }
            Change::Typed(text) => {
                note.body = text;
                notes.save(&note)
            }
            Change::Stop => {
                page.editing = None;
                Ok(())
            }
            Change::AskDelete => {
                page.deleting = Some(note.path.clone());
                return;
            }
            Change::KeepIt => {
                page.deleting = None;
                return;
            }
            Change::Delete => {
                page.deleting = None;
                if page
                    .editing
                    .as_ref()
                    .is_some_and(|(path, _)| *path == note.path)
                {
                    page.editing = None;
                }
                notes.delete(&note)
            }
        };
        if let Err(error) = saved {
            self.error = Some(format!("Anvil couldn't change {}: {error}", note.title));
        }
        self.reload_notes();
    }
}

/// A note's text, with its items as boxes to tick. What you ticked, if you
/// did.
fn body(ui: &mut Ui, note: &Note) -> Option<Change> {
    let t = theme::of(ui);
    if note.body.trim().is_empty() {
        let text = RichText::new("Empty.").size(13.0).color(t.text_3);
        ui.label(text);
        return None;
    }
    let mut change = None;
    for (line, text) in note.body.lines().enumerate() {
        if let Some((done, said)) = item(text) {
            let mut on = done;
            let label = if done {
                RichText::new(said).strikethrough().color(t.text_3)
            } else {
                RichText::new(said)
            };
            if ui.checkbox(&mut on, label).changed() {
                change = Some(Change::Tick { line, done: on });
            }
        } else if text.trim().is_empty() {
            ui.add_space(4.0);
        } else if let Some(heading) = text.trim_start().strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            ui.label(theme::semibold(heading).size(14.0));
        } else {
            ui.add(Label::new(RichText::new(text).size(13.5)).wrap());
        }
    }
    change
}
