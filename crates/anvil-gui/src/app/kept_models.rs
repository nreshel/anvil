//! Settings → Models → Downloaded: the models setup downloaded into Anvil's
//! folder, what each takes on disk and how fast it ran here, and deleting one
//! you no longer use. Setup only ever adds models, at gigabytes each.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anvil_agent::{AgentEvent, Events};
use anvil_config::{BackendKind, Config, Profile};
use anvil_setup::first_run::{self, Found, GIB, Kept, KeptKind};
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

/// The models elsewhere on this computer, once they're read: in the
/// background, as that reads a few MB of each.
pub(super) type Elsewhere = Arc<Mutex<Option<Vec<Found>>>>;

/// The profiles in anvil.toml that load one of its files.
fn used_by(config: Option<&Config>, kept: &Kept) -> Vec<String> {
    let Some(config) = config else {
        return Vec::new();
    };
    config
        .profiles
        .iter()
        .filter(|(_, profile)| {
            [&profile.model_path, &profile.mtp_file, &profile.mmproj_file]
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
    if kept.sees {
        parts.push("sees pictures".into());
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

/// A model elsewhere: its size, who keeps it, how fast it ran here.
fn about_found(found: &Found, used: &[String]) -> String {
    let mut parts = vec![size(found.bytes), found.place.to_string()];
    if let Some(speed) = found.tokens_per_second {
        parts.push(format!("{speed:.0} tok/s here"));
    }
    if !used.is_empty() {
        parts.push(format!("used by {}", used.join(", ")));
    }
    parts.join(" · ")
}

/// What all of them take: an extra two models share counts once.
fn total(kept: &[Kept]) -> u64 {
    let mut extras: Vec<&PathBuf> = kept.iter().flat_map(|kept| &kept.extras).collect();
    let all: u64 = kept.iter().map(|kept| kept.bytes).sum();
    let counted: u64 = extras.iter().map(|extra| file_size(extra)).sum();
    extras.sort();
    extras.dedup();
    let once: u64 = extras.iter().map(|extra| file_size(extra)).sum();
    all - counted + once
}

fn file_size(path: &Path) -> u64 {
    path.metadata().map_or(0, |meta| meta.len())
}

/// Passes on a task's events, and keeps how fast the model Anvil starts for
/// `profile` wrote each reply (`record_speed`): Downloaded models shows it,
/// and setup's estimates for this computer learn from it. Another server's
/// model isn't a file here. `root` is setup's folder.
pub(super) fn timed(events: Events, profile: &Profile, root: Option<PathBuf>) -> Events {
    let model = profile
        .model_path
        .clone()
        .filter(|_| profile.backend == BackendKind::LlamaServer);
    let (Some(model), Some(root)) = (model, root) else {
        return events;
    };
    let (to, mut from) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(event) = from.recv().await {
            if let AgentEvent::Usage(stats) = &event
                && let (Some(tokens), Some(speed)) =
                    (stats.generated_tokens, stats.tokens_per_second)
            {
                let (root, model) = (root.clone(), model.clone());
                tokio::task::spawn_blocking(move || {
                    // One at a time, from every task: each rewrites the file.
                    static KEEPING: Mutex<()> = Mutex::new(());
                    let _one = KEEPING
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Err(error) = first_run::record_speed(&root, &model, tokens, speed) {
                        tracing::debug!("speed not kept: {error:#}");
                    }
                });
            }
            if events.send(event).is_err() {
                break;
            }
        }
    });
    to
}

/// Shows a file in the Finder or Explorer.
fn reveal(path: &Path) {
    let shown = if cfg!(windows) {
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path);
        std::process::Command::new("explorer").arg(select).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
    } else {
        std::process::Command::new("xdg-open")
            .arg(path.parent().unwrap_or(path))
            .spawn()
    };
    if let Err(error) = shown {
        tracing::warn!(%error, path = %path.display(), "could not show the file");
    }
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
        let total = total(&kept);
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
        self.elsewhere_settings(ui, &root);
    }

    /// The models Ollama, LM Studio, Hugging Face and your own settings keep
    /// elsewhere: to see, and to find. They're theirs to delete.
    fn elsewhere_settings(&mut self, ui: &mut Ui, root: &Path) {
        let t = theme::of(ui);
        let read = self.elsewhere.get_or_insert_with(|| {
            let read: Elsewhere = Arc::default();
            let (into, root, ctx) = (read.clone(), root.to_owned(), ui.ctx().clone());
            let config = self.config.as_ref().map(|(config, _)| config.clone());
            self.handle.spawn_blocking(move || {
                let found = first_run::elsewhere(&root, config.as_ref());
                *into.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(found);
                ctx.request_repaint();
            });
            read
        });
        let found = read
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(found) = found.filter(|found| !found.is_empty()) else {
            return;
        };
        ui.add_space(10.0);
        let help = "Kept by other apps or named in your settings: delete them there";
        super::dialogs::setting(ui, "Elsewhere on this computer", help, |_| {});
        let config = self.config.as_ref().map(|(config, _)| config);
        for found in &found {
            divider(ui);
            let used: Vec<String> = config
                .into_iter()
                .flat_map(|config| &config.profiles)
                .filter(|(_, profile)| profile.model_path.as_ref() == Some(&found.path))
                .map(|(name, _)| name.clone())
                .collect();
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let show = format!("Show {}", found.name);
                    let button = ui
                        .button("Show")
                        .on_hover_text(found.path.display().to_string());
                    widgets::name_widget(&button, egui::Role::Button, &show);
                    if button.clicked() {
                        reveal(&found.path);
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.add(Label::new(RichText::new(&found.name).size(13.5)).truncate());
                        let text = RichText::new(about_found(found, &used))
                            .size(12.0)
                            .color(t.text_2);
                        ui.add(Label::new(text).truncate());
                    });
                });
            });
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
            extras: Vec::new(),
            sees: false,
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

    #[test]
    fn a_model_that_sees_says_so_and_a_shared_extra_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let projector = dir.path().join("mmproj-Qwen3.5-9B-GGUF-F16.gguf");
        std::fs::write(&projector, vec![0; 100]).unwrap();
        let model = |file: &str| Kept {
            name: file.into(),
            kind: KeptKind::Model,
            files: vec![dir.path().join(file)],
            extras: vec![projector.clone()],
            bytes: 1000 + 100,
            tokens_per_second: None,
            sees: true,
        };
        let both = [
            model("Qwen3.5-9B-Q4_K_M.gguf"),
            model("Qwen3.5-9B-Q8_0.gguf"),
        ];
        assert_eq!(total(&both), 2100);
        assert_eq!(about(&both[0], &[]), "0 MB · sees pictures");
        let found = Found {
            name: "llama3.2:3b (Ollama)".into(),
            path: "/ollama/blob".into(),
            bytes: 2 * GIB,
            place: "Ollama",
            tokens_per_second: Some(61.2),
        };
        assert_eq!(about_found(&found, &[]), "2.0 GB · Ollama · 61 tok/s here");
    }

    /// Each reply's speed is kept for the model's file, and the task hears
    /// every event as before.
    #[tokio::test]
    async fn the_speed_of_each_reply_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let text = include_str!("../../../../anvil.toml");
        let config = Config::from_toml(text, Path::new("anvil.toml")).unwrap();
        let mut profile = config.profiles["gpt-oss-20b"].clone();
        profile.backend = BackendKind::LlamaServer;
        let models = dir.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        let model = models.join("Fast.gguf");
        std::fs::write(&model, b"GGUF").unwrap();
        profile.model_path = Some(model.clone());

        let (events, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let events = timed(events, &profile, Some(dir.path().to_path_buf()));
        let reply = |tokens, speed| {
            AgentEvent::Usage(anvil_llm::Stats {
                generated_tokens: Some(tokens),
                tokens_per_second: Some(speed),
                ..anvil_llm::Stats::default()
            })
        };
        // Too short to tell, then two that do.
        for event in [reply(5, 90.0), reply(200, 40.0), reply(300, 44.0)] {
            events.send(event).unwrap();
        }
        events.send(AgentEvent::Token("done".into())).unwrap();
        drop(events);
        let mut count = 0;
        while heard.recv().await.is_some() {
            count += 1;
        }
        assert_eq!(count, 4);
        // Kept in the background.
        let mut speed = None;
        for _ in 0..100 {
            speed = first_run::kept(dir.path())
                .first()
                .and_then(|kept| kept.tokens_per_second);
            if speed == Some(42.0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(speed, Some(42.0));

        // Another server's model isn't a file here: nothing in between.
        let mut theirs = profile.clone();
        theirs.backend = BackendKind::Ollama;
        let (events, _heard) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
        let passed = timed(events.clone(), &theirs, Some(dir.path().to_path_buf()));
        assert!(passed.same_channel(&events));
    }
}
