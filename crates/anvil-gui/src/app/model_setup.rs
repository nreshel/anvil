use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use anvil_setup::first_run::{
    self, Assessment, Candidate, GIB, Obstacle, Place, Purpose, Rating, Verified,
};
use eframe::egui::{self, Frame, RichText, ScrollArea};

use super::{App, CancellationToken, Mode, Models, dialogs};
use crate::{theme, widgets};

enum Event {
    Scanned(Result<Arc<Assessment>, String>),
    Progress(String),
    /// The file of a model that's here now, but not tested.
    Downloaded(PathBuf),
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
    /// A model that was downloaded, and waits for memory to be tested.
    downloaded: Option<PathBuf>,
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

/// The parts of the list of models, by what it takes to run one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Now,
    OthersClosed,
    AsIs,
}

impl Group {
    const ALL: [Self; 3] = [Self::Now, Self::OthersClosed, Self::AsIs];

    fn of(obstacle: Option<Obstacle>) -> Self {
        match obstacle {
            None => Self::Now,
            Some(Obstacle::Memory(_)) => Self::OthersClosed,
            Some(Obstacle::Copy | Obstacle::TooLarge | Obstacle::Disk) => Self::AsIs,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Now => "Runs now",
            Self::OthersClosed => "Close other apps first",
            Self::AsIs => "Won't run as is",
        }
    }
}

/// What to know about a model before choosing it.
fn note(candidate: &Candidate, obstacle: Option<Obstacle>) -> String {
    match obstacle {
        None if candidate.existing() => "On this computer".into(),
        None => "Download".into(),
        Some(Obstacle::Memory(missing)) => format!("Needs {} more memory", size(missing)),
        Some(Obstacle::Copy) => "Needs another copy".into(),
        Some(Obstacle::TooLarge) => "Too big for this computer".into(),
        Some(Obstacle::Disk) => "Not enough disk space".into(),
    }
}

/// True if the model can be downloaded now, but tested only with other programs
/// closed.
fn waits_for_memory(scan: &Assessment, candidate: &Candidate) -> bool {
    !candidate.existing() && matches!(scan.obstacle(candidate), Some(Obstacle::Memory(_)))
}

