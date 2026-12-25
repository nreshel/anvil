//! Your reminders: the list, the card when one's time has come, and what
//! tells you when you aren't looking.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anvil_reminders::{DateTime, Reminder, Reminders, RemindersError, now, soon, split_off};
use eframe::egui::{
    self, Align, Frame, Key, Label, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui,
    UserAttentionType, ViewportCommand, vec2,
};

use super::App;
use super::dialogs::modal;
use crate::theme;
use crate::widgets::{self, Icon};

/// How often Anvil looks whether one's time has come.
const EVERY: Duration = Duration::from_secs(10);
/// How many finished ones the list shows.
const FINISHED: usize = 20;

#[derive(Default)]
pub(super) struct Board {
    /// None in the demo, and without a home folder.
    pub(super) store: Option<Reminders>,
    pub(super) open: bool,
    /// The line for a new one.
    adding: String,
    /// The one you're changing: what, and when.
    changing: Option<(u32, String, String)>,
    /// Why the last thing you asked for couldn't be done.
    error: Option<String>,
    /// The thread that tells you ends when this is dropped.
    _watching: Option<mpsc::Sender<()>>,
}

/// What you did in the list or on the card.
enum Did {
    Finish(u32),
    Later(u32, DateTime),
    Reopen(u32),
    Delete(u32),
    Change(Reminder),
}

impl Board {
    pub(super) fn new(store: Option<Reminders>, ctx: &egui::Context) -> Self {
        let watching = store.clone().map(|store| {
            let ctx = ctx.clone();
            watch(store, EVERY, move |told| {
                ctx.request_repaint();
                let attention = UserAttentionType::Informational;
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(attention));
                let (title, text) = words(told, now());
                if let Err(error) = crate::notify::show(&title, &text) {
                    tracing::warn!(error, "no notification for a reminder");
                }
            })
        });
        Self {
            store,
            _watching: watching,
            ..Self::default()
        }
    }

    /// All of them, or what's wrong with the file.
    fn list(&self) -> Result<Vec<Reminder>, String> {
        let list = self.store.as_ref().map(Reminders::list);
        list.unwrap_or_else(|| Ok(Vec::new()))
            .map_err(|error| error.to_string())
    }

    fn act(&mut self, did: Did) {
        let Some(store) = &self.store else { return };
        let done: Result<(), RemindersError> = match did {
            Did::Finish(id) => store.finish(id, now()).map(drop),
            Did::Later(id, until) => store.later(id, until).map(drop),
            Did::Reopen(id) => store.reopen(id).map(drop),
            Did::Delete(id) => store.delete(id),
            Did::Change(one) => {
                self.changing = Some((one.id, one.text.clone(), one.when(now())));
                Ok(())
            }
        };
        self.error = done.err().map(|error| error.to_string());
    }

    fn add(&mut self) {
        let Some(store) = &self.store else { return };
        let (text, when) = split_off(&self.adding, now());
        let (due, repeat) = when.map_or((None, Default::default()), |(at, how)| (Some(at), how));
        match store.add(&text, due, repeat) {
            Ok(_) => {
                self.adding.clear();
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// Keeps the change, or says why it can't.
    fn keep_change(&mut self) {
        let (Some(store), Some((id, text, when))) = (&self.store, &self.changing) else {
            return;
        };
        let now = now();
        let kept = || -> Result<(), String> {
            let old = store.list().map_err(|error| error.to_string())?;
            let old = old.iter().find(|one| one.id == *id);
            // Read before anything changes.
            let moved = match when.trim() {
                same if old.is_some_and(|old| old.when(now) == same) => None,
                "" => Some((None, Default::default())),
                new => {
                    let (at, repeat) = anvil_reminders::parse(new, now)?;
                    Some((Some(at), repeat))
                }
            };
            store.rename(*id, text).map_err(|error| error.to_string())?;
            if let Some((due, repeat)) = moved {
                store
                    .move_to(*id, due, repeat)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        };
        match kept() {
            Ok(()) => (self.changing, self.error) = (None, None),
            Err(error) => self.error = Some(error),
        }
    }
}

/// Calls `tell` with those whose time has come, until the sender is dropped.
/// It works with the window out of sight too.
fn watch(
    store: Reminders,
    every: Duration,
    tell: impl Fn(&[Reminder]) + Send + 'static,
) -> mpsc::Sender<()> {
    let (keep, kept) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            match store.tell(now()) {
                Ok(told) if told.is_empty() => {}
                Ok(told) => tell(&told),
                Err(error) => tracing::warn!(%error, "couldn't read the reminders"),
            }
            if kept.recv_timeout(every) != Err(RecvTimeoutError::Timeout) {
                return;
            }
        }
    });
    keep
}

