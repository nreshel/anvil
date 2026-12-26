//! Your flashcards (anvil-cards): the decks, what's in them, and the cards to
//! do today. The model adds to them in a chat, once you say yes; when each
//! comes back is worked out in code. They're in `~/.anvil/flashcards.json`,
//! not in a plugin: removing the tutor that made a deck leaves the deck.

use anvil_agent::Decks;
use anvil_cards::{Card, CardsError, Date, Deck, Grade, Words, schedule};
use eframe::egui::{
    self, Align, Button, DragValue, Frame, Key, Label, Layout, Margin, Modifiers, RichText,
    ScrollArea, TextEdit, Ui, vec2,
};

use super::{App, dialogs};
use crate::theme;
use crate::view::column;
use crate::widgets::{self, Icon, Tone};

const WIDE: f32 = 680.0;

/// The buttons under a card, and the keys that do the same.
const GRADES: [(Grade, &str, Key); 4] = [
    (Grade::Again, "Again", Key::Num1),
    (Grade::Hard, "Hard", Key::Num2),
    (Grade::Good, "Good", Key::Num3),
    (Grade::Easy, "Easy", Key::Num4),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Place {
    #[default]
    Decks,
    Deck(String),
    Review(String),
}

enum Dialog {
    Edit {
        id: u32,
        words: Words,
        /// Why it couldn't be kept.
        problem: Option<String>,
    },
    Delete {
        id: u32,
        word: String,
    },
    Remove(String),
}

/// The Flashcards page.
pub(super) struct Page {
    pub open: bool,
    /// None: there's no home folder to keep them in.
    pub decks: Option<Decks>,
    /// Today, where you are. The tests have their own.
    clock: fn() -> Date,
    /// The day `list` and `cards` are of.
    day: Date,
    list: Vec<Deck>,
    at: Place,
    /// The deck's cards, or those left to do.
    cards: Vec<Card>,
    /// You see the back of the card.
    turned: bool,
    /// Why the file can't be read, if so. It's left as it is then.
    unreadable: Option<String>,
    /// Why the last thing didn't work.
    problem: Option<String>,
    dialog: Option<Dialog>,
}

impl Page {
    pub fn new(decks: Option<Decks>) -> Self {
        Self::on(decks, || jiff::ZonedDateTime::now().date())
    }

    fn on(decks: Option<Decks>, clock: fn() -> Date) -> Self {
        let mut page = Self {
            open: false,
            decks,
            clock,
            day: clock(),
            list: Vec::new(),
            at: Place::Decks,
            cards: Vec::new(),
            turned: false,
            unreadable: None,
            problem: None,
            dialog: None,
        };
        page.refresh();
        page
    }

    /// A question or a card you're correcting is in front.
    pub fn asking(&self) -> bool {
        self.dialog.is_some()
    }

    /// How many cards there are to do today, in all decks.
    pub fn today(&self) -> usize {
        self.list.iter().map(|deck| deck.today).sum()
    }

    /// Reads the file again: the model or another Anvil may have added cards.
    pub fn refresh(&mut self) {
        self.day = (self.clock)();
        let Some(decks) = &self.decks else {
            return;
        };
        match decks.decks(self.day) {
            Ok(list) => {
                self.list = list;
                self.unreadable = None;
            }
            Err(error) => {
                self.list.clear();
                self.unreadable = Some(error.to_string());
            }
        }
        if let Place::Deck(name) | Place::Review(name) = &self.at
            && !self.list.iter().any(|deck| deck.name == *name)
        {
            self.at = Place::Decks;
        }
        let shown = self.cards.first().map(|card| card.id);
        self.cards = match &self.at {
            Place::Decks => Vec::new(),
            Place::Deck(name) => decks.cards(name).unwrap_or_default(),
            Place::Review(name) => decks.to_do(name, self.day).unwrap_or_default(),
        };
        // The card you're looking at stays as it is.
        self.turned &= shown == self.cards.first().map(|card| card.id);
    }

    /// Reads them again when a new day begins, or you're back in the window.
    fn keep_up(&mut self, ctx: &egui::Context) {
        let back = ctx.input(|input| {
            let mut events = input.events.iter();
            events.any(|event| matches!(event, egui::Event::WindowFocused(true)))
        });
        if back || (self.clock)() != self.day {
            self.refresh();
        }
    }

    fn go(&mut self, place: Place) {
        self.at = place;
        self.turned = false;
        self.problem = None;
        self.refresh();
    }

    /// Esc: from a card to its deck, then to all decks, then to the chat.
    pub fn back(&mut self) {
        match std::mem::take(&mut self.at) {
            Place::Review(name) => self.go(Place::Deck(name)),
            Place::Deck(_) => self.go(Place::Decks),
            Place::Decks => self.open = false,
        }
    }

    /// Does something to the cards, and shows them as they are now.
    fn change<T>(&mut self, act: impl FnOnce(&Decks, Date) -> Result<T, CardsError>) {
        if let Some(decks) = &self.decks {
            let done = act(decks, (self.clock)());
            self.problem = done.err().map(|error| error.to_string());
        }
        self.refresh();
    }

    fn answer(&mut self, id: u32, grade: Grade) {
        self.change(|decks, today| decks.answer(id, grade, today));
        // Alone, a card you didn't know comes round again at once.
        self.turned = false;
    }
}

/// How long until a card is back after an answer.
fn wait(days: u32) -> String {
    match days {
        0 => "today".into(),
        1 => "1 day".into(),
        days => format!("{days} days"),
    }
}

/// When a card comes back, as its row says it.
fn when(card: &Card, today: Date) -> String {
    let Some(progress) = card.progress else {
        return "New".into();
    };
    match today.until(progress.due).map_or(0, |days| days.get_days()) {
        ..=0 => "Today".into(),
        1 => "Tomorrow".into(),
        days => format!("In {days} days"),
    }
}

fn count(cards: usize) -> String {
    match cards {
        1 => "1 card".into(),
        cards => format!("{cards} cards"),
    }
}

impl App {
    pub(super) fn show_flashcards(&mut self) {
        self.leave_pages();
        self.flashcards.open = true;
        self.flashcards.go(Place::Decks);
    }

    /// Before each frame: another day may have begun.
    pub(super) fn poll_flashcards(&mut self, ctx: &egui::Context) {
        self.flashcards.keep_up(ctx);
    }

    /// The row above Plugins, with how many there are to do today.
    pub(super) fn flashcard_link(&mut self, ui: &mut Ui) {
        let today = self.flashcards.today();
        let name = match today {
            0 => "Flashcards".to_string(),
            today => format!("Flashcards, {today} to do today"),
        };
        let (link, ()) = widgets::row(ui, self.flashcards.open, 30.0, &name, |ui| {
            let t = theme::of(ui);
            widgets::icon(ui, Icon::Cards, 15.0, t.text_2);
            ui.label("Flashcards");
            if today > 0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(today.to_string()).size(12.0).color(t.accent));
                });
            }
        });
        if link.clicked() {
            self.show_flashcards();
        }
    }

    pub(super) fn flashcard_page(&mut self, ui: &mut Ui) {
        ui.add_space(20.0);
        column(ui, WIDE, |ui| {
            let page = &mut self.flashcards;
            if let Some(problem) = &page.problem {
                if widgets::banner(ui, Tone::Bad, problem, true) {
                    page.problem = None;
                }
                ui.add_space(12.0);
            }
            match page.at.clone() {
                Place::Decks => page.all(ui),
                Place::Deck(name) => page.deck(ui, &name),
                Place::Review(name) => page.review(ui, &name, &mut self.prefs.card_readings),
            }
        });
    }

    pub(super) fn flashcard_dialog(&mut self, ctx: &egui::Context) {
        self.flashcards.ask(ctx);
    }
}

