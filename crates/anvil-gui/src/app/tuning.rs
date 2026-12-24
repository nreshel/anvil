//! Settings → Models → Tuning: how setup runs its models here (context, cache,
//! batch, where the model goes) with what each choice takes in memory and
//! gives in speed, and changing them. Setup's file keeps what you choose.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use anvil_config::Config;
use anvil_setup::first_run::{
    self, Assessment, Candidate, Estimate, GIB, Kv, Place, Purpose, Setting,
};
use eframe::egui::{self, Align, Frame, Label, Layout, RichText, ScrollArea, Ui, vec2};

use super::dialogs::{self, divider, setting};
use super::{App, Models};
use crate::theme;
use crate::widgets;

/// One of setup's models, as it runs and as you're changing it.
pub(super) struct Row {
    pub(super) purpose: Purpose,
    /// The model's name, and its file's.
    name: String,
    file: String,
    candidate: Candidate,
    /// In setup's file now.
    saved: Setting,
    /// What setup would choose now.
    chosen: Setting,
    /// On screen.
    pub(super) setting: Setting,
}

/// What the dialog shows: the computer as it is now, and setup's models.
pub(super) struct Loaded {
    scan: Arc<Assessment>,
    pub(super) rows: Vec<Row>,
}

pub(super) struct Tuning {
    rx: mpsc::Receiver<Result<Loaded, String>>,
    pub(super) loaded: Option<Loaded>,
    error: Option<String>,
}

/// "4.6 GB".
fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

/// "32K".
fn context(ctx: u32) -> String {
    format!("{}K", ctx / 1024)
}

fn cache(kv: Kv) -> &'static str {
    match kv {
        Kv::Full => "16-bit",
        Kv::Q8 => "8-bit",
        Kv::Q4 => "4-bit",
    }
}

/// Setup's models in its file, with what the computer has room for now.
pub(super) fn rows(scan: &Assessment, setup: &Config) -> Vec<Row> {
    let mut rows = Vec::new();
    for purpose in [Purpose::Chat, Purpose::Coding] {
        let Some(profile) = setup.profiles.get(purpose.key()) else {
            continue;
        };
        let (Some(path), Some(saved)) = (&profile.model_path, first_run::setting_of(profile))
        else {
            continue;
        };
        let Ok(candidate) = scan.model_at(path.clone()) else {
            continue;
        };
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        rows.push(Row {
            purpose,
            name: profile.model.clone(),
            file: file.unwrap_or_default(),
            chosen: scan.best_setting(&candidate, purpose),
            candidate,
            saved,
            setting: saved,
        });
    }
    rows
}

/// Where it runs and how fast, in a line.
fn outlook(estimate: &Estimate) -> String {
    let place = match estimate.place {
        Place::Gpu => "On the GPU",
        Place::Both => "Divided between the GPU and RAM",
        Place::Cpu => "On the processor",
    };
    let memory = if estimate.gpu > 0 {
        format!(
            "{} of GPU memory, {} of RAM",
            gb(estimate.gpu),
            gb(estimate.ram)
        )
    } else {
        format!("{} of memory", gb(estimate.ram))
    };
    format!("{place} · about {:.0} tokens/s · {memory}", estimate.speed)
}

/// What to know about a choice before saving it, if anything.
fn warning(row: &Row, estimate: &Estimate) -> Option<String> {
    if !estimate.fits {
        return Some(format!(
            "Needs {} of RAM, and {} is free now. A shorter context or a smaller cache takes less.",
            gb(estimate.ram),
            gb(estimate.spare_ram)
        ));
    }
    if row.setting.ctx > 32768 && estimate.place != Place::Gpu {
        return Some(
            "Part of it runs on the processor: reading a long prompt there takes minutes.".into(),
        );
    }
    (row.setting.kv == Kv::Q4)
        .then(|| "A 4-bit cache forgets details of a long conversation sooner.".into())
}

