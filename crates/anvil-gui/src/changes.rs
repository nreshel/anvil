//! The Changes tab: what a task changed, file by file and side by side.
//! You accept or reject each hunk (or a whole file), then apply the rest to
//! your project.
//!
//! Rejecting doesn't touch your project: it edits the sandbox back (the old
//! lines of a rejected hunk, or the file's old version), saves that as one
//! more snapshot, and then the sandbox is applied as in Milestone 7. So the
//! same checks protect your files, and `anvil undo` still works.

use std::path::PathBuf;

use anvil_agent::{RunningServers, Sandbox};
use anvil_sandbox::{Applied, ChangeKind, SandboxError, undo_apply};
use eframe::egui::text::CCursor;
use eframe::egui::{
    self, Align, Button, FontId, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use tokio::runtime::Handle;
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::diff::{self, Hunk, Kind, Line};
use crate::theme;
use crate::widgets::{self, Icon, Tone};

/// Unchanged lines shown around each hunk.
pub const CONTEXT: usize = 3;

/// One changed file.
#[derive(Debug, Clone)]
pub struct FileChange {
    /// From the repository's top folder.
    pub path: String,
    pub kind: ChangeKind,
    pub old: String,
    pub new: String,
    pub hunks: Vec<Hunk>,
    /// One per hunk; for a file without hunks (binary), one for the file.
    pub accepted: Vec<bool>,
    pub binary: bool,
    pub added: usize,
    pub removed: usize,
    /// You edited it yourself too, in the Files tab.
    pub by_hand: bool,
}

/// What reviewing does to a file in the sandbox before applying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Rejected whole: back to the starting point's version (or gone).
    Revert(String),
    /// Some hunks rejected: this text instead.
    Write(String, String),
}

impl FileChange {
    /// `old` is `None` for an added file, `new` for a deleted one.
    pub fn new(path: String, kind: ChangeKind, old: Option<Vec<u8>>, new: Option<Vec<u8>>) -> Self {
        let text = |bytes: Option<Vec<u8>>| match bytes {
            None => Some(String::new()),
            Some(bytes) => String::from_utf8(bytes).ok(),
        };
        let (old, new, binary) = match (text(old), text(new)) {
            (Some(old), Some(new)) => (old, new, false),
            _ => (String::new(), String::new(), true),
        };
        let hunks = diff::hunks(&old, &new, CONTEXT);
        let (added, removed) = diff::counts(&hunks);
        Self {
            path,
            kind,
            accepted: vec![true; hunks.len().max(1)],
            old,
            new,
            hunks,
            binary,
            added,
            removed,
            by_hand: false,
        }
    }

    pub fn accepted_all(&self) -> bool {
        self.accepted.iter().all(|accepted| *accepted)
    }

    pub fn rejected_all(&self) -> bool {
        self.accepted.iter().all(|accepted| !*accepted)
    }

    /// Accepts or rejects every hunk.
    pub fn set_all(&mut self, accepted: bool) {
        self.accepted.iter_mut().for_each(|a| *a = accepted);
    }

    /// None: apply as it is.
    pub fn decision(&self) -> Option<Decision> {
        if self.accepted_all() {
            None
        } else if self.binary || !self.accepted.iter().any(|a| *a) {
            Some(Decision::Revert(self.path.clone()))
        } else {
            let merged = diff::merge(&self.old, &self.new, CONTEXT, &self.accepted);
            Some(Decision::Write(self.path.clone(), merged))
        }
    }
}

/// What finished in the background.
#[derive(Debug)]
pub enum Finished {
    /// The changes are read: `files` is up to date.
    Loaded,
    /// Your own edits are a snapshot now. These files are ignored by git, so
    /// they'll never be applied.
    Stored(Vec<String>),
    /// Not applied: the sandbox isn't what you reviewed anymore.
    Changed,
    /// It didn't work; `message` says why.
    Failed,
    Applied(Applied),
    Discarded,
    Undone(Applied),
}

type Job<T> = oneshot::Receiver<Result<T, String>>;

/// The panel's state, per task.
#[derive(Default)]
pub struct Review {
    pub files: Vec<FileChange>,
    /// The file shown, by path.
    pub selected: Option<String>,
    /// The last thing that happened, and whether it went well.
    pub message: Option<(String, bool)>,
    /// The sandbox's snapshot that `files` shows.
    revision: Option<String>,
    loading: Option<Job<(String, Vec<FileChange>)>>,
    working: Option<Job<Finished>>,
    /// `working` writes to your project or removes the sandbox.
    settling: bool,
    /// Files you saved in the sandbox, from its top folder: not a snapshot
    /// yet.
    due: Vec<String>,
}

