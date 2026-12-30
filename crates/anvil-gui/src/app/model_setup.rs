use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use anvil_setup::first_run::{
    self, Assessment, Candidate, GIB, Obstacle, Place, Purpose, Rating, Verified,
};
use eframe::egui::{self, Frame, RichText, ScrollArea};

use super::{App, CancellationToken, Mode, Models, dialogs};
use crate::open_apps::{self, OpenApp};
use crate::{theme, widgets};

enum Event {
    Scanned(Result<Arc<Assessment>, String>),
    Progress(String),
    /// The computer after apps were closed. The models to choose from stay.
    Measured(Arc<Assessment>),
    /// The file of a model that's here now, but not tested.
    Downloaded(PathBuf),
    Finished(Result<Box<Verified>, String>),
    /// The model was tested and didn't pass (`ModelFailed`): another may.
    Failed {
        candidate: Box<Candidate>,
        message: String,
    },
}

pub(super) struct Setup {
    pub(super) purpose: Purpose,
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
    /// The open apps, and which of them to close, while you choose.
    freeing: Option<Vec<(OpenApp, bool)>>,
    /// Go there after the rescan.
    free_next: bool,
    /// The model to select once the list is there: a better one that's out.
    pub(super) prefer: Option<String>,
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
    Restarted,
    AsIs,
}

impl Group {
    const ALL: [Self; 4] = [Self::Now, Self::OthersClosed, Self::Restarted, Self::AsIs];

    fn of(obstacle: Option<Obstacle>) -> Self {
        match obstacle {
            None => Self::Now,
            Some(Obstacle::Memory(_)) => Self::OthersClosed,
            Some(Obstacle::Scarce(_)) => Self::Restarted,
            Some(Obstacle::Copy | Obstacle::TooLarge | Obstacle::Disk) => Self::AsIs,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Now => "Runs now",
            Self::OthersClosed => "Close other apps first",
            Self::Restarted => "Might fit after a restart",
            Self::AsIs => "Won't run as is",
        }
    }
}

/// What to know about a model before choosing it.
fn note(candidate: &Candidate, obstacle: Option<Obstacle>) -> String {
    match obstacle {
        None if candidate.existing() => "On this computer".into(),
        None => "Download".into(),
        Some(Obstacle::Memory(missing) | Obstacle::Scarce(missing)) => {
            format!("Needs {} more memory", size(missing))
        }
        Some(Obstacle::Copy) => "Needs another copy".into(),
        Some(Obstacle::TooLarge) => "Too big for this computer".into(),
        Some(Obstacle::Disk) => "Not enough disk space".into(),
    }
}

/// The memory the model lacks, if that's all it lacks.
fn missing(scan: &Assessment, candidate: &Candidate) -> Option<u64> {
    scan.obstacle(candidate)?.missing()
}

/// True if the model can be downloaded now, but tested only with other programs
/// closed.
fn waits_for_memory(scan: &Assessment, candidate: &Candidate) -> bool {
    !candidate.existing() && missing(scan, candidate).is_some()
}

/// What makes a model fast for its size, if anything does, and what that means.
fn kinds(candidate: &Candidate) -> Option<(&'static str, &'static str)> {
    const MOE: &str = "Mixture of experts: each word of a reply uses only a small part of the \
                       model, so it's fast for its size.";
    const MTP: &str = "Multi-token prediction: the model guesses several words ahead and checks \
                       them at once. Setup times it with and without, and keeps the faster way.";
    const BOTH: &str = "Mixture of experts: each word of a reply uses only a small part of the \
                        model, so it's fast for its size.\n\nMulti-token prediction: the model \
                        guesses several words ahead and checks them at once. Setup times it with \
                        and without, and keeps the faster way.";
    match (candidate.experts(), candidate.mtp()) {
        (true, true) => Some(("MoE and MTP: fast for its size", BOTH)),
        (true, false) => Some(("MoE: fast for its size", MOE)),
        (false, true) => Some(("MTP: can reply faster", MTP)),
        (false, false) => None,
    }
}

/// What it says of a model that can see pictures.
const SEES: (&str, &str) = (
    "Sees pictures",
    "It can read the pictures you attach, such as photos and screenshots. Setup downloads the \
     small file that lets it see (its projector) with it.",
);

/// What `apps` use together.
fn total<'a>(apps: impl IntoIterator<Item = &'a OpenApp>) -> u64 {
    apps.into_iter().map(|app| app.bytes).sum()
}

