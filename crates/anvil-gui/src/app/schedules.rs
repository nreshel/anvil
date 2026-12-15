//! Scheduled tasks: when one is due, the window starts it as a new chat,
//! one at a time. The Notes page lists them, to pause or delete.

use std::time::{Duration, Instant};

use anvil_agent::schedules::LATE;
use anvil_agent::{Notes, Schedule, seconds_now, when_from_now};
use eframe::egui::{self, Label, RichText, Ui};

use super::App;
use crate::models::Models;
use crate::task::{Task, Turn};
use crate::thread::Item;
use crate::widgets::{self, Icon};
use crate::{demo, theme};

/// The scheduled tasks as the window last read them.
#[derive(Default)]
pub(super) struct Scheduling {
    /// When the file was read. None: read it in the next frame.
    read: Option<Instant>,
    pub all: Vec<Schedule>,
}

/// What you did to a scheduled task.
enum Act {
    Pause(u64, bool),
    Delete(u64),
}

impl App {
    /// Reads the scheduled tasks, at most once a second, and starts one
    /// that's due when nothing else runs. They're the assistant's: in
    /// Developer mode they wait.
    pub(super) fn check_schedules(&mut self, ctx: &egui::Context) {
        let Some(schedules) = self.notes.as_ref().map(Notes::schedules) else {
            return;
        };
        let second = Duration::from_secs(1);
        if self
            .scheduling
            .read
            .is_some_and(|read| read.elapsed() < second)
        {
            return;
        }
        self.scheduling.read = Some(Instant::now());
        let now = seconds_now();
        for due in schedules.due(now) {
            let late = due.next.is_some_and(|next| now - next > LATE);
            if late {
                if let Err(error) = schedules.missed(due.id) {
                    tracing::warn!(%error, "a missed scheduled task");
                }
                let what = format!(
                    "Didn't start “{}”: it was due while Anvil wasn't open",
                    due.task
                );
                self.did(&what, None);
                continue;
            }
            if self.busy() {
                break;
            }
            // On to its next time first: it starts once, even if it fails.
            if let Err(error) = schedules.started(due.id) {
                self.error = Some(format!(
                    "Anvil couldn't update your scheduled tasks: {error}"
                ));
                break;
            }
            match self.start_scheduled(&due, ctx) {
                Ok(()) => {
                    let what = format!("Started “{}”, as scheduled {}", due.task, due.when());
                    self.did(&what, None);
                }
                Err(error) => {
                    self.error = Some(format!(
                        "Anvil couldn't start the scheduled task \"{}\": {error:#}",
                        due.task
                    ));
                }
            }
            break;
        }
        self.scheduling.all = schedules.all();
        let waiting = self.scheduling.all.iter().filter(|one| !one.paused);
        if let Some(next) = waiting.filter_map(|one| one.next).min() {
            let wait = (next - now).clamp(1, 30);
            ctx.request_repaint_after(Duration::from_secs(wait.unsigned_abs()));
        }
    }

    /// Whether a scheduled task waits: something runs, a model is on its
    /// way, or Developer mode is on.
    fn busy(&self) -> bool {
        self.prefs.developer
            || self.model_setup.is_some()
            || self.tasks.iter().any(Task::running)
            || self.models.as_ref().is_some_and(Models::busy)
    }

    /// Starts `schedule` as a new chat, beside the one you're in.
    fn start_scheduled(&mut self, schedule: &Schedule, ctx: &egui::Context) -> anyhow::Result<()> {
        let Some(project) = self.own_folder() else {
            anyhow::bail!("Anvil couldn't make its folder, {}", self.own.display());
        };
        let text = &schedule.task;
        let mut turn = Turn::default();
        let mut task = if self.demo {
            let mut task = Task::start(text, project, None, demo::play, &self.handle, ctx);
            task.demo = true;
            task
        } else {
            self.start_agent(text, project, ctx, &mut turn, None)?
        };
        let note = format!(
            "Anvil started this on its own: it's scheduled {}.",
            schedule.when()
        );
        task.thread.items.push(Item::Note(note));
        task.scheduled = Some(schedule.id);
        task.append_turn(None, turn);
        self.tasks.push(task);
        if self.current.is_none() {
            self.current = Some(self.tasks.len() - 1);
        }
        let attention = egui::UserAttentionType::Informational;
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
        Ok(())
    }

    /// The scheduled tasks, on the Notes page.
    pub(super) fn schedule_list(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        ui.label(theme::semibold("Scheduled").size(15.0));
        ui.add_space(4.0);
        if self.scheduling.all.is_empty() {
            let text = "None yet. Ask in a chat, like \"Every Monday at 9, plan my week\". They \
                        run while Anvil is open.";
            ui.label(RichText::new(text).size(13.0).color(t.text_3));
        }
        let mut act = None;
        for schedule in &self.scheduling.all {
            ui.horizontal(|ui| {
                ui.add(Label::new(RichText::new(&schedule.task).size(13.5)).truncate());
                let when = schedule.when();
                ui.label(RichText::new(when).size(12.5).color(t.text_3));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = format!("Delete the scheduled task {}", schedule.task);
                    if widgets::icon_button(ui, Icon::Trash, &name).clicked() {
                        act = Some(Act::Delete(schedule.id));
                    }
                    let runs = schedule.next.is_some() || schedule.paused;
                    let pause = if schedule.paused { "Go on" } else { "Pause" };
                    if runs && widgets::ghost_button(ui, pause).clicked() {
                        act = Some(Act::Pause(schedule.id, !schedule.paused));
                    }
                    ui.label(RichText::new(status(schedule)).size(12.5).color(t.text_3));
                });
            });
        }
        ui.add_space(18.0);
        if let Some(act) = act {
            let Some(schedules) = self.notes.as_ref().map(Notes::schedules) else {
                return;
            };
            let done = match act {
                Act::Pause(id, paused) => schedules.set_paused(id, paused),
                Act::Delete(id) => schedules.delete(id),
            };
            if let Err(error) = done {
                self.error = Some(format!(
                    "Anvil couldn't change that scheduled task: {error}"
                ));
            }
            self.scheduling.read = None;
            ui.ctx().request_repaint();
        }
    }
}

/// Where a scheduled task is: "Next: tomorrow at 09:00".
fn status(schedule: &Schedule) -> String {
    if schedule.paused {
        return "Paused".into();
    }
    match (schedule.next, schedule.missed, schedule.last) {
        (_, Some(missed), _) => format!("Missed {}: Anvil wasn't open", when_from_now(missed)),
        (Some(next), _, _) => format!("Next: {}", when_from_now(next)),
        (None, _, Some(last)) => format!("Ran {}", when_from_now(last)),
        (None, None, None) => "Done".into(),
    }
}