impl App {
    /// Opens the dialog, and measures the computer for it. Our model is
    /// stopped first: what it takes would look like another program's.
    pub(super) fn open_tuning(&mut self, ctx: &egui::Context) {
        let Some(root) = self.models_root.clone() else {
            return;
        };
        if let Some(models) = &self.models {
            models.stop_ours();
        }
        let (tx, rx) = mpsc::channel();
        let config = self.config.as_ref().map(|(config, _)| config.clone());
        let ctx = ctx.clone();
        self.handle.spawn_blocking(move || {
            let loaded = (|| {
                let setup = Config::load(&root.join("anvil.toml"))?;
                let scan = Assessment::scan(root, config.as_ref(), false)?;
                let rows = rows(&scan, &setup);
                anyhow::Ok(Loaded {
                    scan: Arc::new(scan),
                    rows,
                })
            })();
            let _ = tx.send(loaded.map_err(|error| format!("{error:#}")));
            ctx.request_repaint();
        });
        self.tuning = Some(Tuning {
            rx,
            loaded: None,
            error: None,
        });
    }

    /// The row in Settings → Models.
    pub(super) fn tuning_settings(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let has_setup_model = self.config.as_ref().is_some_and(|(config, _)| {
            [Purpose::Chat, Purpose::Coding].into_iter().any(|purpose| {
                config
                    .profiles
                    .get(purpose.key())
                    .is_some_and(|profile| profile.from_setup)
            })
        });
        if !has_setup_model {
            return;
        }
        setting(
            ui,
            "Tuning",
            "Context, cache and memory of setup's models",
            |ui| {
                let busy = self.tasks.iter().any(super::Task::running)
                    || self.models.as_ref().is_some_and(Models::busy);
                if ui
                    .add_enabled(!busy, egui::Button::new("Adjust…"))
                    .on_disabled_hover_text("Wait for the current task or model load to finish.")
                    .clicked()
                {
                    self.settings_open = false;
                    self.open_tuning(ctx);
                }
            },
        );
        divider(ui);
    }

    pub(super) fn tuning_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut tuning) = self.tuning.take() else {
            return;
        };
        if let Ok(loaded) = tuning.rx.try_recv() {
            match loaded {
                Ok(loaded) => tuning.loaded = Some(loaded),
                Err(error) => tuning.error = Some(error),
            }
        }
        let mut close = false;
        let mut save = false;
        let modal = dialogs::modal(ctx, "tuning", None).show(ctx, |ui| {
            let bounds = ctx.content_rect();
            ui.set_width((bounds.width() - 36.0).clamp(240.0, 560.0));
            let room = (bounds.height() - 170.0).max(64.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.label(theme::semibold("Tuning").size(16.0));
                ui.add_space(4.0);
                let t = theme::of(ui);
                let help = "How setup runs its models on this computer. The estimates are \
                            for this computer as it is now.";
                ui.add(Label::new(RichText::new(help).size(13.0).color(t.text_2)).wrap());
                ui.add_space(12.0);
                ScrollArea::vertical().max_height(room).show(ui, |ui| {
                    tuning.contents(ui);
                });
                ui.add_space(14.0);
                (close, save) = tuning.actions(ui);
            });
        });
        if save {
            match self.save_tuning(&tuning, ctx) {
                Ok(()) => return,
                Err(error) => tuning.error = Some(error),
            }
        }
        if close || modal.should_close() {
            return;
        }
        self.tuning = Some(tuning);
    }

    /// Writes what changed into setup's file, and uses it from now on: the
    /// model loads again with it.
    fn save_tuning(&mut self, tuning: &Tuning, ctx: &egui::Context) -> Result<(), String> {
        let Some(loaded) = &tuning.loaded else {
            return Ok(());
        };
        let mut path: Option<PathBuf> = None;
        for row in loaded.rows.iter().filter(|row| row.setting != row.saved) {
            let saved = first_run::tune(&loaded.scan, row.purpose, row.setting);
            path = Some(saved.map_err(|error| format!("{error:#}"))?);
        }
        let Some(path) = path else {
            return Ok(());
        };
        let setup = Config::load(&path).map_err(|error| format!("{error:#}"))?;
        let all = super::with_setup(self.project_config.as_ref(), &(setup, path));
        self.offers = Default::default();
        let (config, offers) = (all.0.clone(), self.offers.clone());
        self.models = Some(Models::watch(config, offers, &self.handle, ctx));
        self.config = Some(all);
        Ok(())
    }
}