/// What closing every app would free, if Anvil can tell.
fn closable() -> Option<u64> {
    open_apps::KNOWN.then(|| total(&open_apps::list()))
}

/// Why the test can't start after closing apps. `open`: those that didn't close.
fn still_short(open: &str, model: &str, available: u64, lacks: u64) -> String {
    let short = format!(
        "{model} needs about {} of free memory, and {} is free",
        size(available + lacks),
        size(available)
    );
    if open.is_empty() {
        format!("{short} with the apps closed. The system and background programs use the rest.")
    } else {
        format!(
            "{short}. Still open: {open}. Look whether it's asking you something, then try again."
        )
    }
}

/// The computer as it is now, with what's open now.
async fn measure(scan: &Assessment) -> anyhow::Result<Assessment> {
    let scan = scan.clone();
    let measured = tokio::task::spawn_blocking(move || {
        let mut scan = scan.measured_again()?;
        scan.closable = closable();
        anyhow::Ok(scan)
    });
    measured.await?
}

/// Where the model runs on this computer, and how fast.
fn outlook(scan: &Assessment, candidate: &Candidate, purpose: Purpose) -> String {
    let (outlook, when) = match scan.obstacle(candidate) {
        Some(Obstacle::Memory(_)) => {
            let outlook = scan.idle().outlook(candidate, purpose);
            (outlook, "With other apps closed: ")
        }
        Some(Obstacle::Scarce(_)) => {
            let mut scan = scan.clone();
            scan.closable = None;
            let outlook = scan.idle().outlook(candidate, purpose);
            (outlook, "After a restart, at best: ")
        }
        _ => (scan.outlook(candidate, purpose), ""),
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
            let result = first_run::home().and_then(|root| {
                let mut scan = Assessment::scan(root, config.as_ref(), online)?;
                scan.closable = closable();
                Ok(scan)
            });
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
            freeing: None,
            free_next: false,
            prefer: None,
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
                    // A better model that's out, as Settings said.
                    if let Some(name) = setup.prefer.take() {
                        let same = |c: &Candidate| !c.existing() && c.name() == name;
                        if let Some(index) = setup.choices.iter().position(same) {
                            setup.selected = index;
                        }
                    }
                    // After a download and a rescan, go on with that model.
                    if let Some(file) = setup.downloaded.take() {
                        let same = |c: &Candidate| matches!(c, Candidate::Existing(model) if model.path == file);
                        setup.selected = setup.choices.iter().position(same).unwrap_or(0);
                    }
                    setup.scan = Some(scan);
                    if std::mem::take(&mut setup.free_next) {
                        setup.choose_apps();
                    }
                }
                Event::Measured(scan) => setup.scan = Some(scan),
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
                            // A model for code: you write code.
                            if setup.purpose == Purpose::Coding {
                                self.prefs.developer = true;
                            }
                            setup.passed = Some(format!(
                                "{}\n\nIn the model list it's called {}.",
                                verified.summary,
                                setup.purpose.key()
                            ));
                        }
                        Err(error) => setup.error = Some(error),
                    }
                }
                Event::Failed { candidate, message } => {
                    setup.working = false;
                    // Setup saved it for the next scan; this one is still open.
                    if let Some(scan) = &mut setup.scan {
                        Arc::make_mut(scan).note_failed(&candidate, setup.purpose);
                    }
                    setup.error = Some(setup.move_on(message));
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
            // Chosen apps to close first, if you came from there.
            let apps = setup.freeing.take().map(|apps| {
                let chosen = apps.into_iter().filter(|(_, close)| *close);
                chosen.map(|(app, _)| app).collect::<Vec<_>>()
            });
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
                let mut scan = scan;
                let mut short = None;
                if let Some(apps) = apps {
                    open_apps::ask_to_quit(&apps);
                    // An app that won't close holds nothing up if the others
                    // were enough. Otherwise it gets more time.
                    for limit in [open_apps::SOON, open_apps::PATIENCE] {
                        let open = open_apps::wait(&apps, limit, &token, &report).await;
                        if let Ok(measured) = measure(&scan).await {
                            scan = Arc::new(measured);
                            let _ = tx.send(Event::Measured(scan.clone()));
                        }
                        let lacks = missing(&scan, &candidate);
                        short = match (open, lacks) {
                            (Err(error), _) => Some(format!("{error:#}")),
                            (_, None) => None,
                            (Ok(open), Some(lacks)) => {
                                Some(still_short(&open, candidate.name(), scan.available, lacks))
                            }
                        };
                        if short.is_none() || token.is_cancelled() {
                            break;
                        }
                    }
                }
                let finished = if let Some(short) = short {
                    Event::Finished(Err(short))
                } else if waits_for_memory(&scan, &candidate) {
                    match first_run::download(&scan, &candidate, &token, report).await {
                        Ok(file) => Event::Downloaded(file),
                        Err(error) => Event::Finished(Err(format!("{error:#}"))),
                    }
                } else {
                    match first_run::configure(&scan, &candidate, purpose, &token, report).await {
                        Ok(verified) => Event::Finished(Ok(Box::new(verified))),
                        Err(error) if error.is::<first_run::ModelFailed>() => Event::Failed {
                            candidate: Box::new(candidate),
                            message: format!("{error:#}"),
                        },
                        Err(error) => Event::Finished(Err(format!("{error:#}"))),
                    }
                };
                let _ = tx.send(finished);
                ctx.request_repaint();
            });
        }
        if action == Some(Choice::Free) && setup.downloaded.is_none() {
            setup.choose_apps();
        } else if action == Some(Choice::Back) {
            setup.freeing = None;
        }
        if action == Some(Choice::Close) {
            self.prefs.setup_seen = true;
        } else if action == Some(Choice::Rescan) {
            self.open_model_setup(ctx);
            if let Some(again) = &mut self.model_setup {
                again.purpose = setup.purpose;
                again.downloaded = setup.downloaded.take();
            }
        } else if action == Some(Choice::Free) && setup.downloaded.is_some() {
            // The list doesn't have the downloaded file yet.
            self.open_model_setup(ctx);
            if let Some(again) = &mut self.model_setup {
                again.purpose = setup.purpose;
                again.downloaded = setup.downloaded.take();
                again.free_next = true;
            }
        } else {
            self.model_setup = Some(setup);
        }
    }
}