impl Page {
    fn all(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        ui.label(theme::semibold("Flashcards").size(26.0));
        ui.add_space(14.0);
        if self.decks.is_none() {
            let text = "Anvil couldn't find your home folder.";
            widgets::banner(ui, Tone::Bad, text, false);
        } else if let Some(unreadable) = &self.unreadable {
            widgets::banner(ui, Tone::Warning, unreadable, false);
        } else if self.list.is_empty() {
            widgets::card(&t).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::semibold("No flashcards yet").size(16.0));
                ui.add_space(4.0);
                let text = "Ask for some in a chat, like “Make 5 flashcards with Japanese food \
                            words”. You see them before they're saved.";
                ui.add(Label::new(RichText::new(text).color(t.text_2)).wrap());
            });
        }
        let mut chosen = None;
        ScrollArea::vertical().id_salt("decks").show(ui, |ui| {
            for deck in &self.list {
                Frame::new()
                    .outer_margin(Margin::symmetric(0, 2))
                    .show(ui, |ui| {
                        let (row, ()) = widgets::row(ui, false, 52.0, &deck.name, |ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                widgets::icon(ui, Icon::ChevronRight, 11.0, t.text_3);
                                let (text, color) = match deck.today {
                                    0 => ("Done for today".into(), t.text_3),
                                    today => (format!("{today} to do"), t.accent),
                                };
                                ui.label(RichText::new(text).size(13.0).color(color));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let name = theme::semibold(&deck.name).size(15.0);
                                    ui.add(Label::new(name).truncate());
                                    let mut about = count(deck.cards);
                                    if deck.unseen > 0 {
                                        about.push_str(&format!(", {} new", deck.unseen));
                                    }
                                    let about = RichText::new(about).size(13.0).color(t.text_3);
                                    ui.add(Label::new(about).truncate());
                                });
                            });
                        });
                        if row.clicked() {
                            chosen = Some(deck.name.clone());
                        }
                    });
            }
        });
        if let Some(name) = chosen {
            self.go(Place::Deck(name));
        }
    }

    fn deck(&mut self, ui: &mut Ui, name: &str) {
        let t = theme::of(ui);
        let Some(deck) = self.list.iter().find(|deck| deck.name == name).cloned() else {
            return;
        };
        let mut remove = false;
        ui.horizontal(|ui| {
            if ui.button("‹  All decks").clicked() {
                self.go(Place::Decks);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                remove = widgets::ghost_button(ui, "Delete this deck").clicked();
            });
        });
        ui.add_space(10.0);
        ui.add(Label::new(theme::semibold(name).size(24.0)).truncate());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if deck.today == 0 {
                ui.label(RichText::new("Done for today").color(t.text_2));
            } else if widgets::primary_button(ui, format!("Review {}", count(deck.today))).clicked()
            {
                self.go(Place::Review(name.into()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut new = deck.new_a_day;
                let field = ui
                    .add(DragValue::new(&mut new).range(0..=100))
                    .on_hover_text("Drag, or click to type");
                widgets::name_widget(&field, egui::Role::SpinButton, "New cards a day");
                if field.changed() {
                    self.change(|decks, _| decks.set_new_a_day(name, new));
                }
                ui.label(RichText::new("New cards a day").size(13.0).color(t.text_2));
            });
        });
        ui.add_space(14.0);
        widgets::section(ui, "Cards");
        ui.add_space(4.0);
        // Only the rows you see are laid out: a deck can have thousands.
        let mut chosen = None;
        ScrollArea::vertical()
            .id_salt(("cards", name))
            .auto_shrink([false, false])
            .show_rows(ui, 44.0, self.cards.len(), |ui, range| {
                for card in &self.cards[range] {
                    let words = &card.words;
                    let label = format!("{}: {}", words.word, words.meaning);
                    let (row, ()) = widgets::row(ui, false, 44.0, &label, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let when = when(card, self.day);
                            ui.label(RichText::new(when).size(12.5).color(t.text_3));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.label(RichText::new(&words.word).size(16.0));
                                let meaning = RichText::new(&words.meaning).color(t.text_2);
                                ui.add(Label::new(meaning).truncate());
                            });
                        });
                    });
                    if row.on_hover_text("Correct or delete this card").clicked() {
                        chosen = Some(Dialog::Edit {
                            id: card.id,
                            words: words.clone(),
                            problem: None,
                        });
                    }
                }
            });
        if remove {
            chosen = Some(Dialog::Remove(name.into()));
        }
        if chosen.is_some() {
            self.dialog = chosen;
        }
    }

    fn review(&mut self, ui: &mut Ui, name: &str, readings: &mut bool) {
        let t = theme::of(ui);
        let left = self.cards.len();
        ui.horizontal(|ui| {
            if ui
                .add(Button::new(format!("‹  {name}")).truncate())
                .clicked()
            {
                self.back();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if left > 0 {
                    widgets::switch(ui, readings, "Reading")
                        .on_hover_text("Shows how it's read before you turn the card");
                    ui.label(RichText::new("Reading").size(13.0).color(t.text_2));
                    ui.add_space(10.0);
                    let left = RichText::new(format!("{left} left"));
                    ui.label(left.size(13.0).color(t.text_3));
                }
            });
        });
        ui.add_space(12.0);
        let Some(card) = self.cards.first().cloned() else {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                widgets::icon(ui, Icon::Check, 28.0, t.good);
                ui.add_space(6.0);
                ui.label(theme::semibold("Done for today").size(20.0));
                let text = "The next cards come when it's time for them.";
                ui.label(RichText::new(text).color(t.text_2));
                ui.add_space(10.0);
                if ui.button("Back to the deck").clicked() {
                    self.back();
                }
            });
            return;
        };
        // The keys are for the card, unless you're in a field or a dialog.
        let mine = ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none());
        let pressed =
            |ui: &Ui, key| mine && ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        // Before it's drawn: the key that turns it can't also answer it.
        let turned = self.turned;
        let buttons = 64.0;
        let room = (ui.available_height() - buttons - 40.0).max(120.0);
        let face = widgets::card(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt(("card", card.id))
                .max_height(room.min(380.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    face(ui, &card.words, turned, *readings);
                });
        });
        ui.add_space(12.0);
        if !turned {
            let show = ui
                .vertical_centered(|ui| {
                    let show = widgets::primary_button(ui, "Show the answer");
                    show.on_hover_text("Space").clicked()
                })
                .inner;
            let tapped = face.response.interact(egui::Sense::click()).clicked();
            if show || tapped || pressed(ui, Key::Space) || pressed(ui, Key::Enter) {
                self.turned = true;
            }
            return;
        }
        let mut chosen = None;
        ui.columns(GRADES.len(), |columns| {
            for (index, (ui, (grade, title, key))) in columns.iter_mut().zip(GRADES).enumerate() {
                let days = schedule::after(card.progress, grade, self.day).days;
                let button = ui.vertical_centered_justified(|ui| {
                    let button = Button::new(theme::semibold(title).size(14.0));
                    let button = ui.add(button.min_size(vec2(0.0, 36.0)));
                    ui.label(RichText::new(wait(days)).size(12.0).color(t.text_3));
                    button
                });
                let button = button.inner.on_hover_text(format!("Key {}", index + 1));
                let comes = format!("{title}, comes back: {}", wait(days));
                widgets::name_widget(&button, egui::Role::Button, &comes);
                if button.clicked() || pressed(ui, key) {
                    chosen = Some(grade);
                }
            }
        });
        if let Some(grade) = chosen {
            self.answer(card.id, grade);
        }
    }

    /// The open question, or the card you're correcting.
    fn ask(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let answer = match &mut dialog {
            Dialog::Edit { id, words, problem } => {
                let (done, delete) = edit(ctx, words, problem.as_deref());
                if delete {
                    let word = words.word.clone();
                    self.dialog = Some(Dialog::Delete { id: *id, word });
                    return;
                }
                if done == Some(dialogs::Answer::Yes)
                    && let Some(decks) = &self.decks
                    && let Err(error) = decks.edit(*id, words.clone())
                {
                    // What you typed stays.
                    *problem = Some(error.to_string());
                    None
                } else {
                    done
                }
            }
            Dialog::Delete { word, .. } => dialogs::confirm(
                ctx,
                &format!("Delete the card {word}?"),
                "How far you are with it goes too.",
                "Delete card",
                None,
                true,
            ),
            Dialog::Remove(name) => {
                let deck = self.list.iter().find(|deck| deck.name == *name);
                let cards = deck.map_or(0, |deck| deck.cards);
                dialogs::confirm(
                    ctx,
                    &format!("Delete {name}?"),
                    "Its cards and how far you are with them go for good.",
                    &format!("Delete {}", count(cards)),
                    None,
                    true,
                )
            }
        };
        match (answer, dialog) {
            (None, dialog) => self.dialog = Some(dialog),
            (Some(dialogs::Answer::Yes), Dialog::Delete { id, .. }) => {
                self.change(|decks, _| decks.delete(id));
            }
            (Some(dialogs::Answer::Yes), Dialog::Remove(name)) => {
                self.change(|decks, _| decks.remove_deck(&name));
            }
            (Some(dialogs::Answer::Yes), Dialog::Edit { .. }) => self.refresh(),
            _ => {}
        }
    }
}

