//! The window: tasks on the left, the thread in the middle with the composer
//! under it, the Changes panel on the right, the status bar at the bottom.
//!
//! `App::ui` runs every frame. It takes in what the runs sent, then draws
//! everything from the app's data. Clicks change the data; the next frame
//! shows the change.

use std::path::{Path, PathBuf};

use anvil_agent::{Agent, AgentError, AgentEvent, Approval, Outcome, Sandbox, Settings};
use anvil_config::{Config, Profile, RouteConfig};
use anvil_llm::CancellationToken;
use anvil_sandbox::SandboxError;
use anvil_setup::route::{Pick, Request as ModelRequest, prepare};
use anvil_setup::{Build, SetupError, agent_settings, client_for, tool_settings};
use anvil_tools::Toolbox;
use anyhow::{Context as _, Result, bail};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, RichText, Ui};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::oneshot;

use crate::changes::{self, Finished, Request};
use crate::models::{self, Light, Models, State};
use crate::palette::{self, Command, Palette};
use crate::status::{Gpu, budget_meter};
use crate::task::Task;
use crate::thread::{Item, Status};
use crate::view::{self, Click};
use crate::{demo, theme};

/// From the command line.
pub struct Options {
    pub demo: bool,
    pub config: Option<PathBuf>,
    pub profile: Option<String>,
    pub project: Option<PathBuf>,
}

/// What the agent may do on its own: the composer's mode switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    /// Read-only: no edits, no commands.
    Ask,
    /// Edits; asks before any command but the verify command.
    #[default]
    Agent,
    /// Edits, and the allowed commands run without asking too.
    Auto,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Ask => "Ask",
            Mode::Agent => "Agent",
            Mode::Auto => "Auto",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Mode::Ask => {
                "Read-only: the agent reads and answers, but edits nothing and runs nothing"
            }
            Mode::Agent => "Edits in the sandbox; asks before running commands",
            Mode::Auto => {
                "Edits, and the allowed commands (anvil.toml, and those you always allow) run without asking"
            }
        }
    }
}

/// Kept between runs (eframe saves it).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: theme::Choice,
    /// Recent projects, the latest first.
    pub projects: Vec<PathBuf>,
    pub project: Option<PathBuf>,
    pub mode: Mode,
    /// The model for new tasks; None: Anvil picks one for each task (Auto).
    pub profile: Option<String>,
    /// The two Auto picks from, if not anvil.toml's.
    pub everyday: Option<String>,
    pub coding: Option<String>,
    pub show_changes: bool,
    /// Work in a sandbox when the project is a git repository.
    pub sandbox: bool,
    /// Overrides for new tasks; None (or "") keeps anvil.toml's.
    pub reasoning_effort: Option<String>,
    pub max_steps: Option<u32>,
    pub verify: String,
    /// Commands you said to always allow.
    pub always: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: theme::Choice::default(),
            projects: Vec::new(),
            project: None,
            mode: Mode::default(),
            profile: None,
            everyday: None,
            coding: None,
            show_changes: true,
            sandbox: true,
            reasoning_effort: None,
            max_steps: None,
            verify: String::new(),
            always: Vec::new(),
        }
    }
}