impl Review {
    pub fn busy(&self) -> bool {
        self.loading.is_some() || self.working.is_some()
    }

    /// Something is still being read or written, or will be in a moment.
    pub fn unsettled(&self) -> bool {
        self.busy() || !self.due.is_empty()
    }

    /// The changes are being applied, discarded or taken back.
    pub fn settling(&self) -> bool {
        self.settling && self.working.is_some()
    }

    /// Notes a file you saved yourself; [`Review::store`] does the rest.
    pub fn saved_by_hand(&mut self, path: &str) {
        if !self.due.iter().any(|due| due == path) {
            self.due.push(path.to_string());
        }
    }

    /// Saves your own edits as a snapshot, apart from the agent's.
    pub fn store(&mut self, sandbox: &Sandbox, runtime: &Handle) {
        if self.due.is_empty() || self.working.is_some() {
            return;
        }
        let (sandbox, files) = (sandbox.clone(), std::mem::take(&mut self.due));
        self.settling = false;
        self.working = Some(background(runtime, move || {
            Ok(Finished::Stored(sandbox.save_by_hand(&files)?))
        }));
    }

    /// The same, at once: the window is closing.
    pub fn store_now(&mut self, sandbox: &Sandbox) {
        let files = std::mem::take(&mut self.due);
        if !files.is_empty()
            && let Err(error) = sandbox.save_by_hand(&files)
        {
            tracing::warn!(%error, "your edits have no snapshot of their own");
        }
    }

    /// Lines added and removed, in all the files.
    pub fn totals(&self) -> (usize, usize) {
        self.files.iter().fold((0, 0), |(added, removed), file| {
            (added + file.added, removed + file.removed)
        })
    }

    /// Reads the sandbox's changes again, in the background (git is slow
    /// enough on Windows that a frame would stutter).
    pub fn reload(&mut self, sandbox: &Sandbox, runtime: &Handle) {
        let sandbox = sandbox.clone();
        self.loading = Some(background(runtime, move || load(&sandbox)));
    }

    /// The demo's one change, with no sandbox behind it.
    pub fn load_demo(&mut self) {
        let (old, new) = (crate::demo::OLD.as_bytes(), crate::demo::NEW.as_bytes());
        self.files = vec![FileChange::new(
            crate::demo::PATH.to_string(),
            ChangeKind::Modified,
            Some(old.to_vec()),
            Some(new.to_vec()),
        )];
        self.selected = Some(crate::demo::PATH.to_string());
    }

    /// Applies what you accepted, if the sandbox is still as you reviewed it:
    /// taking out a rejected part writes the file as it was then, which must
    /// not undo an edit made since.
    pub fn apply(&mut self, sandbox: &Sandbox, servers: &RunningServers, runtime: &Handle) {
        let decisions: Vec<Decision> = self.files.iter().filter_map(FileChange::decision).collect();
        let (sandbox, seen) = (sandbox.clone(), self.revision.clone());
        let (servers, handle) = (servers.clone(), runtime.clone());
        self.settling = true;
        self.working = Some(background(runtime, move || {
            // Applying removes the sandbox: nothing may work in it then.
            handle.block_on(servers.close_in(&sandbox.project()));
            // Edits from outside the window (a shell, another editor) become
            // a snapshot too, so comparing revisions is enough.
            sandbox.snapshot("Last changes")?;
            if seen != Some(sandbox.checkpoint()?) {
                return Ok(Finished::Changed);
            }
            settle(&sandbox, &decisions)?;
            Ok(Finished::Applied(sandbox.apply()?))
        }));
    }

    /// Applies what was chosen on a phone, which reviewed the sandbox as it
    /// was at `revision`: each changed file's path, and which of its parts
    /// to keep. `done` hears whether it worked, from another thread.
    pub fn apply_chosen(
        &mut self,
        sandbox: &Sandbox,
        servers: &RunningServers,
        runtime: &Handle,
        (revision, chosen): (String, Vec<(String, Vec<bool>)>),
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let (sandbox, servers, handle) = (sandbox.clone(), servers.clone(), runtime.clone());
        self.settling = true;
        self.working = Some(background(runtime, move || {
            let work = || {
                handle.block_on(servers.close_in(&sandbox.project()));
                sandbox.snapshot("Last changes")?;
                let (now, mut files) = load(&sandbox)?;
                if now != revision || !choose(&mut files, chosen) {
                    return Ok(Finished::Changed);
                }
                let decisions: Vec<_> = files.iter().filter_map(FileChange::decision).collect();
                settle(&sandbox, &decisions)?;
                Ok(Finished::Applied(sandbox.apply()?))
            };
            let result: Result<Finished, SandboxError> = work();
            done(match &result {
                Ok(Finished::Changed) => {
                    Err("Its changes aren't what you reviewed any more: look at them again.".into())
                }
                Ok(_) => Ok(()),
                Err(error) => Err(error.to_string()),
            });
            result
        }));
    }

