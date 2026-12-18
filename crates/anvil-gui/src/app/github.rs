//! Open from GitHub: a repository's files as a project, with no git, the
//! way the phone does it; and what changed, back as a pull request.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anvil_github::{Change, GitHub, Kind};
use anvil_sandbox::ChangeKind;
use eframe::egui::{
    self, Align, Button, Frame, Key, Label, Layout, Margin, RichText, ScrollArea, TextEdit, Ui,
    vec2,
};
use tokio::runtime::Handle;
use tokio::sync::oneshot::{self, error::TryRecvError};

use super::App;
use super::dialogs::modal;
use crate::theme;
use crate::widgets;

type Job<T> = oneshot::Receiver<Result<T, String>>;

/// The GitHub dialog on screen, if one is.
#[derive(Default)]
pub(super) enum Dialog {
    #[default]
    Closed,
    Open(Opening),
    Send(Box<Sending>),
}

pub(super) struct Opening {
    address: String,
    branch: String,
    /// Where its folder goes.
    parent: PathBuf,
    problem: Option<String>,
    job: Option<Job<PathBuf>>,
}

pub(super) struct Sending {
    folder: PathBuf,
    /// "owner/repo".
    address: String,
    /// The branch it came from: the pull request goes into it.
    base: String,
    /// Where changes went last.
    last_branch: Option<String>,
    last_pull: Option<String>,
    changes: Vec<Change>,
    title: String,
    branch: String,
    /// You typed the branch: it's no longer named after the title.
    named_branch: bool,
    body: String,
    problem: Option<String>,
    job: Option<Job<String>>,
}

/// The GitHub plugin's token, if you added it with one.
fn token() -> Option<String> {
    anvil_agent::keys::get("github", "GITHUB_TOKEN").filter(|token| !token.trim().is_empty())
}

/// Where repositories go unless you choose another folder: ~/Anvil.
fn usual_parent() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join("Anvil")
}

/// `name` in `parent`, or "name 2" and on if that's taken.
pub(super) fn free_folder(parent: &Path, name: &str) -> PathBuf {
    let mut folder = parent.join(name);
    let mut number = 2;
    while folder.exists() {
        folder = parent.join(format!("{name} {number}"));
        number += 1;
    }
    folder
}

/// The job's answer, once there is one.
fn answer<T>(job: &mut Option<Job<T>>, ctx: &egui::Context) -> Option<Result<T, String>> {
    let receiver = job.as_mut()?;
    let answer = match receiver.try_recv() {
        Ok(answer) => answer,
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(100));
            return None;
        }
        Err(TryRecvError::Closed) => Err("It stopped before it was done.".to_string()),
    };
    *job = None;
    Some(answer)
}

fn field(ui: &mut Ui, enabled: bool, text: &mut String, hint: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        TextEdit::singleline(text)
            .hint_text(hint)
            .margin(Margin::symmetric(9, 6))
            .desired_width(f32::INFINITY),
    )
}

fn words(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.add(Label::new(RichText::new(text).size(12.5).color(color)).wrap());
}

impl App {
    pub(super) fn open_from_github(&mut self) {
        self.github = Dialog::Open(Opening {
            address: String::new(),
            branch: String::new(),
            parent: usual_parent(),
            problem: None,
            job: None,
        });
    }

    /// Whether the project came from GitHub, so has changes to send back.
    pub(super) fn project_from_github(&self) -> bool {
        self.prefs
            .project
            .as_deref()
            .is_some_and(anvil_github::is_from_github)
    }

    pub(super) fn send_to_github(&mut self) {
        let Some(folder) = self.prefs.project.clone() else {
            return;
        };
        let Some(record) = anvil_github::record(&folder) else {
            return;
        };
        let mut sending = Sending {
            folder,
            address: record.address(),
            base: record.branch.clone(),
            last_branch: None,
            last_pull: None,
            changes: Vec::new(),
            title: String::new(),
            branch: String::new(),
            named_branch: false,
            body: String::new(),
            problem: None,
            job: None,
        };
        sending.reload();
        sending.branch = sending
            .last_branch
            .clone()
            .unwrap_or_else(|| anvil_github::branch_for(""));
        self.github = Dialog::Send(Box::new(sending));
    }