pub struct App {
    /// Owned here so it lives as long as the window; taken on exit.
    runtime: Option<Runtime>,
    handle: Handle,
    config: Option<(Config, PathBuf)>,
    config_error: Option<String>,
    demo: bool,
    prefs: Prefs,
    tasks: Vec<Task>,
    current: Option<usize>,
    composer: String,
    focus_composer: bool,
    project_input: String,
    /// The project's files, for @ suggestions.
    files: Vec<String>,
    files_job: Option<oneshot::Receiver<Vec<String>>>,
    palette: Option<Palette>,
    settings_open: bool,
    /// The latest problem, shown above the thread until dismissed.
    error: Option<String>,
    /// None in the demo, and without an anvil.toml.
    models: Option<Models>,
    gpu: Gpu,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, options: Options, runtime: Runtime) -> Self {
        let ctx = &cc.egui_ctx;
        theme::install(ctx);
        let mut prefs: Prefs = cc
            .storage
            .and_then(|storage| eframe::get_value(storage, eframe::APP_KEY))
            .unwrap_or_default();
        theme::choose(ctx, prefs.theme);
        if options.profile.is_some() {
            prefs.profile = options.profile;
        }

        let cwd = std::env::current_dir().unwrap_or_default();
        let loaded = Config::find(options.config.as_deref(), &cwd)
            .and_then(|path| Config::load(&path).map(|config| (config, path)));
        let (config, config_error) = match loaded {
            Ok(loaded) => (Some(loaded), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let handle = runtime.handle().clone();
        let models = config
            .as_ref()
            .filter(|_| !options.demo)
            .map(|(config, _)| Models::watch(config.clone(), &handle, ctx));

        let mut app = Self {
            runtime: Some(runtime),
            handle,
            config,
            config_error,
            demo: options.demo,
            prefs,
            tasks: Vec::new(),
            current: None,
            composer: String::new(),
            focus_composer: true,
            project_input: String::new(),
            files: Vec::new(),
            files_job: None,
            palette: None,
            settings_open: false,
            error: None,
            models,
            gpu: Gpu::watch(ctx),
        };
        if app.demo {
            app.composer = demo::TASK.to_string();
        }
        let project = options.project.or(app.prefs.project.clone()).unwrap_or(cwd);
        app.open_project(project);
        app
    }

    /// Makes `path` the current project, and lists the sandboxes earlier
    /// runs left in it.
    fn open_project(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.error = Some(format!("{} is not a folder", path.display()));
            return;
        }
        self.prefs.projects.retain(|known| known != &path);
        self.prefs.projects.insert(0, path.clone());
        self.prefs.projects.truncate(8);
        self.prefs.project = Some(path.clone());

        if !self.demo
            && let Ok(earlier) = Sandbox::list(&path)
        {
            for info in earlier {
                let known = self.tasks.iter().any(|task| {
                    task.sandbox
                        .as_ref()
                        .is_some_and(|sandbox| sandbox.id() == info.id)
                });
                if !known && let Ok(sandbox) = Sandbox::open(&path, &info.id) {
                    self.tasks
                        .push(Task::earlier(sandbox, path.clone(), info.steps));
                }
            }
        }

        let (done, job) = oneshot::channel();
        let root = path.clone();
        self.handle.spawn_blocking(move || {
            let _ = done.send(project_files(&root, 20_000));
        });
        self.files_job = Some(job);
    }

    fn current_task(&mut self) -> Option<&mut Task> {
        self.current.and_then(|index| self.tasks.get_mut(index))
    }

    /// The two models Auto picks from; None if anvil.toml has no `[route]`.
    fn roles(&self) -> Option<RouteConfig> {
        let (config, _) = self.config.as_ref()?;
        let prefs = &self.prefs;
        models::roles(config, prefs.everyday.as_deref(), prefs.coding.as_deref())
    }

    /// The profile a new task gets if no model is open yet: the status bar's
    /// "Load" loads this one.
    fn next_profile(&self) -> Option<String> {
        let (config, _) = self.config.as_ref()?;
        let pick = models::pick(config, self.prefs.profile.as_deref());
        Some(match (pick, self.roles()) {
            (Pick::Profile(name), _) => name,
            (_, Some(roles)) if self.prefs.mode == Mode::Ask => roles.everyday,
            (_, Some(roles)) => roles.coding,
            (_, None) => config.profile.clone(),
        })
    }

    /// Starts a task from the composer's text.
    fn send(&mut self, ctx: &egui::Context) {
        let text = self.composer.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.tasks.iter().any(Task::running) {
            // One server slot: two runs at once would take turns and spoil
            // each other's prompt cache.
            self.error = Some("A task is still running: wait for it, or stop it (Esc).".into());
            return;
        }
        if self.models.as_ref().is_some_and(Models::busy) {
            self.error = Some("A model is still loading or closing: wait for it (below).".into());
            return;
        }
        let Some(project) = self.prefs.project.clone() else {
            self.error = Some("Open a project folder first (left).".into());
            return;
        };
        let started = if self.demo {
            let mut task = Task::start(&text, project, None, demo::play, &self.handle, ctx);
            task.demo = true;
            Ok(task)
        } else {
            self.start_agent(&text, project, ctx)
        };
        match started {
            Ok(task) => {
                self.tasks.push(task);
                self.current = Some(self.tasks.len() - 1);
                self.composer.clear();
                self.error = None;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn start_agent(&self, text: &str, project: PathBuf, ctx: &egui::Context) -> Result<Task> {
        let Some((config, _)) = &self.config else {
            bail!("no anvil.toml was found, so there's no model to run (try --demo)");
        };
        let Some(host) = self.models.as_ref().map(Models::host) else {
            bail!("the demo has no model to run");
        };
        let mut notes = Vec::new();
        let sandbox = if self.prefs.sandbox
            && config.sandbox.enabled
            && self.prefs.mode != Mode::Ask
        {
            match Sandbox::create(&project, &config.sandbox.dir) {
                Ok(sandbox) => Some(sandbox),
                Err(error @ (SandboxError::NotARepo(_) | SandboxError::NoCommits)) => {
                    notes.push(format!(
                        "No sandbox: {error}. Edits go straight to your files, so each one asks first."
                    ));
                    None
                }
                Err(error) => return Err(error).context("could not make a sandbox"),
            }
        } else {
            None
        };
        let build = if sandbox.is_some() {
            Build::Sandbox
        } else {
            Build::Main
        };
        let root = sandbox.as_ref().map_or(project.clone(), Sandbox::project);
        let toolbox = Toolbox::new(&root, tool_settings(&config.tools, build))?;

        // The rest needs the model's profile, and which model this task gets is
        // only known once the run has started: see `prepare`.
        let (prefs, roles) = (self.prefs.clone(), self.roles());
        let pick = models::pick(config, prefs.profile.as_deref());
        let (task_text, with) = (text.to_string(), sandbox.clone());
        let run = move |events, cancel: CancellationToken| async move {
            let config = host.config();
            let failed = |error: SetupError| AgentError::Model(error.to_string());
            let name = match roles {
                // No [route] in anvil.toml: the server is yours to start.
                None => prefs.profile.clone(),
                Some(roles) => {
                    let request = ModelRequest {
                        task: &task_text,
                        pick,
                        read_only: prefs.mode == Mode::Ask,
                        close: false,
                    };
                    let ready = prepare(&host, config, &roles, &request, &events, &cancel)
                        .await
                        .map_err(|error| AgentError::Model(error.to_string()))?;
                    if ready.is_none() {
                        let _ = events.send(AgentEvent::Done(Outcome::Cancelled));
                        return Ok(Outcome::Cancelled);
                    }
                    ready
                }
            };
            let (_, profile) = config
                .profile(name.as_deref())
                .or_else(|_| config.profile(None))
                .map_err(|error| AgentError::Model(error.to_string()))?;
            let settings =
                task_settings(config, profile, &prefs, with.is_some()).map_err(failed)?;
            let mut agent = Agent::new(client_for(profile).map_err(failed)?, toolbox, settings);
            if let Some(sandbox) = with {
                agent = agent.with_sandbox(sandbox);
            }
            agent.run(task_text, events, cancel).await
        };
        let mut task = Task::start(text, project, sandbox, run, &self.handle, ctx);
        task.thread.items.extend(notes.into_iter().map(Item::Note));
        Ok(task)
    }

    /// A palette command, or a request from the Changes panel.
    fn run(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::NewTask => {
                self.current = None;
                self.focus_composer = true;
            }
            Command::Stop => {
                if let Some(task) = self.current_task() {
                    task.stop();
                }
            }
            Command::ToggleChanges => self.prefs.show_changes = !self.prefs.show_changes,
            Command::Apply => self.review(Request::Apply),
            Command::Discard => self.review(Request::Discard),
            Command::UndoApply => self.review(Request::Undo),
            Command::LoadModel | Command::CloseModel if self.tasks.iter().any(Task::running) => {
                self.error = Some("A task is using the model: wait for it, or stop it.".into());
            }
            Command::LoadModel => self.load_model(),
            Command::CloseModel => {
                if let Some(models) = &mut self.models {
                    models.close();
                }
            }
            Command::Settings => self.settings_open = true,
            Command::ToggleTheme => {
                self.prefs.theme = if ctx.theme() == egui::Theme::Dark {
                    theme::Choice::Light
                } else {
                    theme::Choice::Dark
                };
                theme::choose(ctx, self.prefs.theme);
            }
            Command::ModeAsk => self.prefs.mode = Mode::Ask,
            Command::ModeAgent => self.prefs.mode = Mode::Agent,
            Command::ModeAuto => self.prefs.mode = Mode::Auto,
        }
    }

    fn load_model(&mut self) {
        let Some(name) = self.next_profile() else {
            return;
        };
        let Some(models) = &mut self.models else {
            return;
        };
        match models.state() {
            State::Open(open) => {
                let open: Vec<String> = open.into_iter().map(|model| model.name).collect();
                self.error = Some(format!("{} is open: close it first.", open.join(" and ")));
            }
            _ => models.load(&name),
        }
    }

    /// Acts on the current task's changes.
    fn review(&mut self, request: Request) {
        let handle = self.handle.clone();
        let Some(task) = self.current_task() else {
            return;
        };
        if task.demo {
            match request {
                Request::Reload => task.review.load_demo(),
                _ => {
                    task.review.message = Some(("The demo has nothing to apply.".into(), true));
                }
            }
            return;
        }
        if request == Request::Undo {
            task.review.undo(task.project.clone(), &handle);
            return;
        }
        let Some(sandbox) = &task.sandbox else {
            return;
        };
        match request {
            Request::Reload => task.review.reload(sandbox, &handle),
            Request::Apply if !task.running() => task.review.apply(sandbox, &handle),
            Request::Discard if !task.running() => task.review.discard(sandbox, &handle),
            _ => {}
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (palette, send, escape) = ctx.input_mut(|input| {
            (
                input.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::K)),
                input.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter)),
                input.key_pressed(Key::Escape),
            )
        });
        if palette {
            self.palette = match self.palette {
                Some(_) => None,
                None => Some(Palette::default()),
            };
        }
        if send {
            self.send(ctx);
        }
        if escape {
            // Esc closes what's open first; only then it stops the agent.
            if self.palette.is_some() {
                self.palette = None;
            } else if self.settings_open {
                self.settings_open = false;
            } else {
                self.run(Command::Stop, ctx);
            }
        }
    }

    /// Takes in what finished in the background.
    fn poll(&mut self) {
        let always = self.prefs.always.clone();
        for task in &mut self.tasks {
            task.poll(&always, &self.handle);
            match task.review.poll() {
                Some(Finished::Applied(_)) => {
                    task.settled = true;
                    task.applied = true;
                    task.sandbox = None;
                }
                Some(Finished::Discarded) => {
                    task.settled = true;
                    task.sandbox = None;
                }
                Some(Finished::Undone(_)) => task.applied = false,
                None => {}
            }
        }
        if let Some(job) = &mut self.files_job
            && let Ok(files) = job.try_recv()
        {
            self.files = files;
            self.files_job = None;
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.heading(RichText::new("Anvil").color(theme::ACCENT).strong());
        ui.add_space(4.0);
        ui.label(RichText::new("Project").small().weak());
        let shown = self
            .prefs
            .project
            .as_deref()
            .map_or("none".to_string(), folder_name);
        let mut chosen = None;
        let picker = egui::ComboBox::from_id_salt("project")
            .selected_text(shown)
            .width(ui.available_width() - 8.0)
            .show_ui(ui, |ui| {
                for project in &self.prefs.projects {
                    let current = self.prefs.project.as_ref() == Some(project);
                    if ui
                        .selectable_label(current, project.display().to_string())
                        .clicked()
                    {
                        chosen = Some(project.clone());
                    }
                }
            })
            .response;
        view::name_widget(&picker, egui::Role::ComboBox, "Project");
        // Right to left: the button takes its width first, the field the rest.
        // (Sized by hand, the row was 2 points too wide and the panel grew to
        // fit it, every frame.)
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(row, layout, |ui| {
            let open = ui.button("Open");
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.project_input)
                    .hint_text("Open a folder (path)…")
                    .desired_width(ui.available_width()),
            );
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if (open.clicked() || entered) && !self.project_input.trim().is_empty() {
                chosen = Some(PathBuf::from(self.project_input.trim()));
                self.project_input.clear();
            }
        });
        if let Some(project) = chosen {
            self.open_project(project);
        }
        ui.separator();
        if ui
            .button("+ New task")
            .on_hover_text("Ctrl+K for every command")
            .clicked()
        {
            self.current = None;
            self.focus_composer = true;
        }
        ui.add_space(4.0);

        let dark = ui.visuals().dark_mode;
        let mut projects: Vec<PathBuf> = Vec::new();
        for task in &self.tasks {
            if !projects.contains(&task.project) {
                projects.push(task.project.clone());
            }
        }
        let mut select = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for project in &projects {
                egui::CollapsingHeader::new(folder_name(project))
                    .id_salt(project)
                    .default_open(true)
                    .show(ui, |ui| {
                        for (index, task) in self.tasks.iter().enumerate().rev() {
                            if &task.project != project {
                                continue;
                            }
                            let status = task.status();
                            ui.horizontal(|ui| {
                                let color = theme::status_color(status, dark);
                                ui.label(RichText::new("⏺").color(color))
                                    .on_hover_text(theme::status_name(status));
                                let selected = self.current == Some(index);
                                // Cut to the sidebar's width ("…"), or a long
                                // title would widen the sidebar to fit it.
                                let title = egui::Button::selectable(selected, &task.title);
                                let hover =
                                    format!("{}\n{}", task.title, theme::status_name(status));
                                let label = ui.add(title.truncate()).on_hover_text(hover);
                                if label.clicked() {
                                    select = Some(index);
                                }
                            });
                        }
                    });
            }
            if self.tasks.is_empty() {
                ui.label(RichText::new("No tasks yet.").weak());
            }
        });
        if select.is_some() {
            self.current = select;
        }
    }

    fn center(&mut self, ui: &mut Ui) {
        let dark = ui.visuals().dark_mode;
        if let Some(error) = &self.config_error {
            ui.label(
                RichText::new(format!(
                    "Couldn't load anvil.toml: {error}. `--demo` runs without it."
                ))
                .color(theme::bad(dark)),
            );
        }
        let mut dismiss = false;
        if let Some(error) = &self.error {
            ui.horizontal(|ui| {
                ui.label(RichText::new(error).color(theme::bad(dark)));
                if view::icon_button(ui, "🗙", "Dismiss").clicked() {
                    dismiss = true;
                }
            });
        }
        if dismiss {
            self.error = None;
        }
        let always = &mut self.prefs.always;
        let Some(task) = self.current.and_then(|index| self.tasks.get_mut(index)) else {
            welcome(ui, self.demo);
            return;
        };
        let finished = matches!(task.thread.outcome, Some(Outcome::Finished { .. }));
        let waiting = task.waiting();
        let click = view::show(
            ui,
            &mut task.view,
            &task.thread,
            waiting,
            finished,
            &mut task.reply,
        );
        match click {
            Some(Click::Decide(yes)) => task.decide(yes),
            Some(Click::AlwaysAllow(command)) => {
                if !always.contains(&command) {
                    always.push(command);
                }
                task.decide(true);
            }
            Some(Click::Answer) => task.answer(),
            None => {}
        }
    }

    fn composer(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(6.0);
        let field = ui.add(
            egui::TextEdit::multiline(&mut self.composer)
                .id_salt("composer")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text("Describe a task. @path pins a file. Ctrl+Enter sends."),
        );
        if std::mem::take(&mut self.focus_composer) {
            field.request_focus();
        }
        if let Some(partial) = mention(&self.composer) {
            let found = suggest(&self.files, partial, 6);
            if !found.is_empty() {
                let mut pick = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Pin:").weak());
                    for path in found {
                        if ui.small_button(path).clicked() {
                            pick = Some(path.to_string());
                        }
                    }
                });
                if let Some(path) = pick {
                    complete(&mut self.composer, &path);
                    field.request_focus();
                }
            }
        }
        ui.horizontal(|ui| {
            self.model_picker(ui);
            ui.separator();
            ui.label(RichText::new("Mode").weak());
            for mode in [Mode::Ask, Mode::Agent, Mode::Auto] {
                ui.selectable_value(&mut self.prefs.mode, mode, mode.name())
                    .on_hover_text(mode.help());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let running = self
                    .current
                    .and_then(|i| self.tasks.get(i))
                    .is_some_and(Task::running);
                if running {
                    if ui.button("⏹ Stop").on_hover_text("Esc").clicked() {
                        self.run(Command::Stop, ctx);
                    }
                } else if ui
                    .add_enabled(!self.composer.trim().is_empty(), egui::Button::new("Send"))
                    .on_hover_text("Ctrl+Enter")
                    .clicked()
                {
                    self.send(ctx);
                }
                if ui.button("⚙").on_hover_text("Settings").clicked() {
                    self.settings_open = true;
                }
            });
        });
        ui.add_space(4.0);
    }

    fn model_picker(&mut self, ui: &mut Ui) {
        let Some((config, _)) = &self.config else {
            ui.label(RichText::new(if self.demo { "demo" } else { "no model" }).weak());
            return;
        };
        let auto = self
            .roles()
            .map(|roles| format!("Auto ({} or {})", roles.everyday, roles.coding));
        let chosen = match models::pick(config, self.prefs.profile.as_deref()) {
            Pick::Profile(name) => Some(name),
            // No [route]: nothing to pick from, so it's anvil.toml's `profile`.
            _ if auto.is_none() => Some(config.profile.clone()),
            _ => None,
        };
        // Not just "Auto": the mode switch next to it has one too.
        let shown = chosen.clone().unwrap_or("Auto model".into());
        let prefs = &mut self.prefs;
        let picker = egui::ComboBox::from_id_salt("model")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if let Some(auto) = auto
                    && ui.selectable_label(chosen.is_none(), auto).clicked()
                {
                    prefs.profile = None;
                }
                for (name, profile) in &config.profiles {
                    let label = format!("{name} ({})", profile.model);
                    let current = chosen.as_ref() == Some(name);
                    if ui.selectable_label(current, label).clicked() {
                        prefs.profile = Some(name.clone());
                    }
                }
            })
            .response
            .on_hover_text(
                "The model for new tasks. Auto picks one for each task, and stays on the \
                 open model if that will do",
            );
        view::name_widget(&picker, egui::Role::ComboBox, "Model");
    }

    /// The open model, with a button to load, stop or close one.
    fn model_status(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(models) = &self.models else {
            let text = if self.demo {
                "demo: no model"
            } else {
                "no anvil.toml"
            };
            ui.label(RichText::new(text).weak());
            return;
        };
        let dark = ui.visuals().dark_mode;
        let state = models.state();
        let (light, words) = state.words();
        let (dot, color) = match light {
            Light::Ready => ("⏺", theme::good(dark)),
            Light::Busy => ("⏺", theme::status_color(Status::NeedsYou, dark)),
            Light::Off => ("○", ui.visuals().weak_text_color()),
        };
        ui.label(RichText::new(dot).color(color));
        ui.label(words);
        if let Some(error) = models.error() {
            ui.label(RichText::new("failed").color(theme::bad(dark)))
                .on_hover_text(error);
        }
        let running = self.tasks.iter().any(Task::running);
        match state {
            State::Loading(_) => {
                // The seconds count on.
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
                if ui.small_button("Stop loading").clicked() {
                    models.stop_load();
                    // A task loading its own model stops with the load.
                    for task in self.tasks.iter_mut().filter(|task| task.running()) {
                        task.stop();
                    }
                }
            }
            State::Open(open) if !running && !models.busy() => {
                let names: Vec<&str> = open.iter().map(|model| model.name.as_str()).collect();
                let close = ui.small_button("Close").on_hover_text(format!(
                    "Closes {} and frees its memory. If something else uses it (Codex, Claude \
                     Code), that stops too",
                    names.join(" and ")
                ));
                if close.clicked() {
                    self.run(Command::CloseModel, ctx);
                }
            }
            State::NoneOpen if !running && !models.busy() => {
                if let Some(name) = self.next_profile() {
                    let load = ui.small_button(format!("Load {name}")).on_hover_text(
                        "Loads it now, so the next task starts at once. A task also loads its \
                         model by itself",
                    );
                    if load.clicked() {
                        self.run(Command::LoadModel, ctx);
                    }
                }
            }
            _ => {}
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            self.model_status(ui, ctx);
            if let Some(task) = self.current.and_then(|index| self.tasks.get(index)) {
                if let Some(stats) = &task.thread.last {
                    if let Some(speed) = stats.tokens_per_second {
                        ui.separator();
                        ui.label(format!("{speed:.0} tok/s"))
                            .on_hover_text("The latest reply's generation speed");
                    }
                    if let (Some(cached), Some(prompt)) = (stats.cached_tokens, stats.prompt_tokens)
                        && prompt > 0
                    {
                        ui.separator();
                        let rate = 100.0 * f64::from(cached) / f64::from(prompt);
                        ui.label(format!("cache {rate:.0}%")).on_hover_text(format!(
                            "{cached} of the latest prompt's {prompt} tokens came from the KV cache"
                        ));
                    }
                }
                if task.thread.budget.total > 0 {
                    ui.separator();
                    budget_meter(ui, &task.thread.budget);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some((used, total)) = self.gpu.memory() {
                    let gib = |mib: u32| f64::from(mib) / 1024.0;
                    ui.label(format!("VRAM {:.1} / {:.1} GB", gib(used), gib(total)))
                        .on_hover_text("GPU memory in use (nvidia-smi)");
                }
            });
        });
    }

    fn changes(&mut self, ui: &mut Ui) {
        let handle = self.handle.clone();
        let Some(task) = self.current.and_then(|index| self.tasks.get_mut(index)) else {
            ui.heading("Changes");
            ui.label(RichText::new("Pick a task to see what it changed.").weak());
            return;
        };
        if task.thread.changes_stale && !task.review.busy() {
            task.thread.changes_stale = false;
            if task.demo {
                task.review.load_demo();
            } else if let Some(sandbox) = &task.sandbox {
                task.review.reload(sandbox, &handle);
            }
        }
        let has_sandbox = task.sandbox.is_some() || task.demo;
        let can_apply = !task.running() && has_sandbox && !task.settled;
        let no_sandbox = !has_sandbox && !task.settled;
        let request = changes::panel(ui, &mut task.review, can_apply, task.applied, no_sandbox);
        if let Some(request) = request {
            match request {
                Request::Apply => self.run(Command::Apply, ui.ctx()),
                Request::Discard => self.run(Command::Discard, ui.ctx()),
                Request::Undo => self.run(Command::UndoApply, ui.ctx()),
                Request::Reload => self.review(Request::Reload),
            }
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        let found = palette::matching(&palette.query);
        let mut chosen = None;
        let modal = egui::Modal::new(egui::Id::unique("palette")).show(ctx, |ui| {
            ui.set_width(440.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut palette.query)
                    .hint_text("Type a command…")
                    .desired_width(f32::INFINITY),
            );
            field.request_focus();
            let (up, down, enter) = ui.input(|input| {
                (
                    input.key_pressed(Key::ArrowUp),
                    input.key_pressed(Key::ArrowDown),
                    input.key_pressed(Key::Enter),
                )
            });
            if down {
                palette.selected += 1;
            }
            if up {
                palette.selected = palette.selected.saturating_sub(1);
            }
            palette.selected = palette.selected.min(found.len().saturating_sub(1));
            for (index, (command, name)) in found.iter().enumerate() {
                if ui
                    .selectable_label(index == palette.selected, *name)
                    .clicked()
                {
                    chosen = Some(*command);
                }
            }
            if enter {
                chosen = found.get(palette.selected).map(|(command, _)| *command);
            }
        });
        if chosen.is_some() || modal.should_close() {
            self.palette = None;
        }
        if let Some(command) = chosen {
            self.run(command, ctx);
        }
    }

    fn settings(&mut self, ctx: &egui::Context) {
        let mut open = self.settings_open;
        let config_path = self.config.as_ref().map(|(_, path)| path.clone());
        let defaults = self
            .config
            .as_ref()
            .map(|(config, _)| (config.agent.max_steps, config.agent.verify_command.clone()));
        let route = self.config.as_ref().and_then(|(config, _)| {
            let names: Vec<String> = config.profiles.keys().cloned().collect();
            Some((config.route.clone()?, names))
        });
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let prefs = &mut self.prefs;
                egui::Grid::new("settings")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Theme");
                        ui.horizontal(|ui| {
                            for choice in [
                                theme::Choice::System,
                                theme::Choice::Dark,
                                theme::Choice::Light,
                            ] {
                                if ui
                                    .selectable_value(&mut prefs.theme, choice, choice.name())
                                    .changed()
                                {
                                    theme::choose(ctx, choice);
                                }
                            }
                        });
                        ui.end_row();

                        if let Some((route, names)) = &route {
                            let label = "Everyday model";
                            ui.label(label);
                            role_picker(ui, label, &mut prefs.everyday, &route.everyday, names);
                            ui.end_row();
                            let label = "Coding model";
                            ui.label(label);
                            role_picker(ui, label, &mut prefs.coding, &route.coding, names);
                            ui.end_row();
                        }

                        ui.label("Reasoning effort");
                        let shown = prefs
                            .reasoning_effort
                            .clone()
                            .unwrap_or("the profile's".into());
                        let picker = egui::ComboBox::from_id_salt("effort")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut prefs.reasoning_effort,
                                    None,
                                    "the profile's",
                                );
                                for effort in anvil_config::REASONING_EFFORTS {
                                    ui.selectable_value(
                                        &mut prefs.reasoning_effort,
                                        Some(effort.to_string()),
                                        effort,
                                    );
                                }
                            })
                            .response;
                        view::name_widget(&picker, egui::Role::ComboBox, "Reasoning effort");
                        ui.end_row();

                        ui.label("Steps before asking");
                        ui.horizontal(|ui| {
                            let mut own = prefs.max_steps.is_some();
                            let default = defaults.as_ref().map_or(30, |(steps, _)| *steps);
                            if ui.checkbox(&mut own, "set here").changed() {
                                prefs.max_steps = own.then_some(default);
                            }
                            match &mut prefs.max_steps {
                                Some(steps) => {
                                    ui.add(egui::DragValue::new(steps).range(1..=500));
                                }
                                None => {
                                    ui.label(
                                        RichText::new(format!("{default} (anvil.toml)")).weak(),
                                    );
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Verify command");
                        let default = defaults
                            .as_ref()
                            .map(|(_, verify)| verify.clone())
                            .filter(|verify| !verify.is_empty())
                            .unwrap_or("none".into());
                        ui.add(
                            egui::TextEdit::singleline(&mut prefs.verify)
                                .hint_text(format!("anvil.toml: {default}"))
                                .desired_width(260.0),
                        );
                        ui.end_row();

                        ui.label("Sandbox");
                        ui.checkbox(&mut prefs.sandbox, "Work in a git worktree (recommended)");
                        ui.end_row();

                        ui.label("anvil.toml");
                        ui.horizontal(|ui| match &config_path {
                            Some(path) => {
                                ui.label(RichText::new(path.display().to_string()).small());
                                if ui.small_button("Open").clicked() {
                                    open_file(path);
                                }
                            }
                            None => {
                                ui.label(RichText::new("not found").weak());
                            }
                        });
                        ui.end_row();
                    });
                ui.separator();
                ui.label("Commands you always allow");
                let mut remove = None;
                for (index, command) in prefs.always.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if view::icon_button(ui, "🗙", "Stop allowing this command").clicked() {
                            remove = Some(index);
                        }
                        ui.label(RichText::new(command).code());
                    });
                }
                if let Some(index) = remove {
                    prefs.always.remove(index);
                }
                if prefs.always.is_empty() {
                    ui.label(
                        RichText::new("None yet: \"Always allow\" on a command adds it.").weak(),
                    );
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("These apply to tasks you start from now on.")
                        .small()
                        .weak(),
                );
            });
        self.settings_open = open;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        self.poll();

        egui::Panel::bottom("status")
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| self.status_bar(ui, &ctx));
        // A side panel is as wide as its contents were last frame, so each
        // fills its width (`fill`): it keeps the size you dragged it to. The
        // limits keep at least 380 points for the thread in the middle.
        let fill = |ui: &mut Ui| ui.set_min_width(ui.available_width());
        egui::Panel::left("tasks")
            .resizable(true)
            .default_size(240.0)
            .size_range(180.0..=360.0)
            .show(ui, |ui| {
                fill(ui);
                self.sidebar(ui);
            });
        let room = ui.available_width();
        let mut show = self.prefs.show_changes;
        egui::Panel::right("changes")
            .resizable(true)
            .default_size((room * 0.45).max(280.0))
            .size_range(280.0..=(room - 380.0).max(280.0))
            .show_collapsible(ui, &mut show, |ui| {
                fill(ui);
                self.changes(ui);
            });
        self.prefs.show_changes = show;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::Panel::bottom("composer").show(ui, |ui| self.composer(ui, &ctx));
            self.center(ui);
        });
        self.palette(&ctx);
        self.settings(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.prefs);
    }

    fn on_exit(&mut self) {
        // Stop the runs (their commands too), then give them a moment.
        for task in &mut self.tasks {
            task.stop();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(2));
        }
    }
}