/// A notification's title and text. One for all of them: after a week away
/// there may be many.
fn words(told: &[Reminder], now: DateTime) -> (String, String) {
    match told {
        [one] => (one.text.clone(), one.when(now)),
        all => {
            let names: Vec<&str> = all.iter().take(4).map(|one| one.text.as_str()).collect();
            let more = if all.len() > 4 { ", …" } else { "" };
            let title = format!("{} reminders", all.len());
            (title, format!("{}{more}", names.join(", ")))
        }
    }
}

/// "in 10 minutes" and the like, for "Later".
fn later(now: DateTime) -> [(&'static str, DateTime); 3] {
    let tomorrow = now.date().tomorrow().unwrap_or(now.date());
    [
        ("In 10 minutes", soon(now, 10)),
        ("In an hour", soon(now, 60)),
        ("Tomorrow at 9:00", tomorrow.at(9, 0, 0, 0)),
    ]
}

impl App {
    /// The way to the list, in the sidebar.
    pub(super) fn reminders_link(&mut self, ui: &mut Ui) {
        if self.reminders.store.is_none() {
            return;
        }
        let now = now();
        let mut list = self.reminders.list().unwrap_or_default();
        list.retain(|one| one.done.is_none());
        // It's the everyday assistant that keeps them. For developers it's
        // there once there's something in it.
        if self.prefs.developer && list.is_empty() {
            return;
        }
        let due = list.iter().any(|one| one.is_due(now));
        let (link, ()) = widgets::row(ui, false, 30.0, "Reminders", |ui| {
            let t = theme::of(ui);
            widgets::icon(ui, Icon::Bell, 15.0, if due { t.warn } else { t.text_2 });
            ui.label("Reminders");
            if !list.is_empty() {
                let count = RichText::new(list.len().to_string());
                ui.label(count.size(11.0).color(if due { t.warn } else { t.text_3 }));
            }
        });
        if link.clicked() {
            self.reminders.open = true;
        }
    }

    /// The one whose time has come, above the composer.
    pub(super) fn due_reminder(&mut self, ui: &mut Ui) {
        let now = now();
        let mut due = self.reminders.list().unwrap_or_default();
        due.retain(|one| one.is_due(now));
        // The latest: it's what you asked to hear now.
        let Some(one) = due.last() else { return };
        let t = theme::of(ui);
        let (mut did, mut all) = (None, false);
        Frame::new()
            .fill(t.warn.gamma_multiply(0.09))
            .stroke(Stroke::new(1.0, t.warn.gamma_multiply(0.35)))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::primary_button(ui, "Done").clicked() {
                            did = Some(Did::Finish(one.id));
                        }
                        ui.menu_button("Later", |ui| {
                            for (name, until) in later(now) {
                                if ui.button(name).clicked() {
                                    did = Some(Did::Later(one.id, until));
                                    ui.close();
                                }
                            }
                        });
                        if due.len() > 1 {
                            let more = format!("{} more", due.len() - 1);
                            all = widgets::ghost_button(ui, more).clicked();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            widgets::icon(ui, Icon::Bell, 15.0, t.warn);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add(Label::new(theme::semibold(&one.text)).wrap());
                                let when = RichText::new(one.when(now)).size(12.0);
                                ui.label(when.color(t.text_2));
                            });
                        });
                    });
                });
            });
        ui.add_space(8.0);
        if let Some(did) = did {
            self.reminders.act(did);
        }
        self.reminders.open |= all;
    }

    pub(super) fn reminders_dialog(&mut self, ctx: &egui::Context) {
        let board = &mut self.reminders;
        if !board.open {
            board.changing = None;
            board.error = None;
            return;
        }
        // "Now" and "today" move on while you look.
        ctx.request_repaint_after(EVERY);
        let mut close = false;
        let modal =
            modal(ctx, "reminders", None).show(ctx, |ui| {
                let t = theme::of(ui);
                ui.set_width(540.0);
                let room = (ctx.content_rect().height() - 120.0).max(200.0);
                Frame::new().inner_margin(Margin::symmetric(24, 18)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::semibold("Reminders").size(17.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = widgets::icon_button(ui, Icon::Cross, "Close").clicked();
                    });
                });
                ui.add_space(10.0);
                board.line_to_add(ui);
                if let Some(error) = &board.error {
                    ui.add(Label::new(RichText::new(error).size(12.5).color(t.bad)).wrap());
                }
                ui.add_space(10.0);
                ScrollArea::vertical()
                    .max_height(room - 210.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| board.rows(ui));
                ui.add_space(10.0);
                let text = "Anvil tells you while it's running, also minimized. What it missed, \
                            it tells you when you open it again. You can also ask in a chat: “Remind me to…”";
                ui.add(Label::new(RichText::new(text).size(12.0).color(t.text_3)).wrap());
            });
            });
        if close || modal.should_close() {
            board.open = false;
        }
    }
}

