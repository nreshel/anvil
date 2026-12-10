use std::sync::{Arc, mpsc};

use anvil_setup::first_run::{self, Assessment, Candidate, GIB, Local, Purpose, Verified};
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

impl App {
    pub(super) fn open_model_setup(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let worker = tx.clone();
        let ctx = ctx.clone();
        // Our own model would count as memory some other program took.
        if let Some(models) = &self.models {
            models.stop_ours();
        }
        let mut config = self.config.as_ref().map(|(c, _)| c.clone());
        if self.prefs.use_setup_models
            && let (Some(active), Some((project, _))) = (&mut config, &self.project_config)
        {
            for (name, profile) in &project.profiles {
                active
                    .profiles
                    .entry(name.clone())
                    .or_insert_with(|| profile.clone());
            }
        }
        self.handle.spawn_blocking(move || {
            let result = first_run::home().and_then(|root| Assessment::scan(root, config.as_ref()));
            let _ = worker.send(Event::Scanned(
                result.map(Arc::new).map_err(|e| format!("{e:#}")),
            ));
            ctx.request_repaint();
        });
        self.model_setup = Some(Setup {
            purpose: Purpose::Chat,
            scan: None,
            choices: Vec::new(),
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
                    setup.choices = scan.choices(setup.purpose);
                    setup.scan = Some(scan);
                }
                Event::Scanned(Err(error)) => setup.error = Some(error),
                Event::Progress(progress) => setup.progress = progress,
                Event::Finished(result) => {
                    setup.working = false;
                    match result {
                        Ok(verified) => {
                            self.models =
                                Some(Models::watch(verified.config.clone(), &self.handle, ctx));
                            self.config = Some((verified.config, verified.path));
                            self.config_error = None;
                            self.prefs.use_setup_models = true;
                            self.prefs.setup_seen = true;
                            self.prefs.mode = if setup.purpose == Purpose::Chat {
                                Mode::Chat
                            } else {
                                Mode::Agent
                            };
                            self.prefs.profile = None;
                            self.prefs.everyday = None;
                            self.prefs.coding = None;
                            setup.passed = Some(verified.summary);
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

#[derive(PartialEq)]
enum Choice {
    Test,
    Rescan,
    Close,
}

impl Setup {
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
            if let Some(path) = &scan.installed_runtime {
                let mut use_installed = scan.use_installed_runtime;
                if ui
                    .checkbox(&mut use_installed, "Use installed llama.cpp")
                    .on_hover_text(path.display().to_string())
                    .changed()
                    && let Some(current) = &mut self.scan
                {
                    Arc::make_mut(current).use_installed_runtime = use_installed;
                    self.error = None;
                }
            }
            let scan = self.scan.as_ref().unwrap_or(&scan);
            if let Some(candidate) = self.choices.get(self.selected) {
                let bytes = scan.download_bytes(candidate);
                ui.add_space(14.0);
                if bytes > 0 {
                    let what = if scan.selected_runtime().is_some() {
                        "Download"
                    } else {
                        "Download, llama.cpp included"
                    };
                    ui.label(format!("{what}  ·  {}", size(bytes)));
                }
                let page = candidate.publisher_page();
                let release = scan.selected_runtime().is_none();
                // An empty row would still take its height.
                if page.is_some() || release {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(url) = page {
                            ui.hyperlink_to("Qwen on Hugging Face", url);
                        }
                        if release {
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
        ui.label(format!("{}  ·  {}", scan.cpu, scan.gpu));
        ui.weak(format!(
            "{} RAM available of {}  ·  {} free on disk",
            size(scan.available),
            size(scan.ram),
            size(scan.disk)
        ));
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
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
            self.choices = scan.choices(self.purpose);
            self.selected = 0;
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
                    let source = if candidate.existing() {
                        "On this computer"
                    } else {
                        "Download"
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
            let source = if candidate.existing() {
                "Existing model"
            } else {
                "4-bit model"
            };
            let rank = if self.selected == 0 && scan.problem(candidate).is_none() {
                "Recommended  ·  "
            } else {
                ""
            };
            ui.weak(format!(
                "{rank}{source}  ·  {}  ·  {}",
                size(candidate.bytes()),
                scan.fit(candidate)
            ));
        }
        if ui.link("Choose a GGUF file…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("GGUF models", &["gguf"])
                .pick_file()
        {
            match Local::from_file(path) {
                Ok(model) => {
                    self.selected = self.choices.len();
                    self.choices.push(Candidate::Existing(model));
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }
}