/// The agent's settings for a task: anvil.toml's, with the window's on top.
fn task_settings(
    config: &Config,
    profile: &Profile,
    prefs: &Prefs,
    sandboxed: bool,
) -> Result<Settings, SetupError> {
    let effort = prefs.reasoning_effort.as_deref().filter(|e| !e.is_empty());
    let mut settings = agent_settings(config, profile, effort)?;
    if let Some(steps) = prefs.max_steps {
        settings.max_steps = steps;
    }
    if !prefs.verify.trim().is_empty() {
        settings.verify_command = Some(prefs.verify.trim().to_string());
    }
    settings.approval = match (prefs.mode, sandboxed) {
        (Mode::Ask, _) => Approval::ReadOnly,
        // Without a sandbox, an edit reaches your files at once: it asks.
        (_, false) => Approval::Ask,
        (Mode::Agent | Mode::Auto, true) => Approval::Auto,
    };
    if prefs.mode == Mode::Agent {
        settings.allowed_commands.clear();
    }
    let always = prefs.always.iter().cloned();
    settings.allowed_commands.extend(always);
    Ok(settings)
}

/// Picks one of Auto's two models; `None` keeps anvil.toml's.
fn role_picker(
    ui: &mut Ui,
    label: &str,
    choice: &mut Option<String>,
    default: &str,
    names: &[String],
) {
    let keep = format!("{default} (anvil.toml)");
    let picker = egui::ComboBox::from_id_salt(label)
        .selected_text(choice.clone().unwrap_or(keep.clone()))
        .show_ui(ui, |ui| {
            ui.selectable_value(choice, None, keep);
            for name in names {
                ui.selectable_value(choice, Some(name.clone()), name);
            }
        })
        .response
        .on_hover_text("One of the two models Auto picks from");
    view::name_widget(&picker, egui::Role::ComboBox, label);
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or(path.display().to_string(), |name| {
        name.to_string_lossy().into_owned()
    })
}