/// What's on a card: the word, and once it's turned what it means.
fn face(ui: &mut Ui, words: &Words, turned: bool, readings: bool) {
    let t = theme::of(ui);
    ui.vertical_centered(|ui| {
        ui.add_space(28.0);
        if !words.reading.is_empty() && words.reading != words.word {
            // Its place is kept, so the word doesn't move.
            let reading = RichText::new(&words.reading).size(19.0).color(t.text_2);
            ui.add_visible(turned || readings, Label::new(reading).wrap());
        }
        ui.add(Label::new(theme::semibold(&words.word).size(38.0)).wrap());
        if turned {
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(12.0);
            ui.add(Label::new(RichText::new(&words.meaning).size(19.0)).wrap());
            if !words.example.is_empty() {
                ui.add_space(6.0);
                let example = RichText::new(&words.example).size(16.0).color(t.text_2);
                ui.add(Label::new(example).wrap());
            }
        }
        ui.add_space(28.0);
    });
}

/// Correcting a card: your answer, and whether to delete it instead.
fn edit(
    ctx: &egui::Context,
    words: &mut Words,
    problem: Option<&str>,
) -> (Option<dialogs::Answer>, bool) {
    let (mut answer, mut delete) = (None, false);
    let modal = dialogs::modal(ctx, "edit flashcard", None).show(ctx, |ui| {
        let t = theme::of(ui);
        Frame::new().inner_margin(24).show(ui, |ui| {
            ui.set_width(420.0);
            ui.label(theme::semibold("Correct the card").size(18.0));
            let text = "How far you are with it stays.";
            ui.label(RichText::new(text).size(13.0).color(t.text_2));
            for (name, text) in [
                ("Word", &mut words.word),
                ("Reading", &mut words.reading),
                ("Meaning", &mut words.meaning),
                ("Example", &mut words.example),
            ] {
                ui.add_space(10.0);
                let label = ui.label(RichText::new(name).size(13.0).color(t.text_2));
                let field = TextEdit::singleline(text).margin(Margin::symmetric(10, 6));
                let field = ui.add(field.desired_width(f32::INFINITY));
                let field = field.labelled_by(label.id);
                // Enter saves.
                if field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                    answer = Some(dialogs::Answer::Yes);
                }
            }
            if let Some(problem) = problem {
                ui.add_space(10.0);
                widgets::banner(ui, Tone::Bad, problem, false);
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                delete = widgets::ghost_button(ui, "Delete card…").clicked();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, "Save").clicked() {
                        answer = Some(dialogs::Answer::Yes);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(dialogs::Answer::Cancel);
                    }
                });
            });
        });
    });
    if answer.is_none() && modal.should_close() {
        answer = Some(dialogs::Answer::Cancel);
    }
    (answer, delete)
}

#[cfg(test)]
mod tests;