    pub fn discard(&mut self, sandbox: &Sandbox, servers: &RunningServers, runtime: &Handle) {
        let sandbox = sandbox.clone();
        let (servers, handle) = (servers.clone(), runtime.clone());
        self.settling = true;
        self.working = Some(background(runtime, move || {
            handle.block_on(servers.close_in(&sandbox.project()));
            sandbox.discard()?;
            Ok(Finished::Discarded)
        }));
    }

    /// Takes back the last apply in `project` (`anvil undo`).
    pub fn undo(&mut self, project: PathBuf, runtime: &Handle) {
        self.settling = true;
        self.working = Some(background(runtime, move || {
            Ok(Finished::Undone(undo_apply(&project)?))
        }));
    }

    /// Picks up finished background work.
    pub fn poll(&mut self) -> Option<Finished> {
        if let Some(files) = take(&mut self.loading) {
            match files {
                Ok((revision, mut files)) => {
                    self.revision = Some(revision);
                    for path in carry(&self.files, &mut files) {
                        let text = format!(
                            "{path} changed where you had rejected a part. Check it again."
                        );
                        self.message = Some((text, false));
                    }
                    let keep = self.selected.take();
                    self.selected = keep
                        .filter(|path| files.iter().any(|file| &file.path == path))
                        .or_else(|| files.first().map(|file| file.path.clone()));
                    self.files = files;
                    return Some(Finished::Loaded);
                }
                Err(error) => self.message = Some((error, false)),
            }
        }
        match take(&mut self.working)? {
            Ok(finished) => {
                match &finished {
                    Finished::Loaded | Finished::Stored(_) | Finished::Failed => {
                        return Some(finished);
                    }
                    Finished::Changed => {
                        self.message = Some((describe(&finished), false));
                        return Some(finished);
                    }
                    Finished::Undone(_) => {}
                    Finished::Applied(_) | Finished::Discarded => {
                        self.files.clear();
                        self.selected = None;
                    }
                }
                self.message = Some((describe(&finished), true));
                Some(finished)
            }
            Err(error) => {
                self.message = Some((error, false));
                Some(Finished::Failed)
            }
        }
    }
}

/// Runs `work` on a blocking thread; the result arrives on the receiver.
fn background<T: Send + 'static>(
    runtime: &Handle,
    work: impl FnOnce() -> Result<T, SandboxError> + Send + 'static,
) -> Job<T> {
    let (done, job) = oneshot::channel();
    runtime.spawn_blocking(move || {
        let _ = done.send(work().map_err(|error| error.to_string()));
    });
    job
}

/// The result of a job, once it's there.
fn take<T>(job: &mut Option<Job<T>>) -> Option<Result<T, String>> {
    let result = match job.as_mut()?.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Closed) => Err("the work stopped unexpectedly".to_string()),
    };
    *job = None;
    Some(result)
}

/// Moves your Keep and Reject choices over to the files as they are now: a
/// part that still changes the same lines keeps its choice. Returns the files
/// where a part you had rejected isn't there anymore.
fn carry(before: &[FileChange], now: &mut [FileChange]) -> Vec<String> {
    // What a part does, wherever it is in the file by now.
    let lines = |hunk: &Hunk| -> Vec<(Kind, String)> {
        let changed = hunk.lines.iter().filter(|line| line.kind != Kind::Same);
        changed.map(|line| (line.kind, line.text.clone())).collect()
    };
    let mut lost = Vec::new();
    for file in now {
        let before = before.iter().find(|before| before.path == file.path);
        let Some(before) = before.filter(|before| !before.accepted_all()) else {
            continue;
        };
        if file.hunks.is_empty() && before.hunks.is_empty() {
            file.accepted.clone_from(&before.accepted);
            continue;
        }
        let parts = before.hunks.iter().map(lines);
        let mut parts: Vec<_> = parts.zip(before.accepted.iter().copied()).collect();
        for (hunk, accepted) in file.hunks.iter().zip(&mut file.accepted) {
            let hunk = lines(hunk);
            if let Some(at) = parts.iter().position(|(part, _)| *part == hunk) {
                *accepted = parts.remove(at).1;
            }
        }
        // Gone because it was taken out, as you asked, isn't lost.
        let settled = diff::merge(&before.old, &before.new, CONTEXT, &before.accepted);
        if parts.iter().any(|(_, accepted)| !accepted) && file.new != settled {
            lost.push(file.path.clone());
        }
    }
    lost
}