/// Where the scores come from. Its license asks for this credit.
const ARENA: &str = "https://huggingface.co/datasets/lmarena-ai/leaderboard-dataset";

const FREE: &str = "Free up memory…";

const NOTHING_FITS: &str = "This computer doesn't have enough memory for the models Anvil knows. \
                            You can still try a small model file of your own.";

#[derive(PartialEq)]
enum Choice {
    Test,
    Rescan,
    /// Choose apps to close.
    Free,
    /// Not after all.
    Back,
    Close,
}

impl Setup {
    fn choose_from(&mut self, scan: &Assessment) {
        self.choices = scan.choices(self.purpose);
        self.out_of_reach = scan.out_of_reach(self.purpose);
        // Go on with a model you already downloaded, if it can run here. In the
        // list it may be far down, below all that run without closing anything.
        let go_on = |candidate: &Candidate| {
            scan.unfinished(candidate)
                && matches!(scan.obstacle(candidate), None | Some(Obstacle::Memory(_)))
        };
        let fresh = |candidate: &Candidate| !scan.failed(candidate, self.purpose);
        let first = |good: &dyn Fn(&Candidate) -> bool| self.choices.iter().position(good);
        self.selected = first(&|c| go_on(c) && fresh(c))
            .or_else(|| first(&fresh))
            .unwrap_or(0);
    }

    /// After a model failed its check: selects the next one that runs now,
    /// and says so beside why. Nothing starts until you choose it.
    fn move_on(&mut self, failure: String) -> String {
        let Some(scan) = self.scan.clone() else {
            return failure;
        };
        let runs = |c: &Candidate| !scan.failed(c, self.purpose) && scan.problem(c).is_none();
        let Some(next) = self.choices.iter().position(runs) else {
            return failure;
        };
        self.selected = next;
        let candidate = &self.choices[next];
        let bytes = scan.download_bytes(candidate);
        let (what, button) = if bytes > 0 {
            (format!("a {} download", size(bytes)), "Download and test")
        } else {
            ("already on this computer".into(), "Test model")
        };
        format!(
            "{failure}\n\nThe next model that runs here is selected: {} ({what}). {button} \
             tries it.",
            candidate.name()
        )
    }

    /// Shows the open apps, unless the model has the memory it needs.
    fn choose_apps(&mut self) {
        let candidate = self.choices.get(self.selected);
        if let (Some(scan), Some(candidate)) = (&self.scan, candidate)
            && missing(scan, candidate).is_some()
        {
            // None is chosen yet: only you know what you still need.
            let apps = open_apps::list().into_iter().map(|app| (app, false));
            self.freeing = Some(apps.collect());
            self.error = None;
        }
    }

