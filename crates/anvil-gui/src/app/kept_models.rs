//! Settings → Models → Downloaded: the models setup downloaded into Anvil's
//! folder, what each takes on disk and how fast it ran here, and deleting one
//! you no longer use. Setup only ever adds models, at gigabytes each.

use std::path::{Path, PathBuf};

use anvil_config::Config;
use anvil_setup::first_run::{self, GIB, Kept, KeptKind};
use eframe::egui::{self, Align, Label, Layout, RichText, Ui};

use super::App;
use super::dialogs::{Answer, confirm, divider};
use crate::theme;
use crate::widgets::{self, Icon};

/// "4.6 GB", "350 MB".
fn size(bytes: u64) -> String {
    if bytes < GIB {
        format!("{:.0} MB", bytes as f64 / (1 << 20) as f64)
    } else {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    }
}

/// The profiles in anvil.toml that load one of its files.
fn used_by(config: Option<&Config>, kept: &Kept) -> Vec<String> {
    let Some(config) = config else {
        return Vec::new();
    };
    config
        .profiles
        .iter()
        .filter(|(_, profile)| {
            [&profile.model_path, &profile.mtp_file]
                .into_iter()
                .flatten()
                .any(|path| kept.has(path))
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// Its size, how fast it ran here, and what it is.
fn about(kept: &Kept, used: &[String]) -> String {
    let mut parts = vec![size(kept.bytes)];
    match kept.kind {
        KeptKind::Model => {}
        KeptKind::Extra => parts.push("goes with a model".into()),
        KeptKind::Unfinished => parts.push("unfinished download".into()),
    }
    if let Some(speed) = kept.tokens_per_second {
        parts.push(format!("{speed:.0} tok/s here"));
    }
    if kept.files.len() > 1 {
        parts.push(format!("{} parts", kept.files.len()));
    }
    match used {
        [] => {}
        [one] => parts.push(format!("used by {one}")),
        many => parts.push(format!("used by {}", many.join(", "))),
    }
    parts.join(" · ")
}

/// Opens a folder in the Finder or Explorer.
fn open_folder(path: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(error) = std::process::Command::new(program).arg(path).spawn() {
        tracing::warn!(%error, path = %path.display(), "could not open the folder");
    }
}

impl App {
    /// What's in the folder, read again: after a download or a delete.
    pub(super) fn forget_kept_models(&mut self) {
        self.kept_models = None;
    }

    /// The list in Settings. Nothing without Anvil's folder.
    pub(super) fn kept_models_settings(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(root) = self.models_root.clone() else {
            return;
        };
        let t = theme::of(ui);
        let kept = self
            .kept_models
            .get_or_insert_with(|| first_run::kept(&root))
            .clone();
        let busy = self.tasks.iter().any(super::Task::running)
            || self.models.as_ref().is_some_and(super::Models::busy)
            || self.updating.is_some();
        let total: u64 = kept.iter().map(|kept| kept.bytes).sum();
        let folder = root.join("models");
        let mut help = if kept.is_empty() {
            "None yet: setup downloads them here".to_owned()
        } else {
            format!("{} in Anvil's folder", size(total))
        };
        if let Ok(free) = first_run::free_disk(&root) {
            help.push_str(&format!(", {} free", size(free)));
        }
        super::dialogs::setting(ui, "Downloaded models", &help, |ui| {
            if folder.is_dir() && ui.button("Open folder").clicked() {
                open_folder(&folder);
            }
        });
        let config = self.config.as_ref().map(|(config, _)| config);
        let mut delete = None;
        let mut update = None;
        for kept in &kept {
            divider(ui);
            let used = used_by(config, kept);
            let newer = self.update_for(kept);
            let progress = self.update_progress(kept);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let name = format!("Delete {}", kept.name);
                    if progress.is_some() {
                        ui.spinner();
                    } else if let Some(newer) = newer {
                        let free = !busy && self.updating.is_none();
                        if ui
                            .add_enabled(free, egui::Button::new("Update"))
                            .on_hover_text(
                                "Download the newer file; it replaces this one once it's checked",
                            )
                            .on_disabled_hover_text(
                                "Wait for the current task, load or download to finish.",
                            )
                            .clicked()
                        {
                            update = Some(newer.clone());
                        }
                    }
                    if used.is_empty() && !busy {
                        if widgets::icon_button(ui, Icon::Trash, &name).clicked() {
                            delete = Some(kept.clone());
                        }
                    } else {
                        let why = if used.is_empty() {
                            "Wait for the current task or model load to finish."
                        } else {
                            "In use: set up another model first."
                        };
                        ui.add_enabled_ui(false, |ui| {
                            widgets::icon_button(ui, Icon::Trash, &name);
                        })
                        .response
                        .on_hover_text(why);
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.add(Label::new(RichText::new(&kept.name).size(13.5)).truncate());
                        let text = RichText::new(about(kept, &used)).size(12.0).color(t.text_2);
                        ui.add(Label::new(text).truncate());
                        if let Some(progress) = &progress {
                            ui.label(RichText::new(progress).size(12.0).color(t.info));
                        } else if let Some(newer) = newer {
                            super::model_news::newer_note(ui, newer);
                        }
                    });
                });
            });
        }
        if delete.is_some() {
            self.deleting_model = delete;
        }
        if let Some(update) = update {
            self.start_update(update, ctx);
        }
    }

    /// Asks before deleting the model you picked, then deletes it.
    pub(super) fn delete_model_dialog(&mut self, ctx: &egui::Context) {
        let (Some(kept), Some(root)) = (self.deleting_model.clone(), self.models_root.clone())
        else {
            self.deleting_model = None;
            return;
        };
        let text = match kept.kind {
            KeptKind::Unfinished => format!(
                "{} ({}) will be deleted. Setup downloads it again from the start if you choose it.",
                kept.name,
                size(kept.bytes)
            ),
            _ => format!(
                "{} ({}) will be deleted from this computer. Setup can download it again.",
                kept.name,
                size(kept.bytes)
            ),
        };
        let Some(answer) = confirm(ctx, "Delete this model?", &text, "Delete", None, true) else {
            return;
        };
        self.deleting_model = None;
        if answer != Answer::Yes {
            return;
        }
        if let Err(error) = first_run::delete_kept(&root, &kept) {
            self.kept_error = Some(format!("{error:#}"));
        } else {
            self.kept_error = None;
        }
        self.forget_kept_models();
    }

    /// A problem deleting, under the list.
    pub(super) fn kept_models_error(&self, ui: &mut Ui) {
        if let Some(error) = &self.kept_error {
            let t = theme::of(ui);
            ui.add_space(6.0);
            ui.label(RichText::new(error).size(12.0).color(t.bad));
        }
    }
}

/// Where setup keeps its models: only a computer that sets models up.
pub(super) fn models_root(demo: bool) -> Option<PathBuf> {
    if cfg!(any(target_os = "macos", windows)) && !demo {
        first_run::home().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_model_is_reads_in_a_line() {
        let kept = Kept {
            name: "Qwen3 8B".into(),
            kind: KeptKind::Model,
            files: vec![PathBuf::from("a-00001-of-00002.gguf"), PathBuf::from("b")],
            bytes: 5 * GIB,
            tokens_per_second: Some(41.6),
        };
        assert_eq!(
            about(&kept, &["everyday".into()]),
            "5.0 GB · 42 tok/s here · 2 parts · used by everyday"
        );
        let unfinished = Kept {
            kind: KeptKind::Unfinished,
            files: vec![PathBuf::from("x.part")],
            bytes: 300 << 20,
            tokens_per_second: None,
            ..kept
        };
        assert_eq!(about(&unfinished, &[]), "300 MB · unfinished download");
    }
}
