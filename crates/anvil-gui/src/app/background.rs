//! Staying open in the background. On a Mac, closing the window hides it,
//! and Anvil stays in the menu bar: scheduled tasks still start, reminders
//! still pop up, and a notification says when a scheduled task is done or
//! needs you. ⌘Q, or Quit in the menu bar's menu, quits.

use std::time::{Duration, Instant};

use anvil_agent::when_from_now;
use eframe::egui;

use super::App;
use crate::models::Models;
use crate::task::Task;
use crate::thread::Item;

/// Hidden, with nothing running for this long, Anvil closes the model it
/// started, to give back its memory. The next chat opens it again.
const FREE_MODEL: Duration = Duration::from_secs(10 * 60);
/// The longest notification, in characters.
const TOLD: usize = 180;

/// The window while it's hidden.
pub(super) struct Hidden {
    /// Since when nothing ran. None: something runs.
    idle: Option<Instant>,
    /// The model Anvil started is closed.
    freed: bool,
    /// Anvil wasn't in front at some point since it was hidden.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    away: bool,
}

/// What a scheduled task's notifications said already.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Told {
    pub waiting: bool,
    pub done: bool,
}

impl App {
    /// Whether closing the window hides it, and Anvil stays in the menu bar.
    pub(super) fn stays(&self) -> bool {
        self.prefs.menu_bar && self.can_stay
    }

    pub(super) fn hidden(&self) -> bool {
        self.hidden.is_some()
    }

    /// Puts the icon in the menu bar, or takes it out, as Settings says.
    #[cfg(target_os = "macos")]
    pub(super) fn menu_bar_as_set(&mut self) {
        use crate::macos::menu_bar::MenuBar;

        if self.prefs.menu_bar && self.menu_bar.is_none() && !cfg!(test) {
            self.menu_bar = MenuBar::new();
        } else if !self.prefs.menu_bar {
            self.menu_bar = None;
        }
        self.can_stay = self.menu_bar.is_some();
    }

    /// What goes on whether the window is shown or not: what you chose in
    /// the menu bar, notifications, and the hidden window's upkeep.
    pub(super) fn background(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        {
            use crate::macos::menu_bar::{Choice, chosen};

            match chosen() {
                Some(Choice::Open) => self.show(ctx),
                Some(Choice::Quit) => self.leave(ctx),
                Some(Choice::Activity) => {
                    self.show(ctx);
                    self.show_activity();
                }
                None => {}
            }
        }
        self.tell_scheduled();
        self.while_hidden(ctx);
        #[cfg(target_os = "macos")]
        {
            let line = self.menu_line();
            if let Some(bar) = &mut self.menu_bar {
                bar.say(&line);
            }
        }
    }

    /// Hides the window; Anvil goes on in the menu bar.
    pub(super) fn hide(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.hidden = Some(Hidden {
            idle: Some(Instant::now()),
            freed: false,
            away: false,
        });
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            crate::macos::menu_bar::show_in_dock(false);
        }
    }

    /// Shows the window again, in front.
    pub(super) fn show(&mut self, ctx: &egui::Context) {
        self.hidden = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            crate::macos::menu_bar::show_in_dock(true);
        }
        ctx.request_repaint();
    }

    /// Quits, as closing the window did before: it asks about unsaved
    /// edits first.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn leave(&mut self, ctx: &egui::Context) {
        self.leaving = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Hidden: shown again when you click Anvil's notification (which
    /// brings Anvil to the front), and the model closed after a while.
    fn while_hidden(&mut self, ctx: &egui::Context) {
        let running = self.tasks.iter().any(Task::running);
        let loading = self.models.as_ref().is_some_and(Models::busy);
        let Some(hidden) = &mut self.hidden else {
            return;
        };
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            if !crate::macos::menu_bar::in_front() {
                hidden.away = true;
            } else if hidden.away {
                self.show(ctx);
                return;
            }
        }
        if running || loading {
            hidden.idle = None;
            hidden.freed = false;
        } else {
            let idle = *hidden.idle.get_or_insert_with(Instant::now);
            if !hidden.freed && idle.elapsed() >= FREE_MODEL {
                hidden.freed = true;
                if let Some(models) = &self.models {
                    models.stop_ours();
                }
            }
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    /// A notification when a scheduled task needs you, and when it's done.
    /// macOS shows them while Anvil isn't in front.
    fn tell_scheduled(&mut self) {
        for task in &mut self.tasks {
            let Some(id) = task.scheduled else {
                continue;
            };
            let waiting = task.waiting();
            if waiting && !task.told.waiting {
                let title = format!("{} needs you", task.title);
                tell(id, &title, "Open Anvil to answer.");
            }
            task.told.waiting = waiting;
            if !task.running() && !task.told.done {
                task.told.done = true;
                let answer = task.thread.items.iter().rev().find_map(|item| match item {
                    Item::Reply(text) => Some(text.as_str()),
                    _ => None,
                });
                let text = match answer {
                    Some(text) => short(text),
                    None => "It stopped before it answered: open Anvil to see why.".into(),
                };
                tell(id, &task.title, &text);
            }
        }
    }

    /// The first line of the menu bar's menu: what Anvil does, or does next.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn menu_line(&self) -> String {
        if let Some(task) = self.tasks.iter().find(|task| task.running()) {
            return format!("Working on: {}", clip(&task.title, 40));
        }
        let waiting = self.scheduling.all.iter().filter(|one| !one.paused);
        let next = waiting
            .filter_map(|one| Some((one.next?, one)))
            .min_by_key(|(next, _)| *next);
        match next {
            Some((at, one)) => format!("Next: {}, {}", clip(&one.task, 40), when_from_now(at)),
            None => "Nothing scheduled".into(),
        }
    }
}

/// A notification, for scheduled task `id`. Only an Anvil.app has them.
fn tell(id: u64, title: &str, text: &str) {
    #[cfg(target_os = "macos")]
    crate::macos::notify::tell(&format!("schedule-{id}"), title, text);
    #[cfg(not(target_os = "macos"))]
    let _ = (id, title, text);
}

/// An answer, in a notification's few words: its first lines, in plain text.
fn short(text: &str) -> String {
    let plain: String = text
        .lines()
        .map(|line| line.trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    clip(&plain.replace("**", ""), TOLD)
}

fn clip(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let kept: String = text.chars().take(most - 1).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_says_the_answer_in_a_few_plain_words() {
        let answer = "## Your week\n\n- **Monday:** dentist at 9:30\n- Tuesday: free";
        assert_eq!(
            short(answer),
            "Your week Monday: dentist at 9:30 Tuesday: free"
        );
        let long = "word ".repeat(100);
        let told = short(&long);
        assert_eq!(told.chars().count(), TOLD);
        assert!(told.ends_with("word…"), "{told}");
    }
}