/// Where the model runs on this computer, and how fast.
fn outlook(scan: &Assessment, candidate: &Candidate, purpose: Purpose) -> String {
    let short = matches!(scan.obstacle(candidate), Some(Obstacle::Memory(_)));
    let (outlook, when) = if short {
        let outlook = scan.idle().outlook(candidate, purpose);
        (outlook, "With other apps closed: ")
    } else {
        (scan.outlook(candidate, purpose), "")
    };
    let place = match outlook.place {
        Place::Gpu => "on the GPU",
        Place::Both => "on the GPU and in RAM",
        Place::Cpu => "on the CPU",
    };
    // Two digits: it's an estimate.
    let digits = if outlook.speed >= 100.0 { 10.0 } else { 1.0 };
    let speed = (outlook.speed / digits).round() * digits;
    let context = outlook.setting.ctx / 1024;
    format!("{when}{place}  ·  {context}K context  ·  ~{speed} tokens/s")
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
            downloaded: None,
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
                    // After a download and a rescan, go on with that model.
                    if let Some(file) = setup.downloaded.take() {
                        let same = |c: &Candidate| matches!(c, Candidate::Existing(model) if model.path == file);
                        setup.selected = setup.choices.iter().position(same).unwrap_or(0);
                    }
                    setup.scan = Some(scan);
                }
                Event::Scanned(Err(error)) => setup.error = Some(error),
                Event::Progress(progress) => setup.progress = progress,
                Event::Downloaded(file) => {
                    setup.working = false;
                    setup.downloaded = Some(file);
                }
                Event::Finished(result) => {
                    setup.working = false;
                    match result {
                        Ok(verified) => {
                            let added = (verified.config, verified.path);
                            let all = super::with_setup(self.project_config.as_ref(), &added);
                            self.models = Some(Models::watch(all.0.clone(), &self.handle, ctx));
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
                let report = |message| {
                    let _ = tx.send(Event::Progress(message));
                    ctx.request_repaint();
                };
                let finished = if waits_for_memory(&scan, &candidate) {
                    match first_run::download(&scan, &candidate, &token, report).await {
                        Ok(file) => Event::Downloaded(file),
                        Err(error) => Event::Finished(Err(format!("{error:#}"))),
                    }
                } else {
                    let result =
                        first_run::configure(&scan, &candidate, purpose, &token, report).await;
                    Event::Finished(result.map(Box::new).map_err(|e| format!("{e:#}")))
                };
                let _ = tx.send(finished);
                ctx.request_repaint();
            });
        }
        if action == Some(Choice::Close) {
            self.prefs.setup_seen = true;
        } else if action == Some(Choice::Rescan) {
            self.open_model_setup(ctx);
            if let Some(again) = &mut self.model_setup {
                again.purpose = setup.purpose;
                again.downloaded = setup.downloaded.take();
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
        // While a rescan looks for it, the spinner is shown.
        let downloaded = self.downloaded.is_some() && self.scan.is_some();
        let title = if self.passed.is_some() {
            "Your model is ready"
        } else if downloaded {
            "Your model is downloaded"
        } else {
            "Set up a local model"
        };
        ui.label(theme::semibold(title).size(22.0));
        ui.add_space(12.0);
        if let Some(passed) = &self.passed {
            ui.label(passed);
            return;
        }
        if downloaded {
            ui.label(
                "It needs more free memory before Anvil can test and use it. Close other apps, \
                 then rescan. You can also do this later, under Settings → Models.",
            );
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
                if waits_for_memory(scan, candidate) {
                    ui.label(
                        "Too little free memory to run it now. You can download it, then close \
                         other apps to test it.",
                    );
                } else if let Some(reason) = problem {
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
        if self.downloaded.is_some() && self.scan.is_some() {
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_button(ui, "Rescan computer").clicked() {
                    action = Some(Choice::Rescan);
                }
                if ui.button("Later").clicked() {
                    action = Some(Choice::Close);
                }
            });
            return action;
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if let (Some(scan), Some(candidate)) = (&self.scan, self.choices.get(self.selected)) {
                let waits = waits_for_memory(scan, candidate);
                let label = if waits {
                    "Download"
                } else if scan.download_bytes(candidate) > 0 {
                    "Download and test"
                } else {
                    "Test model"
                };
                if ui
                    .add_enabled_ui(waits || scan.problem(candidate).is_none(), |ui| {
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
            // The second group is often out of sight in egui's usual height.
            .height(340.0)
            .selected_text(name)
            .show_ui(ui, |ui| {
                let choices = self.choices.iter().enumerate();
                let choices: Vec<_> = choices
                    .map(|(i, candidate)| (i, candidate, scan.obstacle(candidate)))
                    .collect();
                // Not in the order of the list: a file you chose comes last there.
                for group in Group::ALL {
                    let members = choices
                        .iter()
                        .filter(|(.., obstacle)| Group::of(*obstacle) == group);
                    for (place, &(i, candidate, obstacle)) in members.enumerate() {
                        if place == 0 {
                            ui.add_space(6.0);
                            widgets::section(ui, group.title());
                        }
                        let label = format!(
                            "{}  ·  {}  ·  {}",
                            candidate.name(),
                            size(candidate.bytes()),
                            note(candidate, obstacle)
                        );
                        if ui.selectable_value(&mut self.selected, i, label).changed() {
                            self.error = None;
                        }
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
            if let (0, Some((better, missing))) = (self.selected, &self.out_of_reach)
                && better.name() != candidate.name()
            {
                let points = scan
                    .rating(better, self.purpose)
                    .map(|rating| format!(" (about {:.0})", rating.points))
                    .unwrap_or_default();
                let why = if better.existing() {
                    "is already here and would suit you better"
                } else {
                    "would suit you better"
                };
                let download = if better.existing() {
                    ""
                } else {
                    " You can already download it."
                };
                ui.weak(format!(
                    "{}{points} {why}, but needs {} more free memory. Close other programs and \
                     rescan to use it.{download}",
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
    use egui_kittest::kittest::{NodeT, Queryable};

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
    fn the_list_says_what_runs_now_and_what_needs_memory() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo(project.path());
        // The list that comes with Anvil, on a laptop with other programs open.
        let mut scan = Assessment::scan(project.path().into(), None, false).unwrap();
        (scan.ram, scan.available, scan.vram) = (18 * GIB, 6 * GIB, 0);
        (scan.disk, scan.installed_runtime) = (200 * GIB, None);
        scan.local.clear();
        let ctx = h.ctx.clone();
        h.state_mut().open_model_setup(&ctx);
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        // Not what it finds on the computer running this test.
        let (tx, rx) = mpsc::channel();
        (setup.tx, setup.rx) = (tx, rx);
        setup.tx.send(Event::Scanned(Ok(Arc::new(scan)))).unwrap();
        frames(&mut h, 4);
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model to set up")
            .click();
        frames(&mut h, 4);
        picture(&mut h, "setup-models");
        let now = h.get_by_label("RUNS NOW").rect();
        let closed = h.get_by_label("CLOSE OTHER APPS FIRST").rect();
        assert!(now.bottom() < closed.top());
        // Nothing is in the third group, so it isn't there.
        assert!(h.query_by_label("WON'T RUN AS IS").is_none());
        let mut short = 0;
        for row in h.query_all_by_label_contains("more memory") {
            assert!(row.rect().top() > closed.top());
            short += 1;
        }
        assert!(short > 0);
        for row in h.query_all_by_label_contains("  ·  Download") {
            assert!(row.rect().bottom() < closed.top());
        }

        // One that needs memory can be downloaded, but not tested yet.
        let first = |h: &egui_kittest::Harness<'_, App>, act: fn(&egui_kittest::Node<'_>)| {
            act(&h.query_all_by_label_contains("more memory").next().unwrap());
        };
        first(&h, |row| row.scroll_to_me());
        frames(&mut h, 60);
        first(&h, |row| row.click());
        frames(&mut h, 4);
        picture(&mut h, "setup-download-first");
        h.get_by_label_contains("You can download it, then close");
        assert!(h.query_by_label("Download and test").is_none());
        assert!(!h.get_by_label("Download").accesskit_node().is_disabled());
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        let file = project.path().join("models/new.gguf");
        setup.tx.send(Event::Downloaded(file.clone())).unwrap();
        frames(&mut h, 4);
        picture(&mut h, "setup-downloaded");
        h.get_by_label("Your model is downloaded");
        // The rescan remembers which one it was.
        h.get_by_label("Rescan computer").click();
        frames(&mut h, 1);
        let setup = h.state().model_setup.as_ref().unwrap();
        assert!(setup.scan.is_some() || setup.downloaded == Some(file));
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
