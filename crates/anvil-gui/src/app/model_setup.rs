use std::sync::{Arc, mpsc};

use anvil_setup::first_run::{self, Assessment, Candidate, GIB, Place, Purpose, Rating, Verified};
use eframe::egui::{self, Frame, RichText, ScrollArea};

use super::{App, CancellationToken, Mode, Models, dialogs};
use crate::{theme, widgets};

enum Event {
    Scanned(Result<Arc<Assessment>, String>),
    Progress(String),
    Finished(Result<Box<Verified>, String>),
}

pub(super) struct Setup {
    purpose: Purpose,
    scan: Option<Arc<Assessment>>,
    choices: Vec<Candidate>,
    /// A better model, and how much memory it lacks.
    out_of_reach: Option<(Candidate, u64)>,
    selected: usize,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    cancel: CancellationToken,
    working: bool,
    progress: String,
    pub(super) error: Option<String>,
    passed: Option<String>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn size(bytes: u64) -> String {
    if bytes < GIB {
        format!("{:.0} MiB", bytes as f64 / (1 << 20) as f64)
    } else {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    }
}

/// Where the model runs on this computer, and how fast.
fn outlook(scan: &Assessment, candidate: &Candidate, purpose: Purpose) -> String {
    let outlook = scan.outlook(candidate, purpose);
    let place = match outlook.place {
        Place::Gpu => "on the GPU",
        Place::Both => "on the GPU and in RAM",
        Place::Cpu => "on the CPU",
    };
    // Two digits: it's an estimate.
    let digits = if outlook.speed >= 100.0 { 10.0 } else { 1.0 };
    let speed = (outlook.speed / digits).round() * digits;
    let context = outlook.setting.ctx / 1024;
    format!("{place}  ·  {context}K context  ·  ~{speed} tokens/s")
}

/// Why the model is worth choosing: how good it is, and who says so.
fn quality(rating: Option<&Rating>, purpose: Purpose) -> String {
    let Some(rating) = rating else {
        return "No ranking has this model".into();
    };
    let what = match purpose {
        Purpose::Chat => "Chat score",
        Purpose::Coding => "Coding score",
    };
    let points = rating.points;
    if rating.ranked {
        format!("{what} {points:.0}, from people's votes on Arena")
    } else if rating.judges.is_empty() {
        format!("{what} about {points:.0}")
    } else {
        let tests = rating.judges.join(" and ");
        format!("{what} about {points:.0}, from its maker's results in {tests}")
    }
}

impl App {
    pub(super) fn open_model_setup(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let worker = tx.clone();
        let ctx = ctx.clone();
        // Our own model would count as memory some other program took.
        if let Some(models) = &self.models {
            models.stop_ours();
        }
        let config = self.config.as_ref().map(|(config, _)| config.clone());
        self.handle.spawn_blocking(move || {
            // Tests stay off the network.
            let online = !cfg!(test);
            let result =
                first_run::home().and_then(|root| Assessment::scan(root, config.as_ref(), online));
            let _ = worker.send(Event::Scanned(
                result.map(Arc::new).map_err(|e| format!("{e:#}")),
            ));
            ctx.request_repaint();
        });
        self.model_setup = Some(Setup {
            purpose: Purpose::Chat,
            scan: None,
            choices: Vec::new(),
            out_of_reach: None,
            selected: 0,
            tx,
            rx,
            cancel: CancellationToken::new(),
            working: false,
            progress: String::new(),
            error: None,
            passed: None,
        });
    }