/// Puts choices made elsewhere on the files. False: they were made for other
/// changes than these.
fn choose(files: &mut [FileChange], chosen: Vec<(String, Vec<bool>)>) -> bool {
    if files.len() != chosen.len() {
        return false;
    }
    chosen.into_iter().all(|(path, kept)| {
        let file = files.iter_mut().find(|file| file.path == path);
        file.filter(|file| file.accepted.len() == kept.len())
            .map(|file| file.accepted = kept)
            .is_some()
    })
}

/// What the sandbox changed, file by file, as the panel shows it, and the
/// snapshot that is. The choices made in `before` stay.
pub fn changed_files(
    sandbox: &Sandbox,
    before: &[FileChange],
) -> Result<(String, Vec<FileChange>), SandboxError> {
    let (revision, mut files) = load(sandbox)?;
    carry(before, &mut files);
    Ok((revision, files))
}

/// Each changed file, before and after.
fn load(sandbox: &Sandbox) -> Result<(String, Vec<FileChange>), SandboxError> {
    let revision = sandbox.checkpoint()?;
    let by_hand = sandbox.by_hand(None)?;
    let files: Result<_, SandboxError> = sandbox
        .changes()?
        .into_iter()
        .map(|change| {
            let old = match change.kind {
                ChangeKind::Added => None,
                _ => Some(sandbox.original(&change.path)?),
            };
            let new = match change.kind {
                ChangeKind::Deleted => None,
                _ => Some(sandbox.saved(&change.path)?),
            };
            let mut file = FileChange::new(change.path, change.kind, old, new);
            file.by_hand = by_hand.contains(&file.path);
            Ok(file)
        })
        .collect();
    Ok((revision, files?))
}

/// Edits the sandbox back where you rejected something, and saves that.
fn settle(sandbox: &Sandbox, decisions: &[Decision]) -> Result<(), SandboxError> {
    if decisions.is_empty() {
        return Ok(());
    }
    for decision in decisions {
        match decision {
            Decision::Revert(path) => sandbox.revert(path)?,
            Decision::Write(path, text) => sandbox.write(path, text.as_bytes())?,
        }
    }
    sandbox.snapshot("review: the changes you rejected")?;
    Ok(())
}

fn describe(finished: &Finished) -> String {
    match finished {
        Finished::Loaded | Finished::Stored(_) | Finished::Failed => String::new(),
        Finished::Changed => {
            "The sandbox changed since you last looked. Check the changes, then apply again."
                .to_string()
        }
        Finished::Applied(applied) if applied.changes.is_empty() => {
            "Nothing was left to apply; the sandbox is gone.".to_string()
        }
        Finished::Applied(applied) => format!(
            "Applied {} to your project. Undo apply takes that back.",
            files(applied.changes.len())
        ),
        Finished::Discarded => "Thrown away.".to_string(),
        Finished::Undone(applied) => {
            format!(
                "Took back {}: your project is as it was.",
                files(applied.changes.len())
            )
        }
    }
}

/// "1 file", "3 files".
fn files(count: usize) -> String {
    match count {
        1 => "1 file".to_string(),
        _ => format!("{count} files"),
    }
}

/// What the panel asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Reload,
    Apply,
    Discard,
    Undo,
    /// Shows the chosen file in the Files tab.
    Open,
}

/// Where the task stands: what the panel offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub running: bool,
    /// The run has ended, and there's a sandbox to apply.
    pub can_apply: bool,
    /// The last apply can be taken back.
    pub can_undo: bool,
    /// You applied or discarded the changes.
    pub settled: bool,
    pub no_sandbox: bool,
    /// The agent edited at least one file.
    pub edited: bool,
}

