//! The Changes panel: what a task changed, file by file and side by side.
//! You accept or reject each hunk (or a whole file), then apply the rest to
//! your project.
//!
//! Rejecting doesn't touch your project: it edits the sandbox back (the old
//! lines of a rejected hunk, or the file's old version), saves that as one
//! more snapshot, and then the sandbox is applied as in Milestone 7. So the
//! same checks protect your files, and `anvil undo` still works.

use std::path::PathBuf;

use anvil_agent::Sandbox;
use anvil_sandbox::{Applied, ChangeKind, SandboxError, undo_apply};
use eframe::egui::{self, RichText, Sense, Ui};
use tokio::runtime::Handle;
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::diff::{self, Hunk, Kind, Line};
use crate::theme;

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
        }
    }

    pub fn accepted_all(&self) -> bool {
        self.accepted.iter().all(|accepted| *accepted)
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
    loading: Option<Job<Vec<FileChange>>>,
    working: Option<Job<Finished>>,
}

impl Review {
    pub fn busy(&self) -> bool {
        self.loading.is_some() || self.working.is_some()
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

    /// Applies what you accepted.
    pub fn apply(&mut self, sandbox: &Sandbox, runtime: &Handle) {
        let decisions: Vec<Decision> = self.files.iter().filter_map(FileChange::decision).collect();
        let sandbox = sandbox.clone();
        self.working = Some(background(runtime, move || {
            settle(&sandbox, &decisions)?;
            Ok(Finished::Applied(sandbox.apply()?))
        }));
    }

    pub fn discard(&mut self, sandbox: &Sandbox, runtime: &Handle) {
        let sandbox = sandbox.clone();
        self.working = Some(background(runtime, move || {
            sandbox.discard()?;
            Ok(Finished::Discarded)
        }));
    }

    /// Takes back the last apply in `project` (`anvil undo`).
    pub fn undo(&mut self, project: PathBuf, runtime: &Handle) {
        self.working = Some(background(runtime, move || {
            Ok(Finished::Undone(undo_apply(&project)?))
        }));
    }

    /// Picks up finished background work.
    pub fn poll(&mut self) -> Option<Finished> {
        if let Some(files) = take(&mut self.loading) {
            match files {
                Ok(files) => {
                    let keep = self.selected.take();
                    self.selected = keep
                        .filter(|path| files.iter().any(|file| &file.path == path))
                        .or_else(|| files.first().map(|file| file.path.clone()));
                    self.files = files;
                }
                Err(error) => self.message = Some((error, false)),
            }
        }
        match take(&mut self.working)? {
            Ok(finished) => {
                self.message = Some((describe(&finished), true));
                if !matches!(finished, Finished::Undone(_)) {
                    self.files.clear();
                    self.selected = None;
                }
                Some(finished)
            }
            Err(error) => {
                self.message = Some((error, false));
                None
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

/// Each changed file, before and after.
fn load(sandbox: &Sandbox) -> Result<Vec<FileChange>, SandboxError> {
    sandbox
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
            Ok(FileChange::new(change.path, change.kind, old, new))
        })
        .collect()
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
        Finished::Applied(applied) if applied.changes.is_empty() => {
            "Nothing was left to apply; the sandbox is gone.".to_string()
        }
        Finished::Applied(applied) => format!(
            "Applied {} to your project. Undo takes them back.",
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
}

/// Draws the panel. `can_apply`: the run has ended and there's a sandbox.
pub fn panel(
    ui: &mut Ui,
    review: &mut Review,
    can_apply: bool,
    can_undo: bool,
    no_sandbox: bool,
) -> Option<Request> {
    let mut request = None;
    let dark = ui.visuals().dark_mode;
    ui.horizontal(|ui| {
        ui.heading("Changes");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if review.busy() {
                ui.spinner();
            } else if crate::view::icon_button(ui, "⟳", "Reload the changes").clicked() {
                request = Some(Request::Reload);
            }
        });
    });
    if no_sandbox {
        ui.label(
            RichText::new("No sandbox: this task's edits went straight to your files.").weak(),
        );
        return request;
    }
    if let Some((message, ok)) = &review.message {
        let color = if *ok {
            theme::good(dark)
        } else {
            theme::bad(dark)
        };
        ui.label(RichText::new(message).color(color));
    }

    // The files, each with its counts and an accept-all/reject-all toggle.
    for file in &mut review.files {
        ui.horizontal(|ui| {
            let accepted = file.accepted_all();
            let (mark, name) = if accepted {
                ("✔", "Reject this file")
            } else {
                ("✖", "Accept this file")
            };
            if crate::view::icon_button(ui, mark, name).clicked() {
                file.set_all(!accepted);
            }
            let kind = match file.kind {
                ChangeKind::Added => "A",
                ChangeKind::Modified => "M",
                ChangeKind::Deleted => "D",
            };
            let selected = review.selected.as_deref() == Some(file.path.as_str());
            let label = format!("{kind} {}", file.path);
            if ui.selectable_label(selected, label).clicked() {
                review.selected = Some(file.path.clone());
            }
            ui.label(RichText::new(format!("+{}", file.added)).color(theme::good(dark)));
            ui.label(RichText::new(format!("−{}", file.removed)).color(theme::bad(dark)));
        });
    }
    if review.files.is_empty() && !review.busy() {
        ui.label(RichText::new("Nothing to review.").weak());
    }

    ui.horizontal(|ui| {
        let some = !review.files.is_empty();
        let apply = ui
            .add_enabled(
                can_apply && some && !review.busy(),
                egui::Button::new("Apply to my project"),
            )
            .on_disabled_hover_text("Wait for the run to end");
        if apply.clicked() {
            request = Some(Request::Apply);
        }
        if ui
            .add_enabled(can_apply && !review.busy(), egui::Button::new("Discard"))
            .on_hover_text("Throw the sandbox away, changes and all")
            .clicked()
        {
            request = Some(Request::Discard);
        }
        if can_undo
            && ui
                .add_enabled(!review.busy(), egui::Button::new("Undo apply"))
                .clicked()
        {
            request = Some(Request::Undo);
        }
    });
    ui.separator();

    let Some(file) = review
        .selected
        .as_ref()
        .and_then(|path| review.files.iter_mut().find(|file| &file.path == path))
    else {
        return request;
    };
    if file.binary {
        ui.label(RichText::new("A binary file: no text to compare.").weak());
        return request;
    }
    side_by_side(ui, file, dark);
    request
}

/// One row of the diff view.
enum Row {
    Header(usize),
    Lines(Option<Line>, Option<Line>, usize),
}

/// The selected file's hunks, side by side. Every row has the same height,
/// so `show_rows` draws only the visible ones.
fn side_by_side(ui: &mut Ui, file: &mut FileChange, dark: bool) {
    let mut rows = Vec::new();
    for (index, hunk) in file.hunks.iter().enumerate() {
        rows.push(Row::Header(index));
        for (left, right) in diff::side_by_side(hunk) {
            rows.push(Row::Lines(left, right, index));
        }
    }
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let height = ui.fonts_mut(|fonts| fonts.row_height(&font)) + 4.0;
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
        ui,
        height,
        rows.len(),
        |ui, range| {
            for row in &rows[range] {
                let width = ui.available_width();
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
                match row {
                    Row::Header(index) => {
                        let accepted = file.accepted[*index];
                        ui.painter()
                            .rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
                        let first = file.hunks[*index].lines.first();
                        let at = first.and_then(|line| line.new.or(line.old)).unwrap_or(1);
                        ui.painter().text(
                            rect.left_center() + egui::vec2(6.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("Hunk {} · line {at}", index + 1),
                            font.clone(),
                            ui.visuals().weak_text_color(),
                        );
                        let button = egui::Rect::from_min_size(
                            rect.right_top() - egui::vec2(80.0, 0.0),
                            egui::vec2(80.0, height),
                        );
                        let label = if accepted { "Reject" } else { "Accept" };
                        if ui.put(button, egui::Button::new(label).small()).clicked() {
                            file.accepted[*index] = !accepted;
                        }
                    }
                    Row::Lines(left, right, index) => {
                        let rejected = !file.accepted[*index];
                        let half = rect.width() / 2.0;
                        let left_rect =
                            egui::Rect::from_min_size(rect.min, egui::vec2(half, height));
                        let right_rect = egui::Rect::from_min_size(
                            rect.min + egui::vec2(half, 0.0),
                            egui::vec2(half, height),
                        );
                        cell(ui, left_rect, left.as_ref(), &font, dark, rejected);
                        cell(ui, right_rect, right.as_ref(), &font, dark, rejected);
                        // The whole lines, for the ones too long for their half.
                        response.on_hover_ui(|ui| {
                            for line in [left, right].into_iter().flatten() {
                                ui.label(RichText::new(&line.text).monospace());
                            }
                        });
                    }
                }
            }
        },
    );
}

/// One side of a diff row: the line number and the text, on its color.
fn cell(
    ui: &Ui,
    rect: egui::Rect,
    line: Option<&Line>,
    font: &egui::FontId,
    dark: bool,
    rejected: bool,
) {
    let Some(line) = line else {
        return;
    };
    let fill = match line.kind {
        Kind::Removed => Some(theme::removed_fill(dark)),
        Kind::Added => Some(theme::added_fill(dark)),
        Kind::Same => None,
    };
    let painter = ui.painter().with_clip_rect(rect);
    if let Some(fill) = fill {
        // A rejected hunk is faded: it won't be applied.
        let fill = if rejected {
            fill.linear_multiply(0.35)
        } else {
            fill
        };
        painter.rect_filled(rect, 0.0, fill);
    }
    let number = line
        .old
        .or(line.new)
        .map_or(String::new(), |n| n.to_string());
    let weak = ui.visuals().weak_text_color();
    painter.text(
        rect.left_center() + egui::vec2(4.0, 0.0),
        egui::Align2::LEFT_CENTER,
        number,
        font.clone(),
        weak,
    );
    let color = if rejected {
        weak
    } else {
        ui.visuals().text_color()
    };
    painter.text(
        rect.left_center() + egui::vec2(44.0, 0.0),
        egui::Align2::LEFT_CENTER,
        line.text.replace('\t', "    "),
        font.clone(),
        color,
    );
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
        assert_eq!(file.decision(), Some(Decision::Write("f.txt".into(), two)));
        file.set_all(false);
        assert_eq!(file.decision(), Some(Decision::Revert("f.txt".into())));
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