/// The first screen, before any task.
fn welcome(ui: &mut Ui, demo: bool) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.heading("What should Anvil do?");
        ui.add_space(8.0);
        let tips = [
            "Describe a task below: \"make the tests pass\", \"rename parse to parse_config\".",
            "@path pins a file into the model's context.",
            "Ctrl+Enter sends · Esc stops · Ctrl+K opens every command.",
            "In a git repository, the agent works in a sandbox: review on the right, then apply.",
        ];
        for tip in tips {
            ui.label(RichText::new(tip).weak());
        }
        if demo {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Demo mode: a scripted run with fake events, no model.")
                    .color(theme::ACCENT),
            );
        }
    });
}

/// The @mention being typed at the end of the text, without the @.
pub fn mention(text: &str) -> Option<&str> {
    if text.ends_with(char::is_whitespace) {
        return None;
    }
    let word = text.rsplit(char::is_whitespace).next()?;
    word.strip_prefix('@').filter(|rest| !rest.is_empty())
}

/// Up to `max` files whose path has `partial` in it; names that start with
/// it first.
pub fn suggest<'a>(files: &'a [String], partial: &str, max: usize) -> Vec<&'a str> {
    let partial = partial.to_lowercase();
    let mut found: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|path| path.to_lowercase().contains(&partial))
        .collect();
    let starts = |path: &&str| {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        !name.starts_with(&partial)
    };
    // `sort_by_key` is stable: within each group, the walk's order stays.
    found.sort_by_key(starts);
    found.truncate(max);
    found
}