/// Draws the tab: the files, the chosen file's diff, and Apply at the bottom.
/// `split`: the diff side by side.
pub fn panel(ui: &mut Ui, review: &mut Review, state: State, split: &mut bool) -> Option<Request> {
    let t = theme::of(ui);
    let mut request = None;
    if state.can_apply || state.can_undo || !review.files.is_empty() {
        egui::Panel::bottom("changes-footer")
            .exact_size(60.0)
            .frame(Frame::new().fill(t.bg).inner_margin(Margin {
                left: 18,
                right: 14,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                if let Some(clicked) = footer(ui, review, state) {
                    request = Some(clicked);
                }
            });
    }

    ui.add_space(10.0);
    let gutter = Margin::symmetric(12, 0);
    if let Some((message, ok)) = &review.message {
        Frame::new().inner_margin(gutter).show(ui, |ui| {
            let tone = if *ok { Tone::Good } else { Tone::Bad };
            widgets::banner(ui, tone, message, false);
        });
        ui.add_space(8.0);
    }
    if review.files.is_empty() {
        empty(ui, review, state);
        return request;
    }
    Frame::new().inner_margin(gutter).show(ui, |ui| {
        let room = (ui.available_height() * 0.4).max(120.0);
        ScrollArea::vertical()
            .id_salt("files")
            .max_height(room)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for file in &mut review.files {
                    if file_row(ui, file, review.selected.as_deref() == Some(&file.path)) {
                        review.selected = Some(file.path.clone());
                    }
                }
            });
    });
    let Some(file) = review
        .selected
        .as_ref()
        .and_then(|path| review.files.iter_mut().find(|file| &file.path == path))
    else {
        return request;
    };
    ui.add_space(10.0);
    Frame::new()
        .inner_margin(Margin {
            left: 18,
            right: 12,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            // One line high, or the layout takes the whole panel.
            let size = egui::vec2(ui.available_width(), 28.0);
            let layout = Layout::right_to_left(Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                let views = [(false, "Unified", ""), (true, "Split", "Side by side")];
                widgets::segmented(ui, split, &views);
                if file.kind != ChangeKind::Deleted {
                    ui.add_space(2.0);
                    let open = widgets::icon_button(ui, Icon::FolderOpen, "Open in Files");
                    if open.on_hover_text("To read or edit it").clicked() {
                        request = Some(Request::Open);
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let path = RichText::new(&file.path)
                        .monospace()
                        .size(12.0)
                        .color(t.text_2);
                    ui.add(Label::new(path).truncate());
                });
            });
        });
    ui.add_space(8.0);
    Frame::new()
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 0,
            bottom: 12,
        })
        .show(ui, |ui| {
            if file.binary {
                let text = "A binary file: there's no text to compare.";
                ui.label(RichText::new(text).color(t.text_3));
            } else {
                diff_view(ui, file, *split);
            }
        });
    request
}

/// The panel without anything to review.
fn empty(ui: &mut Ui, review: &Review, state: State) {
    let t = theme::of(ui);
    let (title, text) = if state.no_sandbox && !state.edited {
        ("No changes", "Anvil hasn't edited any files in this chat.")
    } else if state.no_sandbox {
        (
            "No sandbox",
            "This task worked on your files directly: there's nothing to review here.",
        )
    } else if state.running {
        ("No changes yet", "The files the agent edits show up here.")
    } else if review.busy() {
        ("Loading…", "")
    } else if state.can_undo {
        ("Applied", "The changes are in your project.")
    } else if state.settled {
        ("Nothing left to review", "The sandbox is gone.")
    } else {
        (
            "Nothing to review",
            "This task left your files as they were.",
        )
    };
    ui.add_space(ui.available_height() * 0.28);
    ui.vertical_centered(|ui| {
        widgets::icon(ui, Icon::Panel, 28.0, t.border_strong);
        ui.add_space(10.0);
        ui.label(theme::semibold(title).size(14.0).color(t.text_2));
        ui.add_space(2.0);
        ui.set_max_width(260.0);
        ui.label(RichText::new(text).size(13.0).color(t.text_3));
    });
}

fn footer(ui: &mut Ui, review: &Review, state: State) -> Option<Request> {
    let t = theme::of(ui);
    let mut request = None;
    let ready = !review.busy();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if state.can_undo {
            let button = Button::new((widgets::atom(Icon::Undo, 14.0), "Undo apply"));
            if ui.add_enabled(ready, button).clicked() {
                request = Some(Request::Undo);
            }
        } else {
            let some = !review.files.is_empty();
            let all_rejected = some && review.files.iter().all(FileChange::rejected_all);
            let why = if all_rejected {
                "You rejected every change: discard them instead"
            } else if state.can_apply && !some {
                "There's nothing to apply"
            } else {
                "Wait for the run to end"
            };
            let apply = ui
                .add_enabled_ui(state.can_apply && some && !all_rejected && ready, |ui| {
                    widgets::primary_button(ui, "Apply to my project")
                })
                .inner
                .on_disabled_hover_text(why);
            if apply.clicked() {
                request = Some(Request::Apply);
            }
            let discard = ui
                .add_enabled(state.can_apply && ready, Button::new("Discard"))
                .on_hover_text("Throw the sandbox away, changes and all");
            if discard.clicked() {
                request = Some(Request::Discard);
            }
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let rejected = review
                .files
                .iter()
                .flat_map(|file| &file.accepted)
                .filter(|accepted| !**accepted)
                .count();
            let text = match (state.running, rejected) {
                (true, _) => "Apply when the run ends".to_string(),
                (false, 0) => String::new(),
                (false, _) if state.can_undo => String::new(),
                (false, 1) => "1 rejected part stays out".to_string(),
                (false, n) => format!("{n} rejected parts stay out"),
            };
            let text = RichText::new(text).size(12.5).color(t.text_3);
            ui.add(Label::new(text).truncate());
        });
    });
    request
}