impl Tuning {
    fn contents(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let Some(loaded) = &mut self.loaded else {
            if self.error.is_none() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Measuring this computer…").color(t.text_2));
                });
            }
            self.problem(ui);
            return;
        };
        if loaded.rows.is_empty() {
            let text = "Setup hasn't set up a model here yet.";
            ui.label(RichText::new(text).color(t.text_2));
        }
        let scan = &loaded.scan;
        for (index, row) in loaded.rows.iter_mut().enumerate() {
            if index > 0 {
                ui.add_space(10.0);
                divider(ui);
                ui.add_space(6.0);
            }
            ui.push_id(row.purpose.key(), |ui| row_contents(ui, scan, row));
        }
        self.problem(ui);
    }

    fn problem(&self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            let t = theme::of(ui);
            ui.add_space(8.0);
            ui.add(Label::new(RichText::new(error).size(12.5).color(t.bad)).wrap());
        }
    }

    /// Cancel and Save: (close, save).
    fn actions(&self, ui: &mut Ui) -> (bool, bool) {
        let rows = self
            .loaded
            .as_ref()
            .map_or(&[][..], |loaded| &loaded.rows[..]);
        let changed = rows.iter().any(|row| row.setting != row.saved);
        let fits = self.loaded.as_ref().is_none_or(|loaded| {
            rows.iter()
                .all(|row| loaded.scan.estimate(&row.candidate, row.setting).fits)
        });
        let (mut close, mut save) = (false, false);
        let size = vec2(ui.available_width(), 32.0);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            let button = ui
                .add_enabled_ui(changed && fits, |ui| widgets::primary_button(ui, "Save"))
                .inner;
            save = button
                .on_disabled_hover_text(if fits {
                    "Change something first."
                } else {
                    "It doesn't fit in memory now."
                })
                .clicked();
            close = ui.button("Cancel").clicked();
        });
        (close, save)
    }
}

