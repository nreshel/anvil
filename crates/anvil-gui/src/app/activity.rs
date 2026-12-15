//! What Anvil did on its own: the page that lists it, newest first, with
//! Undo; and what the window adds to it (the scheduled tasks it started or
//! missed, the tools you said it may always use).

use std::time::{Duration, Instant};

use anvil_agent::activity::Undo;
use anvil_agent::{Done, Notes, when_from_now};
use eframe::egui::{self, Align, Label, Layout, Margin, RichText, ScrollArea, Ui};

use super::App;
use crate::theme;
use crate::widgets::{self, Icon};

/// The most the page shows.
const SHOWN: usize = 100;
/// The width of the column of when each was done.
const WHEN: f32 = 130.0;

/// The page's list, as last read.
#[derive(Default)]
pub(super) struct ActivityPage {
    /// Showing it, on the Notes page's place.
    pub open: bool,
    read: Option<Instant>,
    /// Newest first, and whether each can be undone now (or why not).
    shown: Vec<(Done, Result<(), String>)>,
}

impl App {
    /// Opens the page, with what Anvil did as it is now.
    pub(super) fn show_activity(&mut self) {
        self.show_notes();
        self.activity_page.open = true;
        self.activity_page.read = None;
    }

    /// The link to it, in the sidebar's foot.
    pub(super) fn activity_link(&mut self, ui: &mut Ui) {
        let open = self.notes_page.open && self.activity_page.open;
        let (link, ()) = widgets::row(ui, open, 30.0, "What Anvil did", |ui| {
            let t = theme::of(ui);
            widgets::icon(ui, Icon::Undo, 15.0, t.text_2);
            ui.label("What Anvil did");
        });
        if link.clicked() {
            self.show_activity();
        }
    }

    /// Keeps `what` Anvil just did on its own, while doing `asked`. It
    /// can't be undone here.
    pub(super) fn did(&mut self, what: &str, asked: Option<&str>) {
        let Some(activity) = self.notes.as_ref().map(Notes::activity) else {
            return;
        };
        if let Err(error) = activity.add(what, asked, None) {
            tracing::warn!(%error, "what Anvil did on its own isn't kept");
        }
        self.activity_page.read = None;
    }

    /// Keeps the tools the chats used because you said always: only the
    /// assistant's. In Developer mode, their changes are yours to review.
    pub(super) fn keep_what_chats_did(&mut self) {
        let mut done = Vec::new();
        for task in &mut self.tasks {
            for what in task.alone.drain(..) {
                done.push((what, task.title.clone()));
            }
        }
        if self.prefs.developer {
            return;
        }
        for (what, asked) in done {
            self.did(&what, Some(&asked));
        }
    }

    pub(super) fn activity_page(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let Some(activity) = self.notes.as_ref().map(Notes::activity) else {
            ui.label("Anvil can't find your home folder, so it keeps nothing.");
            return;
        };
        let stale = self
            .activity_page
            .read
            .is_none_or(|read| read.elapsed() > Duration::from_secs(2));
        if stale {
            self.activity_page.read = Some(Instant::now());
            let all = activity.all();
            self.activity_page.shown = all
                .into_iter()
                .rev()
                .take(SHOWN)
                .map(|done| {
                    let can = activity.can_undo(&done);
                    (done, can)
                })
                .collect();
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
        let mut undo = None;
        ScrollArea::vertical().id_salt("activity page").show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(24, 20))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(theme::semibold("What Anvil did on its own").size(20.0));
                    let text = "What it changed without asking you, the newest first: in your notes \
                                and lists, the reminders it set, the scheduled tasks it started, \
                                and tools you said it may always use. Undo takes a change back; \
                                for a note, undo its newer changes first.";
                    ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
                    ui.add_space(14.0);
                    if self.activity_page.shown.is_empty() {
                        let text = "Nothing yet. When Anvil adds to a list or sets a reminder for \
                                    you, it's here.";
                        ui.label(RichText::new(text).size(13.5).color(t.text_3));
                    }
                    for (done, can) in &self.activity_page.shown {
                        ui.horizontal(|ui| {
                            let when = when_from_now(done.at);
                            let column = Layout::left_to_right(Align::Center);
                            ui.allocate_ui_with_layout([WHEN, 22.0].into(), column, |ui| {
                                ui.set_min_width(WHEN);
                                ui.label(RichText::new(when).size(12.5).color(t.text_3));
                            });
                            let what = if done.undone {
                                RichText::new(&done.what).size(13.5).strikethrough().color(t.text_3)
                            } else {
                                RichText::new(&done.what).size(13.5)
                            };
                            ui.add(Label::new(what).truncate());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                match (done.undone, can, &done.undo) {
                                    (true, _, _) => {
                                        ui.label(RichText::new("Undone").size(12.5).color(t.text_3));
                                    }
                                    (false, Ok(()), _) => {
                                        let name = format!("Undo: {}", done.what);
                                        let button = widgets::ghost_button(ui, "Undo")
                                            .on_hover_text(&name);
                                        widgets::name_widget(&button, egui::Role::Button, &name);
                                        if button.clicked() {
                                            undo = Some(done.clone());
                                        }
                                    }
                                    // Changed since: undo the newer ones first.
                                    (false, Err(why), Some(_)) => {
                                        let button = ui
                                            .add_enabled_ui(false, |ui| {
                                                widgets::ghost_button(ui, "Undo")
                                            })
                                            .inner
                                            .on_disabled_hover_text(why);
                                        let name = format!("Undo: {}", done.what);
                                        widgets::name_widget(&button, egui::Role::Button, &name);
                                    }
                                    (false, Err(_), None) => {}
                                }
                            });
                        });
                        if let Some(asked) = &done.asked {
                            ui.add_space(-4.0);
                            ui.horizontal(|ui| {
                                ui.add_space(WHEN + ui.spacing().item_spacing.x);
                                let text = format!("For “{asked}”");
                                let text = RichText::new(text).size(12.0).color(t.text_3);
                                ui.add(Label::new(text).truncate());
                            });
                        }
                        ui.add_space(6.0);
                    }
                });
        });
        if let Some(done) = undo {
            self.undo(&activity, &done, ui.ctx());
        }
    }

    fn undo(&mut self, activity: &anvil_agent::Activity, done: &Done, ctx: &egui::Context) {
        if let Err(error) = activity.undo(done.id) {
            self.error = Some(format!("Anvil couldn't undo that: {error}"));
        }
        // A reminder: off the Mac's Notification Center too.
        if let Some(Undo::Reminder(id)) = done.undo {
            #[cfg(target_os = "macos")]
            {
                crate::macos::notify::forget(id);
                self.reminding.forget(id);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = id;
        }
        self.activity_page.read = None;
        self.reload_notes();
        self.reminding_again();
        ctx.request_repaint();
    }
}
