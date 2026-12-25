//! Your documents: the folders the assistant may search, in Settings.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anvil_agent::DocumentsStatus;
use egui::{Align, Label, Layout, RichText, ScrollArea, Ui};

use super::App;
use crate::theme;
use crate::widgets::{self, Icon};

impl App {
    /// The folders, how far Anvil is with them, and what it couldn't read.
    pub(super) fn documents_settings(&mut self, ui: &mut Ui) {
        let Some(library) = self.documents.clone() else {
            return;
        };
        let t = theme::of(ui);
        widgets::section(ui, "Your documents");
        ui.add_space(6.0);
        let help = "Anvil looks in these folders when you ask about something in them, and says \
                    which file it's from. It reads PDF, Word, PowerPoint, OpenDocument, web pages, \
                    Markdown and text. The copy it searches stays on this computer, and goes when \
                    you remove the folder.";
        ui.add(Label::new(RichText::new(help).size(12.5).color(t.text_2)).wrap());
        ui.add_space(8.0);
        let mut folders = self.prefs.documents.clone();
        folders.retain(|folder| {
            let mut keep = true;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let forget = format!("Remove {}", name(folder));
                    if widgets::icon_button(ui, Icon::Trash, &forget).clicked() {
                        keep = false;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        widgets::icon(ui, Icon::Folder, 14.0, t.text_3);
                        ui.add(Label::new(folder.display().to_string()).truncate());
                    });
                });
            });
            keep
        });
        let status = library.status();
        if !folders.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(progress(&status)).size(12.5).color(t.text_2));
            if status.reading.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            if let Some(error) = &status.error {
                let text = format!("Anvil couldn't keep up with your documents: {error}");
                ui.add(Label::new(RichText::new(text).size(12.5).color(t.bad)).wrap());
            }
            if !status.waiting.is_empty() {
                let text = elsewhere(status.waiting.len());
                ui.add(Label::new(RichText::new(text).size(12.5).color(t.text_2)).wrap());
            }
            problems(ui, &status.problems);
        }
        ui.add_space(6.0);
        if ui.button("Add a folder…").clicked()
            && let Some(folder) = rfd::FileDialog::new()
                .set_title("A folder with your documents")
                .pick_folder()
        {
            add(&mut folders, folder);
        }
        if folders != self.prefs.documents {
            library.set_folders(&folders);
            self.prefs.documents = folders;
        }
    }
}

/// One more folder: not twice, and not the ones inside it as well.
fn add(folders: &mut Vec<PathBuf>, new: PathBuf) {
    if folders.iter().any(|folder| new.starts_with(folder)) {
        return;
    }
    folders.retain(|folder| !folder.starts_with(&new));
    folders.push(new);
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn progress(status: &DocumentsStatus) -> String {
    let count = |count: usize| match count {
        1 => "1 document".to_string(),
        count => format!("{count} documents"),
    };
    match status.reading {
        Some((done, all)) => format!(
            "Reading {} of {all}. You can ask about the ones it has read.",
            done + 1
        ),
        None if status.files == 0 => "No documents found in there yet.".into(),
        None => format!("{} to ask about.", count(status.files)),
    }
}

/// The ones that aren't on this Mac now.
fn elsewhere(count: usize) -> String {
    let what = match count {
        1 => "1 more is only in iCloud, or another app's cloud".to_string(),
        count => format!("{count} more are only in iCloud, or another app's cloud"),
    };
    format!("{what}. Anvil reads what you download: in Finder, right-click, Download Now.")
}

/// The files that couldn't be read, once you want to see them.
fn problems(ui: &mut Ui, problems: &[(PathBuf, String)]) {
    if problems.is_empty() {
        return;
    }
    let title = match problems.len() {
        1 => "1 file couldn't be read".to_string(),
        count => format!("{count} files couldn't be read"),
    };
    let t = theme::of(ui);
    egui::CollapsingHeader::new(RichText::new(title).size(12.5).color(t.text_2))
        .id_salt("documents that couldn't be read")
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("documents that couldn't be read, all")
                .max_height(160.0)
                .show(ui, |ui| {
                    for (path, why) in problems {
                        let text = format!("{}: {why}", name(path));
                        let line = Label::new(RichText::new(text).size(12.5)).wrap();
                        ui.add(line).on_hover_text(path.display().to_string());
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_listed_once() {
        let mut folders = Vec::new();
        for new in [
            "/me/Notes/work",
            "/me/Papers",
            "/me/Notes",
            "/me/Notes/home",
        ] {
            add(&mut folders, new.into());
        }
        assert_eq!(folders, [Path::new("/me/Papers"), Path::new("/me/Notes")]);
    }

    #[test]
    fn it_says_how_far_it_is() {
        let mut status = DocumentsStatus {
            files: 1,
            ..Default::default()
        };
        assert_eq!(progress(&status), "1 document to ask about.");
        status.reading = Some((4, 20));
        assert!(progress(&status).starts_with("Reading 5 of 20."));
        assert!(elsewhere(1).starts_with("1 more is only in iCloud"));
        assert!(elsewhere(3).starts_with("3 more are only in iCloud"));
    }
}