    /// The apps to choose from, and what that frees.
    fn apps(&mut self, ui: &mut egui::Ui) {
        let (Some(scan), Some(candidate)) = (&self.scan, self.choices.get(self.selected)) else {
            return;
        };
        let missing = missing(scan, candidate).unwrap_or(0);
        let Some(apps) = &mut self.freeing else {
            return;
        };
        ui.label(format!(
            "{} needs {} more memory. Choose apps to close, and Anvil asks them to quit. They \
             can still ask you about unsaved work.",
            candidate.name(),
            size(missing)
        ));
        ui.add_space(12.0);
        if apps.is_empty() {
            ui.label("No other apps are open.");
        }
        for (app, close) in apps.iter_mut() {
            ui.checkbox(close, format!("{}  ·  {}", app.name, size(app.bytes)));
        }
        ui.add_space(12.0);
        let all = total(apps.iter().map(|(app, _)| app));
        let chosen = total(apps.iter().filter(|(_, close)| *close).map(|(app, _)| app));
        if all < missing {
            ui.label(format!(
                "Together they use {}, so closing them all isn't enough. A restart may free \
                 more. A smaller model is the safer choice.",
                size(all)
            ));
        } else if chosen >= missing {
            ui.label(format!(
                "Frees about {}. That should be enough.",
                size(chosen)
            ));
        } else {
            ui.weak(format!(
                "Frees about {} of {}.",
                size(chosen),
                size(missing)
            ));
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        // While a rescan looks for it, the spinner is shown.
        let downloaded = self.downloaded.is_some() && self.scan.is_some();
        let title = if self.passed.is_some() {
            "Your model is ready"
        } else if downloaded {
            "Your model is downloaded"
        } else if self.freeing.is_some() && !self.working {
            "Free up memory"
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
        if self.freeing.is_some() {
            self.apps(ui);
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
                        Candidate::Existing(_)
                            if scan.mtp_bytes(candidate) + scan.mmproj_bytes(candidate) > 0 =>
                        {
                            let files = [
                                (scan.mtp_bytes(candidate) > 0).then_some("MTP file"),
                                (scan.mmproj_bytes(candidate) > 0)
                                    .then_some("file to see pictures"),
                            ];
                            let files: Vec<_> = files.into_iter().flatten().collect();
                            format!("  ·  {}", files.join(" and "))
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
                if waits_for_memory(scan, candidate)
                    && !matches!(scan.obstacle(candidate), Some(Obstacle::Scarce(_)))
                {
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
                if open_apps::KNOWN && widgets::primary_button(ui, FREE).clicked() {
                    action = Some(Choice::Free);
                }
                let rescan = if open_apps::KNOWN {
                    ui.button("Rescan computer")
                } else {
                    widgets::primary_button(ui, "Rescan computer")
                };
                if rescan.clicked() {
                    action = Some(Choice::Rescan);
                }
                if ui.button("Later").clicked() {
                    action = Some(Choice::Close);
                }
            });
            return action;
        }
        if let Some(apps) = &self.freeing {
            let mut action = None;
            let chosen = apps.iter().any(|(_, close)| *close);
            ui.horizontal_wrapped(|ui| {
                let close = ui.add_enabled_ui(chosen, |ui| {
                    widgets::primary_button(ui, "Close apps and test")
                });
                if close.inner.clicked() {
                    action = Some(Choice::Test);
                }
                if ui.button("Back").clicked() {
                    action = Some(Choice::Back);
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
                let can_free = open_apps::KNOWN && missing(scan, candidate).is_some();
                if can_free && candidate.existing() {
                    // Nothing to download, and a test can't start yet.
                    if widgets::primary_button(ui, FREE).clicked() {
                        action = Some(Choice::Free);
                    }
                } else {
                    let ready = waits || scan.problem(candidate).is_none();
                    let start = ui.add_enabled_ui(ready, |ui| widgets::primary_button(ui, label));
                    if start.inner.clicked() {
                        action = Some(Choice::Test);
                    }
                    if can_free && ui.button(FREE).clicked() {
                        action = Some(Choice::Free);
                    }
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
                let failed: Vec<_> = self
                    .choices
                    .iter()
                    .map(|c| scan.failed(c, self.purpose))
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
                        let note = if failed[i] {
                            "Failed its check here".into()
                        } else {
                            note(candidate, obstacle)
                        };
                        let label = format!(
                            "{}  ·  {}  ·  {note}",
                            candidate.name(),
                            size(candidate.bytes()),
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
            if let Some((kinds, explained)) = kinds(candidate) {
                ui.weak(kinds).on_hover_text(explained);
            }
            if candidate.sees() {
                ui.weak(SEES.0).on_hover_text(SEES.1);
            }
            if scan.failed(candidate, self.purpose) {
                ui.label("It failed its check here. Testing it again may go the same way.");
            } else if scan.unfinished(candidate) {
                ui.label("You downloaded this model. It still has to pass its test.");
            }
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

/// For tests elsewhere in the window.
#[cfg(test)]
impl Setup {
    /// Reads `scan` next, in place of the dialog's own scan of the machine
    /// the tests run on, which is left unread whenever it comes.
    pub(super) fn scanned_instead(&mut self, scan: Assessment) {
        let (tx, rx) = mpsc::channel();
        self.tx = tx;
        self.rx = rx;
        let _ = self.tx.send(Event::Scanned(Ok(Arc::new(scan))));
    }

    /// The model the list has selected.
    pub(super) fn selected_name(&self) -> Option<&str> {
        self.choices.get(self.selected).map(Candidate::name)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use anvil_config::Config;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::super::model_news::tests::computer;
    use super::super::ui_tests::{demo, frames, picture};
    use super::*;

    fn yours() -> (Config, PathBuf) {
        let text = include_str!("../../../../anvil.toml");
        let path = PathBuf::from("anvil.toml");
        (Config::from_toml(text, &path).unwrap(), path)
    }

    /// Not the computer running this test: Anvil's list, and a processor whose
    /// memory each test says. Its own scan only works where setup does.
    fn laptop(root: &Path) -> Assessment {
        let mut scan = computer(root);
        (scan.phone, scan.closable) = (false, None);
        scan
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
        let mut scan = laptop(project.path());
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
        if open_apps::KNOWN {
            h.get_by_label(FREE);
        }
        // The rescan remembers which one it was.
        h.get_by_label("Rescan computer").click();
        frames(&mut h, 1);
        let setup = h.state().model_setup.as_ref().unwrap();
        assert!(setup.scan.is_some() || setup.downloaded == Some(file));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn you_choose_which_apps_to_close_for_a_model() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo(project.path());
        let mut scan = Assessment::scan(project.path().into(), None, false).unwrap();
        (scan.ram, scan.available, scan.vram) = (18 * GIB, 6 * GIB, 0);
        (scan.disk, scan.installed_runtime) = (200 * GIB, None);
        (scan.closable, scan.local) = (Some(3 * GIB), Vec::new());
        let ctx = h.ctx.clone();
        h.state_mut().open_model_setup(&ctx);
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        (setup.tx, setup.rx) = mpsc::channel();
        setup.tx.send(Event::Scanned(Ok(Arc::new(scan)))).unwrap();
        frames(&mut h, 4);
        let choose = |h: &mut egui_kittest::Harness<'_, App>, group| {
            let setup = h.state_mut().model_setup.as_mut().unwrap();
            let scan = setup.scan.clone().unwrap();
            let of = |c: &Candidate| Group::of(scan.obstacle(c)) == group;
            setup.selected = setup.choices.iter().position(of).unwrap();
            frames(h, 4);
        };
        // More than closing every app would free: it says so before a download.
        choose(&mut h, Group::Restarted);
        picture(&mut h, "setup-scarce");
        h.get_by_label_contains("After a restart, at best");
        h.get_by_label_contains("even with your open apps closed");

        choose(&mut h, Group::OthersClosed);
        h.get_by_label(FREE).click();
        frames(&mut h, 4);
        // Apps of our own making: a test closes nobody's.
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        assert!(
            setup
                .freeing
                .as_ref()
                .unwrap()
                .iter()
                .all(|(_, close)| !close)
        );
        let apps = [("Browser", 2200), ("Chat", 700), ("Notes", 90)];
        let apps = apps.map(|(name, mib)| (OpenApp::example(name, mib << 20), false));
        setup.freeing = Some(apps.into());
        frames(&mut h, 4);
        let off = |h: &egui_kittest::Harness<'_, App>| {
            let button = h.get_by_label("Close apps and test");
            button.accesskit_node().is_disabled()
        };
        assert!(off(&h));
        h.get_by_label_contains("Browser").click();
        frames(&mut h, 4);
        picture(&mut h, "setup-free-memory");
        assert!(!off(&h));
        h.get_by_label("Back").click();
        frames(&mut h, 4);
        h.get_by_label("Set up a local model");
        assert!(h.state().model_setup.as_ref().unwrap().freeing.is_none());
    }

    #[test]
    fn setup_goes_on_with_a_model_you_downloaded() {
        let project = tempfile::tempdir().unwrap();
        let models = project.path().join("models");
        std::fs::create_dir(&models).unwrap();
        std::fs::write(models.join("mine.gguf"), "GGUF").unwrap();
        let mut h = demo(project.path());
        let mut scan = laptop(project.path());
        (scan.ram, scan.available, scan.vram) = (18 * GIB, 8 * GIB, 0);
        scan.disk = 200 * GIB;
        let ctx = h.ctx.clone();
        h.state_mut().open_model_setup(&ctx);
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        (setup.tx, setup.rx) = mpsc::channel();
        setup.tx.send(Event::Scanned(Ok(Arc::new(scan)))).unwrap();
        frames(&mut h, 4);
        let setup = h.state().model_setup.as_ref().unwrap();
        // Better ones come before it in the list.
        assert_ne!(setup.selected, 0);
        assert_eq!(setup.choices[setup.selected].name(), "mine");
        h.get_by_label_contains("You downloaded this model");
    }

    #[test]
    fn after_a_model_fails_its_check_the_next_one_is_offered() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo(project.path());
        // The list that comes with Anvil, on a laptop with room for several.
        let mut scan = laptop(project.path());
        (scan.ram, scan.available, scan.vram) = (18 * GIB, 8 * GIB, 0);
        (scan.disk, scan.installed_runtime) = (200 * GIB, None);
        scan.local.clear();
        let ctx = h.ctx.clone();
        h.state_mut().open_model_setup(&ctx);
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        (setup.tx, setup.rx) = mpsc::channel();
        setup.tx.send(Event::Scanned(Ok(Arc::new(scan)))).unwrap();
        frames(&mut h, 4);
        let setup = h.state().model_setup.as_ref().unwrap();
        let first = setup.choices[setup.selected].clone();
        let file = first.file_name().unwrap().to_owned();

        let failure = "Model setup failed: The model did not answer a simple question \
                       correctly. Try a smaller model or another model for this purpose.";
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        setup.working = true;
        let failed = Event::Failed {
            candidate: Box::new(first.clone()),
            message: failure.into(),
        };
        setup.tx.send(failed).unwrap();
        frames(&mut h, 4);
        picture(&mut h, "setup-next-model");
        let setup = h.state().model_setup.as_ref().unwrap();
        let next = &setup.choices[setup.selected];
        let scan = setup.scan.clone().unwrap();
        assert_ne!(next.file_name(), Some(file.as_str()));
        assert!(scan.problem(next).is_none());
        // Why, what comes next, and that it waits for you.
        h.get_by_label_contains("did not answer a simple question correctly");
        h.get_by_label_contains(&format!(
            "The next model that runs here is selected: {}",
            next.name()
        ));
        assert!(
            !h.get_by_label("Download and test")
                .accesskit_node()
                .is_disabled()
        );
        assert!(!h.state().model_setup.as_ref().unwrap().working);

        // In the list it's marked, and choosing it again says how it went.
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        setup.selected = setup
            .choices
            .iter()
            .position(|c| c.file_name() == Some(&file))
            .unwrap();
        frames(&mut h, 4);
        h.get_by_label_contains("It failed its check here");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model to set up")
            .click();
        frames(&mut h, 4);
        let name = format!("{}  ·  ", first.name());
        let row = h.get_by_label_contains(&name);
        let row = row.accesskit_node().label().unwrap_or_default();
        assert!(row.ends_with("Failed its check here"), "{row}");
        h.key_press(egui::Key::Escape);
        frames(&mut h, 2);

        // Only for what it failed: coding is another check.
        assert!(scan.failed(&first, Purpose::Chat));
        assert!(!scan.failed(&first, Purpose::Coding));
        // Choosing again, as a later start of Anvil does with what setup saved,
        // passes it by.
        let setup = h.state_mut().model_setup.as_mut().unwrap();
        setup.purpose = Purpose::Coding;
        setup.choose_from(&scan);
        setup.purpose = Purpose::Chat;
        setup.choose_from(&scan);
        assert_ne!(
            setup.choices[setup.selected].file_name(),
            Some(file.as_str())
        );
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