/// A changed file: keep all of it or none, its kind, its counts. True if
/// clicked (to see its diff).
fn file_row(ui: &mut Ui, file: &mut FileChange, selected: bool) -> bool {
    let t = theme::of(ui);
    let (path, kind, added, removed) = (file.path.clone(), file.kind, file.added, file.removed);
    let by_hand = file.by_hand;
    let (row, toggled) = widgets::row(ui, selected, 34.0, &path, |ui| {
        ui.spacing_mut().item_spacing.x = 9.0;
        let kept = file.accepted.iter().filter(|accepted| **accepted).count();
        let toggled = checkbox(ui, kept, file.accepted.len());
        let (letter, color, word) = widgets::change(&t, kind);
        ui.label(theme::semibold(letter).size(11.0).color(color))
            .on_hover_text(word);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(format!("−{removed}")).size(12.0).color(t.bad));
            ui.label(RichText::new(format!("+{added}")).size(12.0).color(t.good));
            if by_hand {
                ui.add_space(2.0);
                widgets::icon(ui, Icon::Pencil, 13.0, t.info)
                    .on_hover_text("Has edits you made yourself");
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(widgets::path_text(ui, &path, 13.0)).truncate());
            });
        });
        toggled
    });
    if toggled {
        let all = file.accepted_all();
        file.set_all(!all);
    }
    row.clicked() && !toggled
}

/// The box in front of a file: all of it kept, some, or none. True if
/// clicked.
fn checkbox(ui: &mut Ui, kept: usize, of: usize) -> bool {
    let t = theme::of(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
    let name = if kept == of {
        "Reject this file"
    } else {
        "Keep this file"
    };
    widgets::name_widget(&response, egui::Role::CheckBox, name);
    let painter = ui.painter();
    if kept == 0 {
        let color = if response.hovered() {
            t.text_2
        } else {
            t.text_3
        };
        painter.rect_stroke(rect, 5.0, Stroke::new(1.5, color), StrokeKind::Inside);
    } else {
        let fill = if response.hovered() {
            t.accent_fill_hover
        } else {
            t.accent_fill
        };
        painter.rect_filled(rect, 5.0, fill);
        let icon = if kept == of { Icon::Check } else { Icon::Minus };
        widgets::paint_icon(painter, rect.shrink(3.0), icon, egui::Color32::WHITE);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            6.0,
            Stroke::new(1.5, t.accent),
            StrokeKind::Inside,
        );
    }
    response.on_hover_text(name).clicked()
}

/// One row of the diff view.
enum Row {
    Header(usize),
    Split(Option<Line>, Option<Line>, usize),
    /// A line, and the one it replaced (or that replaced it).
    Unified(Line, Option<String>, usize),
}