    pub(super) fn github_dialog(&mut self, ctx: &egui::Context) {
        let mut opened = None;
        let close = match &mut self.github {
            Dialog::Closed => return,
            Dialog::Open(opening) => opening.show(ctx, &self.handle, &mut opened),
            Dialog::Send(sending) => sending.show(ctx, &self.handle),
        };
        if close || opened.is_some() {
            self.github = Dialog::Closed;
        }
        if let Some(folder) = opened {
            self.open_project(folder);
        }
    }
}

impl Opening {
    /// True once it should close.
    fn show(&mut self, ctx: &egui::Context, handle: &Handle, opened: &mut Option<PathBuf>) -> bool {
        match answer(&mut self.job, ctx) {
            Some(Ok(folder)) => *opened = Some(folder),
            Some(Err(problem)) => self.problem = Some(problem),
            None => {}
        }
        let working = self.job.is_some();
        let (mut close, mut go, mut choose) = (false, false, false);
        let into = anvil_github::parse(&self.address)
            .ok()
            .map(|repo| free_folder(&self.parent, &repo.name));
        let modal = modal(ctx, "open from github", None).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(480.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.label(theme::semibold("Open from GitHub").size(16.0));
                ui.add_space(6.0);
                words(
                    ui,
                    if token().is_some() {
                        "Its files come here as a project, with the GitHub plugin's token: private \
                         repositories too, and what changes can go back as a pull request."
                    } else {
                        "Its files come here as a project. Public repositories only until you add \
                         the GitHub plugin with a token, which sending changes back needs too."
                    },
                    t.text_2,
                );
                ui.add_space(14.0);
                let address = field(
                    ui,
                    !working,
                    &mut self.address,
                    "owner/repository, or its link",
                );
                if address.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
                ui.add_space(8.0);
                field(ui, !working, &mut self.branch, "Branch: its own if empty");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    choose = ui.add_enabled(!working, Button::new("Folder…")).clicked();
                    let shown = into
                        .as_deref()
                        .unwrap_or(&self.parent)
                        .display()
                        .to_string();
                    ui.add(Label::new(RichText::new(shown).size(12.5).color(t.text_3)).truncate());
                });
                if let Some(problem) = &self.problem {
                    ui.add_space(10.0);
                    words(ui, problem, t.bad);
                }
                ui.add_space(18.0);
                let size = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    if working {
                        ui.label(RichText::new("Bringing its files…").color(t.text_2));
                        ui.spinner();
                    } else {
                        go |= ui
                            .add_enabled_ui(into.is_some(), |ui| {
                                widgets::primary_button(ui, "Open")
                            })
                            .inner
                            .clicked();
                        close = ui.button("Cancel").clicked();
                    }
                });
            });
        });
        if choose
            && let Some(parent) = rfd::FileDialog::new()
                .set_title("Where the repository goes")
                .set_directory(&self.parent)
                .pick_folder()
        {
            self.parent = parent;
        }
        if go && !working {
            match into {
                Some(into) => self.start(handle, into),
                None => {
                    self.problem = anvil_github::parse(&self.address)
                        .err()
                        .map(|error| error.to_string());
                }
            }
        }
        (close || modal.should_close()) && !working
    }

    fn start(&mut self, handle: &Handle, into: PathBuf) {
        let (done, job) = oneshot::channel();
        let address = self.address.trim().to_string();
        let branch = self.branch.trim().to_string();
        self.problem = None;
        handle.spawn(async move {
            let opened = async {
                let github = GitHub::new(token()).map_err(|error| error.to_string())?;
                let branch = (!branch.is_empty()).then_some(branch.as_str());
                github
                    .open(&address, branch, &into)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(into)
            };
            let _ = done.send(opened.await);
        });
        self.job = Some(job);
    }
}

impl Sending {
    /// What changed, and where changes went last, read again.
    fn reload(&mut self) {
        if let Some(record) = anvil_github::record(&self.folder) {
            self.last_branch = record.sent.as_ref().map(|sent| sent.branch.clone());
            self.last_pull = record.sent.map(|sent| sent.url);
        }
        match anvil_github::changes(&self.folder) {
            Ok(changes) => self.changes = changes,
            Err(error) => self.problem = Some(error.to_string()),
        }
    }