/// Replaces the @mention at the end of `text` with `@path `.
pub fn complete(text: &mut String, path: &str) {
    if let Some(at) = text.rfind('@') {
        text.truncate(at);
        text.push('@');
        text.push_str(path);
        text.push(' ');
    }
}

/// The project's files (not those git ignores), with / between folders.
fn project_files(root: &Path, max: usize) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let relative = entry.path().strip_prefix(root).ok()?;
            Some(relative.to_string_lossy().replace('\\', "/"))
        })
        .take(max)
        .collect()
}

/// Opens a file with the program the system uses for it.
fn open_file(path: &Path) {
    let opened = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    if let Err(error) = opened {
        tracing::warn!(%error, "could not open {}", path.display());
    }
}

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_is_the_last_word_after_an_at() {
        assert_eq!(mention("fix @src/ma"), Some("src/ma"));
        assert_eq!(mention("fix @src/main.rs "), None);
        assert_eq!(mention("fix @"), None);
        assert_eq!(mention("email me@home"), None);
    }

    #[test]
    fn suggestions_put_name_matches_first() {
        let files = ["src/lib.rs", "src/main.rs", "tests/domain.rs"].map(String::from);
        assert_eq!(suggest(&files, "ma", 5), ["src/main.rs", "tests/domain.rs"]);
        assert_eq!(
            suggest(&files, "MAIN", 5),
            ["src/main.rs", "tests/domain.rs"]
        );
        assert_eq!(suggest(&files, "rs", 1).len(), 1);
    }

    #[test]
    fn completing_replaces_the_mention() {
        let mut text = "look at @src/ma".to_string();
        complete(&mut text, "src/main.rs");
        assert_eq!(text, "look at @src/main.rs ");
    }

    #[test]
    fn old_saved_preferences_still_load() {
        // A field added later is filled from Default (`#[serde(default)]`).
        let prefs: Prefs = serde_json::from_str(r#"{"mode": "Auto"}"#).unwrap();
        assert_eq!(prefs.mode, Mode::Auto);
        assert!(prefs.show_changes);
    }
}