/// The file's hunks in a box, each with a Keep/Reject switch. Every row has
/// the same height, so `show_rows` draws only the visible ones.
fn diff_view(ui: &mut Ui, file: &mut FileChange, split: bool) {
    let t = theme::of(ui);
    let mut rows = Vec::new();
    for (index, hunk) in file.hunks.iter().enumerate() {
        rows.push(Row::Header(index));
        if split {
            for (left, right) in diff::side_by_side(hunk) {
                rows.push(Row::Split(left, right, index));
            }
        } else {
            for (line, other) in diff::unified(hunk) {
                rows.push(Row::Unified(line, other, index));
            }
        }
    }
    let font = FontId::monospace(12.5);
    let height = ui.fonts_mut(|fonts| fonts.row_height(&font)).ceil() + 5.0;
    // Before the scroll area: it counts the space between rows too.
    ui.spacing_mut().item_spacing.y = 0.0;
    let full = ui.available_rect_before_wrap();
    let outline = ui.painter().add(egui::Shape::Noop);
    let shown = ScrollArea::vertical()
        .id_salt(("diff", &file.path))
        .max_height(full.height())
        .auto_shrink([false, true])
        .show_rows(ui, height, rows.len(), |ui, range| {
            for row in &rows[range] {
                let size = egui::vec2(ui.available_width(), height);
                let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                match row {
                    Row::Header(index) => hunk_header(ui, rect, file, *index),
                    Row::Split(left, right, index) => {
                        let faded = !file.accepted[*index];
                        let half = egui::vec2(rect.width() / 2.0, height);
                        let sides = [
                            (left, right, rect.min),
                            (right, left, rect.min + egui::vec2(half.x, 0.0)),
                        ];
                        for (line, other, at) in sides {
                            if let Some(line) = line {
                                let other = other.as_ref().map(|line| line.text.as_str());
                                let rect = egui::Rect::from_min_size(at, half);
                                diff_line(ui, rect, line, other, &font, faded, split);
                            }
                        }
                        ui.painter().vline(
                            rect.center().x,
                            rect.y_range(),
                            Stroke::new(1.0, t.border),
                        );
                        hover_lines(response, [left, right]);
                    }
                    Row::Unified(line, other, index) => {
                        let faded = !file.accepted[*index];
                        diff_line(ui, rect, line, other.as_deref(), &font, faded, split);
                        hover_lines(response, [&Some(line.clone()), &None]);
                    }
                }
            }
        });
    // The box around what's drawn, under it.
    let mut rect = full;
    rect.set_height(shown.content_size.y.min(full.height()).max(height));
    ui.painter().set(
        outline,
        egui::epaint::RectShape::new(
            rect,
            8.0,
            t.code,
            Stroke::new(1.0, t.border),
            StrokeKind::Outside,
        ),
    );
}

/// The whole lines, for the ones too long for the panel.
fn hover_lines(response: egui::Response, lines: [&Option<Line>; 2]) {
    let long = lines
        .iter()
        .filter_map(|line| line.as_ref())
        .any(|line| line.text.chars().count() > 40);
    if long {
        response.on_hover_ui(|ui| {
            for line in lines.into_iter().flatten() {
                ui.label(RichText::new(&line.text).monospace());
            }
        });
    }
}

fn hunk_header(ui: &mut Ui, rect: egui::Rect, file: &mut FileChange, index: usize) {
    let t = theme::of(ui);
    ui.painter().rect_filled(rect, 0.0, t.surface);
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, t.border));
    let first = file.hunks[index].lines.first();
    let at = first.and_then(|line| line.new.or(line.old)).unwrap_or(1);
    widgets::at(ui, rect.shrink2(egui::vec2(12.0, 0.0)), |ui| {
        ui.spacing_mut().interact_size.y = 18.0;
        ui.spacing_mut().button_padding.y = 0.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut keep = file.accepted[index];
            for (choice, name) in [(false, "Reject"), (true, "Keep")] {
                let on = keep == choice;
                let color = match (on, choice) {
                    (false, _) => t.text_3,
                    (true, true) => t.good,
                    (true, false) => t.bad,
                };
                let text = RichText::new(name).size(11.5).color(color);
                let button = Button::new(text)
                    .corner_radius(5)
                    .frame_when_inactive(on)
                    .fill(if on {
                        color.gamma_multiply(0.14)
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE);
                if ui.add(button).clicked() {
                    keep = choice;
                }
            }
            file.accepted[index] = keep;
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let text = format!("@@ line {at}");
                let text = RichText::new(text).monospace().size(11.5).color(t.text_3);
                ui.add(Label::new(text).truncate());
            });
        });
    });
}

