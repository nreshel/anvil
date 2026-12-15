//! Reminders, when they're due: a card over the window until you tick it off
//! or put it off, and a bounce of the Dock icon. On a Mac, macOS gets each
//! one ahead of time too, and shows it even with Anvil closed.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anvil_agent::{Notes, Reminder, seconds_now, when_from_now};
use eframe::egui::{self, Align2, Label, Order, RichText, Ui};

use super::App;
use crate::theme;
use crate::widgets::{self, Icon};

/// "In 10 minutes" puts a reminder off by this, in seconds.
const LATER: i64 = 600;

/// The reminders as the window last read them.
#[derive(Default)]
pub(super) struct Reminding {
    /// When the file was read. None: read it in the next frame.
    read: Option<Instant>,
    /// Due, and not ticked off.
    pub due: Vec<Reminder>,
    /// Still to come.
    pub coming: Vec<Reminder>,
    /// The ones macOS has, and the time each has there.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    handed: BTreeMap<u64, i64>,
    /// Whether Anvil asked to show notifications yet.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    asked: bool,
}

impl Reminding {
    /// Reminder `id` is gone: macOS doesn't have it anymore.
    #[cfg(target_os = "macos")]
    pub(super) fn forget(&mut self, id: u64) {
        self.handed.remove(&id);
    }
}

/// What you did to a reminder.
enum Act {
    Done(u64),
    Later(u64),
    Delete(u64),
}

impl App {
    /// Reads the reminders again in the next frame: they changed.
    pub(super) fn reminding_again(&mut self) {
        self.reminding.read = None;
    }

    /// Reads the reminders, at most once a second, and wakes the window when
    /// the next one is due.
    pub(super) fn check_reminders(&mut self, ctx: &egui::Context) {
        let Some(reminders) = self.notes.as_ref().map(Notes::reminders) else {
            return;
        };
        let second = Duration::from_secs(1);
        if self
            .reminding
            .read
            .is_some_and(|read| read.elapsed() < second)
        {
            return;
        }
        self.reminding.read = Some(Instant::now());
        let now = seconds_now();
        let due = reminders.due(now);
        let seen = &self.reminding.due;
        if due
            .iter()
            .any(|new| !seen.iter().any(|old| old.id == new.id))
        {
            let attention = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
        }
        let coming = reminders.coming(now);
        #[cfg(target_os = "macos")]
        self.hand_to_macos(&due, &coming, now);
        // Not much later than due, even after the Mac slept.
        if let Some(next) = coming.first() {
            let wait = (next.at - now).clamp(1, 30);
            ctx.request_repaint_after(Duration::from_secs(wait.unsigned_abs()));
        }
        self.reminding.due = due;
        self.reminding.coming = coming;
    }

    /// Gives macOS the reminders still to come, each once, and takes back
    /// the ones ticked off, put off or deleted before they were due.
    #[cfg(target_os = "macos")]
    fn hand_to_macos(&mut self, due: &[Reminder], coming: &[Reminder], now: i64) {
        use crate::macos::notify;

        let Reminding { handed, asked, .. } = &mut self.reminding;
        for reminder in coming {
            if handed.get(&reminder.id) == Some(&reminder.at) {
                continue;
            }
            if !*asked {
                notify::allow();
                *asked = true;
            }
            notify::remind(reminder.id, &reminder.text, (reminder.at - now) as f64);
            handed.insert(reminder.id, reminder.at);
        }
        let gone: Vec<u64> = handed
            .keys()
            .copied()
            .filter(|id| !coming.iter().any(|reminder| reminder.id == *id))
            .collect();
        for id in gone {
            handed.remove(&id);
            // A due one is macOS's to show.
            if !due.iter().any(|reminder| reminder.id == id) {
                notify::forget(id);
            }
        }
    }

    /// The reminders that are due, in cards over the top right of the
    /// window.
    pub(super) fn reminder_cards(&mut self, ctx: &egui::Context) {
        if self.reminding.due.is_empty() {
            return;
        }
        let mut act = None;
        egui::Area::new(egui::Id::unique("reminders due"))
            .anchor(Align2::RIGHT_TOP, [-16.0, 16.0])
            .order(Order::Foreground)
            .show(ctx, |ui| {
                let t = theme::of(ui);
                for reminder in &self.reminding.due {
                    let card = widgets::card(&t)
                        .fill(t.raised)
                        .stroke(egui::Stroke::new(1.0, t.border_strong))
                        .shadow(ui.visuals().popup_shadow);
                    card.show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.horizontal(|ui| {
                            widgets::icon(ui, Icon::Info, 14.0, t.accent);
                            let when = format!("Reminder, {}", when_from_now(reminder.at));
                            ui.label(RichText::new(when).size(12.0).color(t.text_3));
                        });
                        ui.add_space(2.0);
                        let text = theme::semibold(&reminder.text).size(15.0);
                        ui.add(Label::new(text).wrap());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let done = widgets::primary_button(ui, "Done");
                            let name = format!("Done with {}", reminder.text);
                            widgets::name_widget(&done, egui::Role::Button, &name);
                            if done.clicked() {
                                act = Some(Act::Done(reminder.id));
                            }
                            let later = ui.button("In 10 minutes");
                            let name = format!("Remind me in 10 minutes: {}", reminder.text);
                            widgets::name_widget(&later, egui::Role::Button, &name);
                            if later.clicked() {
                                act = Some(Act::Later(reminder.id));
                            }
                        });
                    });
                    ui.add_space(8.0);
                }
            });
        if let Some(act) = act {
            self.act_on_reminder(ctx, act);
        }
    }

    /// The reminders still to come, at the top of the Notes page.
    pub(super) fn reminder_list(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        ui.label(theme::semibold("Reminders").size(15.0));
        ui.add_space(4.0);
        if self.reminding.coming.is_empty() {
            let text = "None set. Ask in a chat, like \"Remind me to call mum tomorrow at 9\".";
            ui.label(RichText::new(text).size(13.0).color(t.text_3));
        }
        let mut act = None;
        for reminder in &self.reminding.coming {
            ui.horizontal(|ui| {
                ui.add(Label::new(RichText::new(&reminder.text).size(13.5)).truncate());
                let when = when_from_now(reminder.at);
                ui.label(RichText::new(when).size(12.5).color(t.text_3));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = format!("Delete the reminder {}", reminder.text);
                    if widgets::icon_button(ui, Icon::Trash, &name).clicked() {
                        act = Some(Act::Delete(reminder.id));
                    }
                });
            });
        }
        ui.add_space(18.0);
        if let Some(act) = act {
            self.act_on_reminder(ui.ctx(), act);
        }
    }

    fn act_on_reminder(&mut self, ctx: &egui::Context, act: Act) {
        let Some(reminders) = self.notes.as_ref().map(Notes::reminders) else {
            return;
        };
        let (id, done) = match act {
            Act::Done(id) => (id, reminders.done(id)),
            Act::Later(id) => (id, reminders.snooze(id, seconds_now() + LATER)),
            Act::Delete(id) => (id, reminders.delete(id)),
        };
        if let Err(error) = done {
            self.error = Some(format!("Anvil couldn't change that reminder: {error}"));
        }
        // Off the Mac's Notification Center too; one put off goes back later.
        #[cfg(target_os = "macos")]
        {
            crate::macos::notify::forget(id);
            self.reminding.handed.remove(&id);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = id;
        self.reminding.read = None;
        ctx.request_repaint();
    }
}