    pub(super) fn model_setup_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut setup) = self.model_setup.take() else {
            return;
        };
        while let Ok(event) = setup.rx.try_recv() {
            match event {
                Event::Scanned(Ok(scan)) => {
                    setup.choose_from(&scan);
                    setup.scan = Some(scan);
                }
                Event::Scanned(Err(error)) => setup.error = Some(error),
                Event::Progress(progress) => setup.progress = progress,
                Event::Finished(result) => {
                    setup.working = false;
                    match result {
                        Ok(verified) => {
                            let added = (verified.config, verified.path);
                            let all = super::with_setup(self.project_config.as_ref(), &added);
                            // Asked again: a name can stand for another model now.
                            self.offers = Default::default();
                            let (config, offers) = (all.0.clone(), self.offers.clone());
                            self.models = Some(Models::watch(config, offers, &self.handle, ctx));
                            self.prefs.use_setup_model(&all.0, setup.purpose);
                            self.config = Some(all);
                            self.config_error = None;
                            self.prefs.setup_seen = true;
                            self.prefs.mode = if setup.purpose == Purpose::Chat {
                                Mode::Chat
                            } else {
                                Mode::Agent
                            };
                            setup.passed = Some(format!(
                                "{}\n\nIn the model list it's called {}.",
                                verified.summary,
                                setup.purpose.key()
                            ));
                        }
                        Err(error) => setup.error = Some(error),
                    }
                }
            }
        }
        let mut action = None;
        dialogs::modal(ctx, "local-model-setup", None).show(ctx, |ui| {
            let bounds = ctx.content_rect();
            ui.set_width((bounds.width() - 36.0).clamp(240.0, 560.0));
            // The contents decide the height, up to the window's: then they
            // scroll, and the buttons stay in view. Both limits, because the
            // dialog has the room its last contents took, and the first ones
            // are only a spinner.
            let room = (bounds.height() - 170.0).max(64.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ScrollArea::vertical()
                    .max_height(room)
                    .min_scrolled_height(room)
                    .show(ui, |ui| {
                        setup.contents(ui);
                    });
                ui.add_space(14.0);
                action = setup.actions(ui);
            });
        });
        if action == Some(Choice::Test)
            && let (Some(scan), Some(candidate)) = (
                setup.scan.clone(),
                setup.choices.get(setup.selected).cloned(),
            )
        {
            setup.cancel = CancellationToken::new();
            setup.working = true;
            setup.error = None;
            setup.progress = "Preparing model".into();
            let (purpose, token, tx, ctx) = (
                setup.purpose,
                setup.cancel.clone(),
                setup.tx.clone(),
                ctx.clone(),
            );
            self.handle.spawn(async move {
                let result = first_run::configure(&scan, &candidate, purpose, &token, |message| {
                    let _ = tx.send(Event::Progress(message));
                    ctx.request_repaint();
                })
                .await;
                let _ = tx.send(Event::Finished(
                    result.map(Box::new).map_err(|e| format!("{e:#}")),
                ));
                ctx.request_repaint();
            });
        }
        if action == Some(Choice::Close) {
            self.prefs.setup_seen = true;
        } else if action == Some(Choice::Rescan) {
            self.open_model_setup(ctx);
            if let Some(again) = &mut self.model_setup {
                again.purpose = setup.purpose;
            }
        } else {
            self.model_setup = Some(setup);
        }
    }
}

/// Where the scores come from. Its license asks for this credit.
const ARENA: &str = "https://huggingface.co/datasets/lmarena-ai/leaderboard-dataset";

const NOTHING_FITS: &str = "This computer doesn't have enough memory for the models Anvil knows. \
                            You can still try a small model file of your own.";

#[derive(PartialEq)]
enum Choice {
    Test,
    Rescan,
    Close,
}