    fn show(&mut self, ctx: &egui::Context, handle: &Handle) -> bool {
        match answer(&mut self.job, ctx) {
            Some(Ok(url)) => {
                self.last_pull = Some(url);
                self.title.clear();
                self.body.clear();
                self.reload();
            }
            Some(Err(problem)) => self.problem = Some(problem),
            None => {}
        }
        let working = self.job.is_some();
        let (mut close, mut go) = (false, false);
        let modal = modal(ctx, "send to github", None).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(520.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.label(theme::semibold("Send to GitHub").size(16.0));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let from = format!("From {}, {}", self.address, self.base);
                    ui.label(RichText::new(from).size(12.5).color(t.text_3));
                    if let Some(pull) = &self.last_pull {
                        ui.hyperlink_to(RichText::new("the last pull request").size(12.5), pull);
                    }
                });
                ui.add_space(12.0);
                let heading = match self.changes.len() {
                    0 => "Nothing changed".to_string(),
                    1 => "1 file changed".to_string(),
                    n => format!("{n} files changed"),
                };
                widgets::section(ui, &heading);
                ui.add_space(4.0);
                ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for change in &self.changes {
                        let kind = match change.kind {
                            Kind::Added => ChangeKind::Added,
                            Kind::Changed => ChangeKind::Modified,
                            Kind::Deleted => ChangeKind::Deleted,
                        };
                        let (letter, color, word) = widgets::change(&t, kind);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(letter).monospace().color(color))
                                .on_hover_text(word);
                            ui.add(Label::new(RichText::new(&change.path).size(13.0)).truncate());
                        });
                    }
                });
                if !self.changes.is_empty() {
                    ui.add_space(12.0);
                    let title = field(ui, !working, &mut self.title, "What it does");
                    if title.changed() && !self.named_branch && self.last_branch.is_none() {
                        self.branch = anvil_github::branch_for(&self.title);
                    }
                    ui.add_space(8.0);
                    if field(ui, !working, &mut self.branch, "Branch").changed() {
                        self.named_branch = true;
                    }
                    ui.add_space(8.0);
                    ui.add_enabled(
                        !working,
                        TextEdit::multiline(&mut self.body)
                            .hint_text("More about it (optional)")
                            .margin(Margin::symmetric(9, 6))
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(6.0);
                    let note = if self.last_branch.as_deref() == Some(self.branch.trim()) {
                        "Adds to the pull request these changes went to last.".to_string()
                    } else {
                        format!(
                            "A new branch, with a pull request into {}. Nothing changes there until you merge it.",
                            self.base
                        )
                    };
                    words(ui, &note, t.text_3);
                }
                if let Some(problem) = &self.problem {
                    ui.add_space(10.0);
                    words(ui, problem, t.bad);
                }
                ui.add_space(18.0);
                let size = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    if working {
                        ui.label(RichText::new("Sending…").color(t.text_2));
                        ui.spinner();
                    } else {
                        let ready = !self.changes.is_empty() && !self.branch.trim().is_empty();
                        go = ui
                            .add_enabled_ui(ready, |ui| {
                                widgets::primary_button(ui, "Send as a pull request")
                            })
                            .inner
                            .clicked();
                        close = ui.button("Close").clicked();
                    }
                });
            });
        });
        if go && !working {
            self.start(handle);
        }
        (close || modal.should_close()) && !working
    }

    fn start(&mut self, handle: &Handle) {
        let (done, job) = oneshot::channel();
        let (folder, branch, title, body) = (
            self.folder.clone(),
            self.branch.clone(),
            self.title.clone(),
            self.body.clone(),
        );
        self.problem = None;
        handle.spawn(async move {
            let sent = async {
                let token = token().ok_or(
                    "Sending changes needs your GitHub token: add the GitHub plugin with one.",
                )?;
                let github = GitHub::new(Some(token)).map_err(|error| error.to_string())?;
                github
                    .send(&folder, &branch, &title, &body)
                    .await
                    .map(|sent| sent.url)
                    .map_err(|error| error.to_string())
            };
            let _ = done.send(sent.await);
        });
        self.job = Some(job);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_repository_gets_a_folder_of_its_own() {
        let parent = tempfile::tempdir().unwrap();
        assert_eq!(
            free_folder(parent.path(), "anvil"),
            parent.path().join("anvil")
        );
        std::fs::create_dir(parent.path().join("anvil")).unwrap();
        assert_eq!(
            free_folder(parent.path(), "anvil"),
            parent.path().join("anvil 2")
        );
    }
}