impl Board {
    /// Where you type a new one, and what Anvil makes of it.
    fn line_to_add(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let mut add = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let some = !self.adding.trim().is_empty();
                add = ui
                    .add_enabled_ui(some, |ui| widgets::primary_button(ui, "Add"))
                    .inner
                    .clicked();
                let field = TextEdit::singleline(&mut self.adding)
                    .hint_text("Call the bank tomorrow at 10")
                    .margin(vec2(10.0, 7.0))
                    .desired_width(ui.available_width());
                let field = ui.add(field);
                widgets::name_widget(&field, egui::Role::TextInput, "New reminder");
                if field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) && some {
                    add = true;
                    field.request_focus();
                }
            });
        });
        let now = now();
        let made = if self.adding.trim().is_empty() {
            "What, and when if you like. “Take my pills every day at 8” works too.".into()
        } else {
            match split_off(&self.adding, now) {
                (text, Some((at, repeat))) => {
                    let often = match repeat.words() {
                        "" => String::new(),
                        words => format!(", {words}"),
                    };
                    format!("{text}: {}{often}", anvil_reminders::words(at, now))
                }
                (text, None) => format!("{text}: on your list, without a time"),
            }
        };
        ui.add(Label::new(RichText::new(made).size(12.5).color(t.text_2)).wrap());
        if add {
            self.add();
        }
    }

    fn rows(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let now = now();
        let list = match self.list() {
            Ok(list) => list,
            Err(error) => {
                ui.add(Label::new(RichText::new(error).color(t.bad)).wrap());
                return;
            }
        };
        if list.is_empty() {
            let text = "Nothing to remember yet.";
            ui.label(RichText::new(text).size(13.0).color(t.text_3));
            return;
        }
        let mut did = None;
        let group = |one: &Reminder| match (one.done, one.at()) {
            (Some(_), _) => "Finished",
            _ if one.is_due(now) => "Now",
            (None, Some(_)) => "Coming up",
            (None, None) => "Without a time",
        };
        let mut finished = 0;
        let mut last = "";
        for one in &list {
            let title = group(one);
            if title == "Finished" {
                finished += 1;
                if finished > FINISHED {
                    break;
                }
            }
            if title != last {
                if !last.is_empty() {
                    ui.add_space(10.0);
                }
                widgets::section(ui, title);
                last = title;
            }
            if self.changing.as_ref().is_some_and(|(id, ..)| *id == one.id) {
                self.row_to_change(ui);
            } else if let Some(what) = row(ui, one, now) {
                did = Some(what);
            }
        }
        if let Some(did) = did {
            self.act(did);
        }
    }

    fn row_to_change(&mut self, ui: &mut Ui) {
        let Some((_, text, when)) = &mut self.changing else {
            return;
        };
        let (mut save, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                cancel = widgets::icon_button(ui, Icon::Cross, "Don't change it").clicked();
                save = widgets::icon_button(ui, Icon::Check, "Save the change").clicked();
                let wide = ui.available_width() - 8.0;
                for (what, name, hint, share) in [
                    (when, "When", "no time", 0.42),
                    (text, "What", "what", 0.58),
                ] {
                    let field = TextEdit::singleline(what)
                        .hint_text(hint)
                        .margin(vec2(8.0, 6.0))
                        .desired_width(wide * share);
                    let field = ui.add(field);
                    widgets::name_widget(&field, egui::Role::TextInput, name);
                    let enter = ui.input(|input| input.key_pressed(Key::Enter));
                    save |= field.lost_focus() && enter;
                }
            });
        });
        if save {
            self.keep_change();
        } else if cancel {
            (self.changing, self.error) = (None, None);
        }
    }
}