/// A line of the diff: its numbers, its sign, its text with the changed part
/// marked.
fn diff_line(
    ui: &Ui,
    rect: egui::Rect,
    line: &Line,
    other: Option<&str>,
    font: &FontId,
    faded: bool,
    split: bool,
) {
    let t = theme::of(ui);
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let (fill, strong, sign, ink) = match line.kind {
        Kind::Removed => (t.removed, t.removed_strong, "−", t.bad),
        Kind::Added => (t.added, t.added_strong, "+", t.good),
        Kind::Same => (egui::Color32::TRANSPARENT, t.removed, " ", t.text_3),
    };
    let fade = |color: egui::Color32| {
        if faded {
            color.gamma_multiply(0.35)
        } else {
            color
        }
    };
    painter.rect_filled(rect, 0.0, fade(fill));

    // One number for a side of the split view, both in the unified one.
    let gutter = 34.0;
    let numbers: &[Option<usize>] = if split {
        &[line.old.or(line.new)]
    } else {
        &[line.old, line.new]
    };
    let mut x = rect.left();
    for number in numbers {
        if let Some(number) = number {
            painter.text(
                egui::pos2(x + gutter - 6.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                number,
                FontId::monospace(11.0),
                fade(t.text_3),
            );
        }
        x += gutter;
    }
    painter.text(
        egui::pos2(x + 2.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        sign,
        font.clone(),
        fade(ink),
    );
    x += 16.0;

    let text = line.text.replace('\t', "    ");
    let color = if line.kind == Kind::Same {
        t.text_2
    } else {
        t.text
    };
    let galley = painter.layout_no_wrap(text.clone(), font.clone(), fade(color));
    let top = rect.center().y - galley.size().y / 2.0;
    // What changed inside the line, against its replacement.
    if let Some(other) = other
        && line.kind != Kind::Same
        && !faded
    {
        for (from, to) in diff::changed_parts(&text, &other.replace('\t', "    ")) {
            let left = x + galley.pos_from_cursor(CCursor::new(from)).left();
            let right = x + galley.pos_from_cursor(CCursor::new(to)).left();
            let part = egui::Rect::from_min_max(
                egui::pos2(left, rect.top() + 2.0),
                egui::pos2(right, rect.bottom() - 2.0),
            );
            painter.rect_filled(part, 3.0, strong);
        }
    }
    painter.galley(egui::pos2(x, top), galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(old: &str, new: &str) -> FileChange {
        FileChange::new(
            "f.txt".into(),
            ChangeKind::Modified,
            Some(old.as_bytes().to_vec()),
            Some(new.as_bytes().to_vec()),
        )
    }

    const OLD: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";

    #[test]
    fn decisions_follow_what_you_accepted() {
        // Lines 2 and 11 change. Whole lines: `replace("2\n", ..)` would hit 12 too.
        let two = OLD.replacen("\n2\n", "\ntwo\n", 1);
        let new = two.replacen("\n11\n", "\neleven\n", 1);
        let mut file = change(OLD, &new);
        assert_eq!(file.hunks.len(), 2);
        assert_eq!((file.added, file.removed), (2, 2));
        assert_eq!(file.decision(), None);

        file.accepted[1] = false;
        assert!(!file.rejected_all());
        assert_eq!(file.decision(), Some(Decision::Write("f.txt".into(), two)));
        file.set_all(false);
        assert_eq!(file.decision(), Some(Decision::Revert("f.txt".into())));
        assert!(file.rejected_all());
    }

    #[test]
    fn choices_stay_when_the_files_are_read_again() {
        let new = OLD
            .replacen("\n2\n", "\ntwo\n", 1)
            .replacen("\n11\n", "\neleven\n", 1);
        let mut before = change(OLD, &new);
        before.accepted = vec![false, true];
        // You added a line at the top: both parts moved down.
        let mut now = [change(&format!("0\n{OLD}"), &format!("0\n{new}"))];
        assert!(carry(std::slice::from_ref(&before), &mut now).is_empty());
        assert_eq!(now[0].accepted, [false, true]);
        // You changed the rejected part itself: it's kept again, and you hear
        // about it.
        let mut now = [change(OLD, &new.replacen("two", "TWO", 1))];
        assert_eq!(carry(std::slice::from_ref(&before), &mut now), ["f.txt"]);
        assert_eq!(now[0].accepted, [true, true]);
        // It was taken out, and the rest couldn't be applied: nothing to say.
        let mut now = [change(OLD, &OLD.replacen("\n11\n", "\neleven\n", 1))];
        assert!(carry(std::slice::from_ref(&before), &mut now).is_empty());
    }

    #[test]
    fn a_binary_file_is_all_or_nothing() {
        let mut file = FileChange::new(
            "logo.png".into(),
            ChangeKind::Modified,
            Some(vec![0xff, 0xfe, 0x00]),
            Some(vec![0xff, 0x00]),
        );
        assert!(file.binary);
        assert_eq!(file.accepted, [true]);
        file.set_all(false);
        assert_eq!(file.decision(), Some(Decision::Revert("logo.png".into())));
    }

    #[test]
    fn an_added_file_counts_every_line() {
        let file = FileChange::new(
            "new.txt".into(),
            ChangeKind::Added,
            None,
            Some(b"a\nb\n".to_vec()),
        );
        assert_eq!((file.added, file.removed), (2, 0));
    }
}