/// A model's choices, with what they'd take and give.
fn row_contents(ui: &mut Ui, scan: &Assessment, row: &mut Row) {
    let t = theme::of(ui);
    ui.label(theme::semibold(row.purpose.title()).size(14.0));
    let model = if row.file.is_empty() || row.file.contains(&row.name) {
        row.file.clone()
    } else {
        format!("{} ({})", row.name, row.file)
    };
    ui.add(Label::new(RichText::new(model).size(12.5).color(t.text_2)).truncate());
    ui.add_space(6.0);

    let contexts: Vec<(u32, String)> = scan
        .contexts(&row.candidate)
        .into_iter()
        .rev()
        .map(|ctx| (ctx, context(ctx)))
        .collect();
    setting(
        ui,
        "Context",
        "How much of a conversation or task it sees",
        |ui| {
            let choices: Vec<(u32, &str, &str)> = contexts
                .iter()
                .map(|(ctx, name)| (*ctx, name.as_str(), ""))
                .collect();
            widgets::segmented(ui, &mut row.setting.ctx, &choices);
        },
    );
    setting(ui, "Cache", "How finely it remembers the context", |ui| {
        let choices = Kv::ALL.map(|kv| (kv, cache(kv), ""));
        widgets::segmented(ui, &mut row.setting.kv, &choices);
    });
    if scan.can_batch() {
        setting(
            ui,
            "Larger prompt batch",
            "Reads long prompts faster, for 1.5 GB more",
            |ui| {
                widgets::switch(ui, &mut row.setting.big_batch, "Larger prompt batch");
            },
        );
    }
    if scan.can_keep_apart(&row.candidate) {
        setting(
            ui,
            "Experts in the file",
            "Far less memory for a mixture of experts, a little slower",
            |ui| {
                widgets::switch(ui, &mut row.setting.apart, "Experts in the file");
            },
        );
    }

    let estimate = scan.estimate(&row.candidate, row.setting);
    ui.add_space(4.0);
    ui.add(Label::new(RichText::new(outlook(&estimate)).size(12.5).color(t.text_2)).wrap());
    if let Some(warning) = warning(row, &estimate) {
        let color = if estimate.fits { t.warn } else { t.bad };
        ui.add(Label::new(RichText::new(warning).size(12.5).color(color)).wrap());
    }
    if row.setting != row.chosen {
        ui.horizontal(|ui| {
            let chosen = row.chosen;
            let text = format!(
                "Setup would choose {}, {} cache{}.",
                context(chosen.ctx),
                cache(chosen.kv),
                if chosen.big_batch {
                    ", larger batch"
                } else {
                    ""
                }
            );
            ui.label(RichText::new(text).size(12.5).color(t.text_3));
            if ui.small_button("Use it").clicked() {
                row.setting = chosen;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use anvil_setup::first_run::Device;
    use egui_kittest::kittest::Queryable;

    use super::super::ui_tests::{demo, frames, picture};
    use super::*;

    /// The start of a GGUF file: enough for setup to know the model's shape
    /// (a 7B model's), but no weights.
    fn model_file(path: &Path) {
        fn text(out: &mut Vec<u8>, text: &str) {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        }
        let numbers: &[(&str, u32)] = &[
            ("block_count", 28),
            ("context_length", 32768),
            ("embedding_length", 3584),
            ("attention.head_count", 28),
            ("attention.head_count_kv", 4),
        ];
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((numbers.len() as u64 + 3).to_le_bytes());
        for (key, value) in [
            ("general.architecture", "qwen2"),
            ("general.name", "Qwen 7B"),
        ] {
            text(&mut out, key);
            out.extend(8u32.to_le_bytes());
            text(&mut out, value);
        }
        for (name, number) in numbers {
            text(&mut out, &format!("qwen2.{name}"));
            out.extend(4u32.to_le_bytes());
            out.extend(number.to_le_bytes());
        }
        text(&mut out, "tokenizer.ggml.tokens");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// Setup's file in `root`, with a coding model at 16K in a 16-bit cache.
    fn setup_file(root: &Path) -> Config {
        let text = include_str!("../../../../anvil.toml");
        let mut config = Config::from_toml(text, Path::new("anvil.toml")).unwrap();
        let mut profile = config.profiles["gpt-oss-20b"].clone();
        let file = root.join("models/qwen-7b.gguf");
        model_file(&file);
        profile.model = "Qwen 7B".into();
        profile.model_path = Some(file);
        (profile.ctx_size, profile.cache_type_k, profile.cache_type_v) = (Some(16384), None, None);
        (profile.batch_size, profile.ubatch_size) = (None, None);
        profile.base_url = config.server.url();
        config.profiles = [("local-coding".to_string(), profile)].into();
        config.profile = "local-coding".into();
        config.route = None;
        std::fs::write(
            root.join("anvil.toml"),
            toml::to_string_pretty(&config).unwrap(),
        )
        .unwrap();
        Config::load(&root.join("anvil.toml")).unwrap()
    }

    #[test]
    fn a_setup_models_cache_is_changed_and_saved_from_the_tuning_dialog() {
        let project = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let setup = setup_file(root.path());
        // A computer with 12 GB free for it.
        let device = Device {
            name: "Test computer".into(),
            chip: String::new(),
            ram: 16 * GIB,
            available: 12 * GIB,
            disk: 100 * GIB,
            engine: String::new(),
            memory_speed: Some(100e9),
        };
        let runnable: BTreeSet<String> = ["llama", "qwen2", "qwen3", "gemma3"]
            .map(String::from)
            .into();
        let scan = Assessment::device(device, root.path().into(), None, &runnable).unwrap();
        let rows = rows(&scan, &setup);
        assert_eq!(rows.len(), 1);
        let estimate = scan.estimate(&rows[0].candidate, rows[0].setting);
        assert!(estimate.fits && estimate.speed > 0.0, "{estimate:?}");

        let mut h = demo(project.path());
        let (_tx, rx) = mpsc::channel();
        h.state_mut().tuning = Some(Tuning {
            rx,
            loaded: Some(Loaded {
                scan: Arc::new(scan),
                rows,
            }),
            error: None,
        });
        frames(&mut h, 3);
        assert!(h.query_by_label("Coding").is_some());
        assert!(h.query_by_label_contains("tokens/s").is_some());
        // Nothing changed yet: nothing to save.
        h.get_by_label("8-bit").click();
        frames(&mut h, 3);
        picture(&mut h, "tuning");
        h.get_by_label("Save").click();
        frames(&mut h, 3);

        assert!(h.state().tuning.is_none(), "it closes once saved");
        let saved = Config::load(&root.path().join("anvil.toml")).unwrap();
        let profile = &saved.profiles["local-coding"];
        assert_eq!(profile.cache_type_k.as_deref(), Some("q8_0"));
        assert_eq!(profile.ctx_size, Some(16384));
        // The window uses it from now on.
        let (config, _) = h.state().config.as_ref().unwrap();
        assert_eq!(
            config.profiles["local-coding"].cache_type_v.as_deref(),
            Some("q8_0")
        );
    }
}