/// One in the list, with what you can do about it.
fn row(ui: &mut Ui, one: &Reminder, now: DateTime) -> Option<Did> {
    let t = theme::of(ui);
    let mut did = None;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut button = |ui: &mut Ui, icon, verb: &str, what: Did| {
                let name = format!("{verb} {}", one.text);
                if widgets::icon_button(ui, icon, &name).clicked() {
                    did = Some(what);
                }
            };
            button(ui, Icon::Trash, "Delete", Did::Delete(one.id));
            if one.done.is_some() {
                button(ui, Icon::Undo, "Put back", Did::Reopen(one.id));
            } else {
                button(ui, Icon::Pencil, "Change", Did::Change(one.clone()));
                button(ui, Icon::Check, "Finish", Did::Finish(one.id));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let mut text = RichText::new(&one.text);
                if one.done.is_some() {
                    text = text.color(t.text_3).strikethrough();
                }
                let when = one.when(now);
                if one.done.is_some() || when.is_empty() {
                    ui.add(Label::new(text).wrap());
                    return;
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(Label::new(text).wrap());
                    let color = if one.is_due(now) { t.warn } else { t.text_2 };
                    ui.label(RichText::new(when).size(12.0).color(color));
                });
            });
        });
    });
    did
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use anvil_reminders::Repeat;

    use super::*;

    #[test]
    fn what_is_due_is_told_once_and_the_thread_ends() {
        let home = tempfile::tempdir().unwrap();
        let store = Reminders::at(home.path());
        let ago = soon(now(), -5);
        store.add("Tea", Some(ago), Repeat::Never).unwrap();
        store
            .add("Later", Some(soon(now(), 60)), Repeat::Never)
            .unwrap();
        let told = Arc::new(Mutex::new(Vec::new()));
        let heard = told.clone();
        let keep = watch(store.clone(), Duration::from_millis(5), move |all| {
            let names = all.iter().map(|one| one.text.clone());
            heard.lock().unwrap().extend(names);
        });
        let start = std::time::Instant::now();
        while told.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(*told.lock().unwrap(), ["Tea"]);
        drop(keep);
        while Arc::strong_count(&told) > 1 && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(Arc::strong_count(&told), 1, "the thread goes on");
    }

    #[test]
    fn many_at_once_are_one_notification() {
        let home = tempfile::tempdir().unwrap();
        let store = Reminders::at(home.path());
        let noon: DateTime = "2026-12-25T12:00".parse().unwrap();
        for text in ["One", "Two", "Three", "Four", "Five"] {
            store.add(text, Some(noon), Repeat::Never).unwrap();
        }
        let all = store.list().unwrap();
        let (title, text) = words(&all, noon);
        assert_eq!(
            (title.as_str(), text.as_str()),
            ("5 reminders", "One, Two, Three, Four, …")
        );
        let (title, text) = words(&all[..1], noon);
        assert_eq!((title.as_str(), text.as_str()), ("One", "today at 12:00"));
    }
}