impl Setup {
    fn choose_from(&mut self, scan: &Assessment) {
        self.choices = scan.choices(self.purpose);
        self.out_of_reach = scan.out_of_reach(self.purpose);
        self.selected = 0;
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let title = if self.passed.is_some() {
            "Your model is ready"
        } else {
            "Set up a local model"
        };
        ui.label(theme::semibold(title).size(22.0));
        ui.add_space(12.0);
        if let Some(passed) = &self.passed {
            ui.label(passed);
            return;
        }
        if self.working {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(&self.progress);
            });
            return;
        }
        // Above the choices, where it's seen without scrolling.
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            ui.add_space(12.0);
        }
        if let Some(scan) = self.scan.clone() {
            self.model_choices(ui, &scan);
            if let (Some(path), Some(candidate)) =
                (&scan.installed_runtime, self.choices.get(self.selected))
            {
                let mut use_installed = scan.selected_runtime(candidate).is_some();
                if ui
                    .checkbox(&mut use_installed, "Use installed llama.cpp")
                    .on_hover_text(path.display().to_string())
                    .changed()
                    && let Some(current) = &mut self.scan
                {
                    Arc::make_mut(current).use_installed_runtime = Some(use_installed);
                    self.error = None;
                }
            }
            let scan = self.scan.as_ref().unwrap_or(&scan);
            if let Some(candidate) = self.choices.get(self.selected) {
                let bytes = scan.download_bytes(candidate);
                let installed = scan.selected_runtime(candidate).is_some();
                ui.add_space(14.0);
                if bytes > 0 {
                    let what = if installed {
                        "Download"
                    } else {
                        "Download, llama.cpp included"
                    };
                    let details = match candidate {
                        Candidate::Download(model) => {
                            format!("  ·  {}  ·  {} license", model.quant, model.license)
                        }
                        Candidate::Existing(_) => String::new(),
                    };
                    ui.label(format!("{what}  ·  {}{details}", size(bytes)))
                        .on_hover_text(
                            "How far the model is compressed: Q8 keeps 8 bits of each number, Q4 \
                             4. Fewer bits take less memory, and the answers get a little worse.",
                        );
                }
                // An empty row would still take its height.
                if !candidate.existing() || !installed {
                    ui.horizontal_wrapped(|ui| {
                        if let Candidate::Download(model) = candidate {
                            let files = format!("{} on Hugging Face", model.publisher());
                            ui.hyperlink_to(files, &model.page);
                            ui.hyperlink_to("Arena ranking", ARENA)
                                .on_hover_text("Ranking data from Arena, CC BY 4.0");
                        }
                        if !installed {
                            ui.hyperlink_to("llama.cpp release", scan.runtime_release());
                        }
                    });
                }
                ui.label(match self.purpose {
                    Purpose::Chat => "Anvil will tune the context window and check a local reply.",
                    Purpose::Coding => "Anvil will tune the context window and test a read and edit in a temporary project.",
                });
                let problem = scan.problem(candidate);
                if let Some(reason) = problem {
                    ui.label(reason);
                }
            }
        } else if self.error.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking hardware and installed models…");
            });
        }
    }

    fn actions(&self, ui: &mut egui::Ui) -> Option<Choice> {
        if self.passed.is_some() {
            return widgets::primary_button(ui, "Done")
                .clicked()
                .then_some(Choice::Close);
        }
        if self.working {
            if ui
                .add_enabled(
                    !self.cancel.is_cancelled(),
                    egui::Button::new("Cancel setup"),
                )
                .clicked()
            {
                self.cancel.cancel();
            }
            return None;
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if let (Some(scan), Some(candidate)) = (&self.scan, self.choices.get(self.selected)) {
                let label = if scan.download_bytes(candidate) > 0 {
                    "Download and test"
                } else {
                    "Test model"
                };
                if ui
                    .add_enabled_ui(scan.problem(candidate).is_none(), |ui| {
                        widgets::primary_button(ui, label)
                    })
                    .inner
                    .clicked()
                {
                    action = Some(Choice::Test);
                }
            }
            if ui.button("Skip for now").clicked() {
                action = Some(Choice::Close);
            }
            if (self.scan.is_some() || self.error.is_some())
                && ui.button("Rescan computer").clicked()
            {
                action = Some(Choice::Rescan);
            }
        });
        action
    }

    fn model_choices(&mut self, ui: &mut egui::Ui, scan: &Assessment) {
        // Apple's chips are both.
        let one_chip = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        if one_chip {
            ui.label(&scan.cpu);
        } else {
            ui.label(format!("{}  ·  {}", scan.cpu, scan.gpu));
        }
        ui.weak(format!(
            "{} RAM available of {}  ·  {} free on disk",
            size(scan.available),
            size(scan.ram),
            size(scan.disk)
        ));
        if one_chip {
            ui.weak("CPU and GPU share unified memory");
        } else if scan.vram > 0 {
            ui.weak(format!("{} graphics memory available", size(scan.vram)));
        }
        ui.add_space(18.0);
        ui.label(theme::semibold("What will you use Anvil for?"));
        ui.add_space(6.0);
        let purposes = [
            (Purpose::Chat, "General chat", "Questions and conversation"),
            (Purpose::Coding, "Coding", "Code exploration and edits"),
        ];
        if widgets::segmented(ui, &mut self.purpose, &purposes) {
            self.choose_from(scan);
            self.error = None;
        }
        ui.add_space(16.0);
        ui.label(theme::semibold("Model"));
        ui.add_space(6.0);
        let name = self
            .choices
            .get(self.selected)
            .map_or("Choose a model", Candidate::name);
        let picker = widgets::picker("setup-model")
            .width(ui.available_width())
            .selected_text(name)
            .show_ui(ui, |ui| {
                for (i, candidate) in self.choices.iter().enumerate() {
                    let source = match (scan.problem(candidate), candidate.existing()) {
                        _ if candidate.needs_another_copy() => "Needs another copy",
                        (Some(_), _) => "Doesn't fit now",
                        (None, true) => "On this computer",
                        (None, false) => "Download",
                    };
                    let label = format!(
                        "{}  ·  {}  ·  {source}",
                        candidate.name(),
                        size(candidate.bytes())
                    );
                    if ui.selectable_value(&mut self.selected, i, label).changed() {
                        self.error = None;
                    }
                }
            })
            .response;
        widgets::name_widget(&picker, egui::Role::ComboBox, "Model to set up");
        if let Some(candidate) = self.choices.get(self.selected) {
            let rank = if self.selected == 0 && scan.problem(candidate).is_none() {
                "Recommended  ·  "
            } else {
                ""
            };
            ui.weak(format!("{rank}{}", outlook(scan, candidate, self.purpose)));
            let rating = scan.rating(candidate, self.purpose);
            ui.weak(quality(rating.as_ref(), self.purpose))
                .on_hover_text(format!(
                    "On Arena, people choose the better of two answers without knowing who \
                     wrote them. 100 points more win about 64% of the time.\n\nModel list of {}",
                    scan.list_date()
                ));
            // What you have is sorted below a better download. Say so, or the
            // wait looks like the only way.
            let yours = self.choices.iter().find(|yours| yours.existing());
            if let (false, Some(yours)) = (candidate.existing(), yours)
                && let Some(rating) = scan.rating(yours, self.purpose)
                && scan.problem(yours).is_none()
            {
                let points = rating.points;
                ui.weak(format!("You have {} (about {points:.0})", yours.name()));
            }
            if let (0, Some((better, missing))) = (self.selected, &self.out_of_reach) {
                let points = scan
                    .rating(better, self.purpose)
                    .map(|rating| format!(" (about {:.0})", rating.points))
                    .unwrap_or_default();
                let why = if better.existing() {
                    "is already here and would suit you better"
                } else {
                    "would suit you better"
                };
                ui.weak(format!(
                    "{}{points} {why}, but needs {} more free memory. Close other programs and \
                     rescan to use it.",
                    better.name(),
                    size(*missing)
                ));
            }
        }
        if self.choices.is_empty() {
            ui.label(NOTHING_FITS);
        }
        if ui.link("Choose a GGUF file…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("GGUF models", &["gguf"])
                .pick_file()
        {
            match scan.model_at(path) {
                Ok(model) => {
                    self.selected = self.choices.len();
                    self.choices.push(model);
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use anvil_config::Config;
    use egui_kittest::kittest::Queryable;

    use super::super::ui_tests::{demo, frames, picture};
    use super::*;

    fn yours() -> (Config, PathBuf) {
        let text = include_str!("../../../../anvil.toml");
        let path = PathBuf::from("anvil.toml");
        (Config::from_toml(text, &path).unwrap(), path)
    }

    /// As setup reports it: a file of its own, with only its own model in it.
    fn added(purpose: Purpose, file: &Path) -> Verified {
        let (mut config, _) = yours();
        config.server.port = 18080;
        let mut profile = config.profiles["gpt-oss-20b"].clone();
        profile.model = "gemma-4-26B".into();
        profile.model_path = Some(file.to_path_buf());
        profile.base_url = config.server.url();
        config.profiles = [(purpose.key().to_string(), profile)].into();
        config.profile = purpose.key().into();
        config.route = None;
        Verified {
            config,
            path: "setup/anvil.toml".into(),
            summary: "It passed".into(),
        }
    }

    #[test]
    fn adding_a_model_keeps_the_ones_you_had() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("gemma.gguf");
        std::fs::write(&file, "GGUF").unwrap();
        let mut h = demo(project.path());
        let finish = |h: &mut egui_kittest::Harness<'_, App>, purpose| {
            let ctx = h.ctx.clone();
            h.state_mut().open_model_setup(&ctx);
            let setup = h.state_mut().model_setup.as_mut().unwrap();
            setup.purpose = purpose;
            let passed = Event::Finished(Ok(Box::new(added(purpose, &file))));
            setup.tx.send(passed).unwrap();
            frames(h, 4);
            h.get_by_label_contains(&format!("it's called {}", purpose.key()));
            h.get_by_label("Done").click();
            frames(h, 3);
        };
        let names = |h: &egui_kittest::Harness<'_, App>| {
            let (config, _) = h.state().config.as_ref().unwrap();
            config.profiles.keys().cloned().collect::<Vec<_>>()
        };

        // With your own anvil.toml: one more in the list, and Auto's for coding.
        h.state_mut().project_config = Some(yours());
        finish(&mut h, Purpose::Coding);
        let all = ["gpt-oss-20b", "gpt-oss-ollama", "local-coding", "qwen4"];
        assert_eq!(names(&h), all);
        let roles = h.state().roles().unwrap();
        assert_eq!(
            (&*roles.everyday, &*roles.coding),
            ("gpt-oss-20b", "local-coding")
        );
        assert_eq!(
            h.state().config.as_ref().unwrap().1,
            Path::new("anvil.toml")
        );
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model")
            .click();
        frames(&mut h, 4);
        picture(&mut h, "all-models");
        h.get_by_label("Auto (gpt-oss-20b or local-coding)");
        h.get_by_label("qwen4 (qwen4-tuned-128k:latest)");
        h.get_by_label("local-coding (gemma-4-26B)").click();
        frames(&mut h, 3);
        assert_eq!(h.state().next_profile().unwrap(), "local-coding");

        // Without a [route], the new one is chosen, and Anvil starts it.
        let (mut plain, path) = yours();
        plain.route = None;
        h.state_mut().project_config = Some((plain, path));
        finish(&mut h, Purpose::Chat);
        assert_eq!(
            names(&h),
            ["gpt-oss-20b", "gpt-oss-ollama", "local-chat", "qwen4"]
        );
        assert_eq!(h.state().prefs.profile.as_deref(), Some("local-chat"));
        assert_eq!(h.state().roles().unwrap().everyday, "local-chat");
        // Your own server is still yours to start.
        h.state_mut().prefs.profile = Some("gpt-oss-20b".into());
        assert_eq!(h.state().roles(), None);

        // Without an anvil.toml there's only setup's.
        h.state_mut().project_config = None;
        finish(&mut h, Purpose::Chat);
        assert_eq!(names(&h), ["local-chat"]);
        assert_eq!(h.state().next_profile().unwrap(), "local-chat");
        assert_eq!(h.state().prefs.mode, Mode::Chat);
    }
}
