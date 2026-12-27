//! The window: tasks on the left, the thread in the middle with the composer
//! under it, the side panel on the right, the status bar at the bottom.
//!
//! `App::ui` runs every frame. It takes in what the runs sent, then draws
//! everything from the app's data. Clicks change the data; the next frame
//! shows the change.
//!
//! Here: the app's data, starting runs, the commands. The drawing is in
//! `layout` (the window's parts), `workspace` (the side panel), `files` (its
//! Files and Setup tabs) and `dialogs` (Ctrl+K, Settings, questions).

pub use drafts::Draft;
mod dialogs;
mod documents;
mod drafts;
mod files;
mod flashcards;
mod github;
mod kept_models;
mod layout;
mod model_news;
mod model_setup;
mod plugins;
mod reminders;
mod remote;
mod talk;
mod thinking;
mod tuning;
mod voice;
mod web;
mod workspace;

use std::path::{Path, PathBuf};

use anvil_agent::{
    Agent, AgentError, AgentEvent, Approval, Library, Memory, Outcome, RunningServers, Sandbox,
    Settings,
};
use anvil_config::{Config, ConfigError, Profile, RouteConfig};
use anvil_llm::CancellationToken;
use anvil_sandbox::SandboxError;
use anvil_setup::first_run::Purpose;
use anvil_setup::route::{Pick, Request as ModelRequest, prepare, sees};
use anvil_setup::{Build, SetupError, agent_settings, client_for, tool_settings};
use anvil_tools::Toolbox;
use anyhow::{Context as _, Result, bail};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, Ui};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::oneshot;

use crate::attachments::Attachments;
use crate::changes::{Finished, Request};
use crate::models::{self, Models, Offers, State};
use crate::palette::{Command, Palette};
use crate::status::{Gpu, Power, ServerMemory};
use crate::task::{Always, SavedChat, Task, Turn};
use crate::thread::Item;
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
    /// A direct conversation using the local chat profile.
    Chat,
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
            Mode::Chat => "Chat",
            Mode::Ask => "Ask",
            Mode::Agent => "Agent",
            Mode::Auto => "Auto",
        }
    }

    fn reads_only(self) -> bool {
        matches!(self, Self::Chat | Self::Ask)
    }

    fn help(self) -> &'static str {
        match self {
            Mode::Chat => "Conversation with the local model",
            Mode::Ask => "Reads and answers; changes nothing",
            Mode::Agent => "Edits in a sandbox you review; asks before running commands",
            Mode::Auto => "Edits in a sandbox you review; commands you allow run without asking",
        }
    }
}

/// Kept between runs (eframe saves it).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: theme::Choice,
    setup_seen: bool,
    /// From when setup's models replaced yours in the list: they were on.
    /// [`App::new`] turns it into a choice of models, and then it's false.
    use_setup_models: bool,
    /// Recent projects, the latest first.
    pub projects: Vec<PathBuf>,
    pub project: Option<PathBuf>,
    pub mode: Mode,
    /// The model for new tasks; None: Anvil picks one for each task (Auto).
    pub profile: Option<String>,
    /// The two Auto picks from, if not anvil.toml's.
    pub everyday: Option<String>,
    pub coding: Option<String>,
    /// The side panel is open next to a chat. (It held only the changes once;
    /// the name stays, so saved settings still load.)
    pub show_changes: bool,
    /// The Changes tab shows old and new side by side, not one above the
    /// other.
    pub split_diff: bool,
    /// Work in a sandbox when the project is a git repository.
    pub sandbox: bool,
    /// From before each model had its own: [`App::new`] moves it there.
    #[serde(skip_serializing)]
    reasoning_effort: Option<String>,
    pub thinking: thinking::Levels,
    /// Overrides for new tasks; None (or "") keeps anvil.toml's.
    pub max_steps: Option<u32>,
    pub verify: String,
    /// Commands you said to always allow.
    pub always: Vec<String>,
    plugins: plugins::Preferences,
    web: web::Preferences,
    /// A flashcard shows its reading before you turn it.
    card_readings: bool,
    /// Developer mode: projects, the coding modes, the sandbox and its
    /// changes, files and the terminal, and the settings for them. Off,
    /// Anvil is an everyday assistant, and chats need no folder.
    #[serde(default = "developer_before")]
    pub developer: bool,
    /// The assistant reads what it knows about you, and may add to it.
    #[serde(default = "remember_by_default")]
    pub remember: bool,
    /// The folders the assistant may search: your documents.
    pub documents: Vec<PathBuf>,
    /// Your phone may use Anvil here.
    pub remote: remote::Preferences,
    /// On battery, models think as little as they allow.
    pub save_battery: bool,
    /// Which answers are read aloud by themselves.
    aloud: voice::Aloud,
    /// Which natural voice reads them, once it's here. "": the computer's own.
    voice: String,
}

fn remember_by_default() -> bool {
    true
}

/// Settings saved before there was a choice were a developer's: Anvil was a
/// coding agent then, and nothing they used goes away.
fn developer_before() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: theme::Choice::default(),
            setup_seen: false,
            use_setup_models: false,
            projects: Vec::new(),
            project: None,
            mode: Mode::default(),
            profile: None,
            everyday: None,
            coding: None,
            show_changes: true,
            split_diff: false,
            sandbox: true,
            reasoning_effort: None,
            thinking: Default::default(),
            max_steps: None,
            verify: String::new(),
            always: Vec::new(),
            plugins: Default::default(),
            web: Default::default(),
            card_readings: false,
            developer: false,
            remember: true,
            documents: Vec::new(),
            remote: Default::default(),
            save_battery: true,
            aloud: Default::default(),
            voice: voice::usual(),
        }
    }
}

impl Prefs {
    /// New tasks of this kind go to the model setup added for it.
    fn use_setup_model(&mut self, config: &Config, purpose: Purpose) {
        let name = Some(purpose.key().to_string());
        // Without a [route] there's no Auto to give it any.
        self.profile = name.clone().filter(|_| config.route.is_none());
        match purpose {
            Purpose::Chat => self.everyday = name,
            Purpose::Coding => self.coding = name,
        }
    }
}

/// Your settings with setup's models added to them, or setup's alone.
fn with_setup(yours: Option<&(Config, PathBuf)>, setup: &(Config, PathBuf)) -> (Config, PathBuf) {
    let (config, path) = yours.unwrap_or(setup);
    (config.with_setup(&setup.0), path.clone())
}

/// Whether setup has added a model for this.
fn from_setup(config: &Config, purpose: Purpose) -> bool {
    let profile = config.profiles.get(purpose.key());
    profile.is_some_and(|profile| profile.from_setup)
}

/// Going back to an earlier message: what the dialog asks about.
struct Restore {
    chat: usize,
    /// The message, in the chat's items.
    index: usize,
    /// Put it back in the composer.
    edit: bool,
    /// Files you edited yourself since then: that goes too.
    edits_lost: Vec<String>,
}

/// A question about what you were just doing, in a dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ask {
    /// Close a file with unsaved edits: the folder of its desk, whether
    /// that's Setup's, and the file.
    Close(PathBuf, bool, PathBuf),
    /// Apply, with unsaved edits that would stay out.
    Apply,
    Discard,
    /// Send, with unsaved edits the agent wouldn't see.
    Send,
    /// Let the model search the web, for the first time.
    Web,
    /// Close the window, with unsaved edits.
    Quit,
}

/// What to do once the current chat's background work is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// `true`: unsaved edits may stay behind.
    Send(bool),
    Apply,
}

struct ProjectIndex {
    files: Vec<String>,
    skills: Vec<anvil_agent::Skill>,
}

pub struct App {
    /// Owned here so it lives as long as the window; taken on exit.
    runtime: Option<Runtime>,
    handle: Handle,
    /// The plugins' tool servers, kept running between messages.
    servers: RunningServers,
    /// Anvil's own folder: where chats with no project work. It's where a
    /// first start outside a project put you too.
    own: PathBuf,
    /// What the assistant knows about you (`~/.anvil/memory.md`).
    memory: Option<Memory>,
    /// Your reminders, and what tells you when it's time.
    reminders: reminders::Board,
    /// Your documents, and how far Anvil is with reading them.
    documents: Option<Library>,
    /// It, as Settings shows it while it's open.
    about_you: Option<String>,
    /// Where setup keeps its models (`first_run::home`), on a computer that
    /// sets models up.
    models_root: Option<PathBuf>,
    /// The models in it, as Settings shows them while it's open.
    kept_models: Option<Vec<anvil_setup::first_run::Kept>>,
    /// The one you asked to delete, until you say yes or no.
    deleting_model: Option<anvil_setup::first_run::Kept>,
    /// Why the last one couldn't be deleted.
    kept_error: Option<String>,
    /// What today's model list has that's new here.
    model_news: Option<model_news::ModelNews>,
    /// A newer model file downloading in place of one you have.
    updating: Option<model_news::Updating>,
    /// Settings → Models → Tuning, while it's open.
    tuning: Option<tuning::Tuning>,
    /// Settings → Models: the models elsewhere on this computer.
    elsewhere: Option<kept_models::Elsewhere>,
    config: Option<(Config, PathBuf)>,
    config_error: Option<String>,
    /// No settings file was found: a new computer, not a mistake.
    config_path_missing: bool,
    demo: bool,
    prefs: Prefs,
    tasks: Vec<Task>,
    current: Option<usize>,
    /// The chat whose draft the composer holds (None: New chat's).
    shown: Option<usize>,
    /// New chat's draft, while a chat is shown.
    new_draft: Draft,
    /// The chat you asked to delete, until you confirm.
    deleting: Option<usize>,
    /// The window has no room for the chat and the side panel next to each
    /// other: it shows one of them, the panel if `panel_over`.
    narrow: bool,
    panel_over: bool,
    composer: String,
    focus_composer: bool,
    attachments: Vec<PathBuf>,
    workspace: workspace::Workspace,
    restore: Option<Restore>,
    ask: Option<Ask>,
    /// For which chat, and what.
    after: Option<(usize, After)>,
    /// You said to close the window, unsaved edits or not.
    quit: bool,
    /// The project's files, for @ suggestions.
    files: Vec<String>,
    project_skills: Vec<anvil_agent::Skill>,
    files_job: Option<oneshot::Receiver<ProjectIndex>>,
    palette: Option<Palette>,
    settings_open: bool,
    model_setup: Option<model_setup::Setup>,
    explicit_config: bool,
    project_config: Option<(Config, PathBuf)>,
    plugins: plugins::Manager,
    flashcards: flashcards::Page,
    /// Open from GitHub, or Send to GitHub.
    github: github::Dialog,
    /// The latest problem, shown above the thread until dismissed.
    error: Option<String>,
    /// None in the demo, and without an anvil.toml.
    models: Option<Models>,
    /// How hard each model can think.
    offers: Offers,
    gpu: Gpu,
    /// The model server's RAM, for the status bar where the GPU's isn't known.
    server_memory: Option<ServerMemory>,
    /// Whether this computer runs on its battery.
    power: Power,
    /// Phones using Anvil here.
    remote: remote::Remote,
    /// Listening to you, and reading answers aloud.
    voice: voice::Voice,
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
        // A folder named when Anvil was started is a project to work on.
        if options.project.is_some() {
            prefs.developer = true;
        }
        let own = anvil_setup::first_run::home().map_or_else(
            |_| std::env::temp_dir().join("anvil-workspace"),
            |home| home.join("workspace"),
        );

        let cwd = std::env::current_dir().unwrap_or_default();
        let explicit_config = options.config.is_some();
        let project_file = Config::find(options.config.as_deref(), &cwd)
            .or_else(|error| {
                let usual = std::env::current_exe()
                    .ok()
                    .map(|exe| exe.with_file_name("anvil.toml"))
                    .filter(|path| path.is_file());
                #[cfg(target_os = "macos")]
                let usual = usual.or_else(crate::macos::settings);
                usual.ok_or(error)
            })
            .and_then(|path| Config::load(&path).map(|config| (config, path)));
        let project_config = project_file.as_ref().ok().cloned();
        let setup_file = anvil_setup::first_run::home()
            .ok()
            .map(|dir| dir.join("anvil.toml"))
            .filter(|path| path.is_file() && !explicit_config)
            .map(|path| Config::load(&path).map(|config| (config, path)));
        let first_run = cfg!(any(target_os = "macos", windows))
            && !prefs.setup_seen
            && setup_file.is_none()
            && !options.demo
            && !explicit_config
            && !project_config
                .as_ref()
                .is_some_and(|(config, _)| anvil_setup::first_run::has_model(config));
        // A broken file doesn't take the other's models with it, but says so.
        let (loaded, problem) = match (project_file, setup_file) {
            (yours, Some(Ok(setup))) => {
                let all = with_setup(yours.as_ref().ok(), &setup);
                let broken = |error: &ConfigError| !matches!(error, ConfigError::NotFound { .. });
                (Ok(all), yours.err().filter(broken))
            }
            (Ok(yours), Some(Err(error))) => (Ok(yours), Some(error)),
            (Err(ConfigError::NotFound { .. }), Some(Err(error))) => (Err(error), None),
            (yours, _) => (yours, None),
        };
        let config_path_missing = matches!(loaded, Err(ConfigError::NotFound { .. }));
        let (config, config_error) = match loaded {
            Ok(loaded) => (Some(loaded), None),
            Err(error) => (None, Some(error.to_string())),
        };
        if std::mem::take(&mut prefs.use_setup_models)
            && let Some((config, _)) = &config
        {
            let picked = prefs.profile.take();
            for purpose in [Purpose::Chat, Purpose::Coding] {
                if from_setup(config, purpose) {
                    prefs.use_setup_model(config, purpose);
                }
            }
            prefs.profile = picked.or(prefs.profile);
        }
        if prefs.mode == Mode::Chat
            && !config
                .as_ref()
                .is_some_and(|(config, _)| from_setup(config, Purpose::Chat))
        {
            prefs.mode = Mode::Ask;
        }
        if let Some((config, _)) = &config {
            thinking::move_old_setting(&mut prefs, config);
        }
        let handle = runtime.handle().clone();
        let offers = Offers::default();
        let models = config
            .as_ref()
            .filter(|_| !options.demo)
            .map(|(config, _)| Models::watch(config.clone(), offers.clone(), &handle, ctx));

        let server_memory = models
            .as_ref()
            .map(|models| ServerMemory::watch(models.host(), ctx));
        let mut app = Self {
            runtime: Some(runtime),
            handle,
            servers: RunningServers::new(),
            own,
            memory: Memory::home(),
            reminders: reminders::Board::new(
                anvil_agent::Reminders::home().filter(|_| !options.demo),
                ctx,
            ),
            documents: Library::home(),
            about_you: None,
            models_root: kept_models::models_root(options.demo),
            kept_models: None,
            deleting_model: None,
            kept_error: None,
            model_news: None,
            updating: None,
            tuning: None,
            elsewhere: None,
            config,
            config_error,
            config_path_missing,
            demo: options.demo,
            prefs,
            tasks: if options.demo {
                Vec::new()
            } else {
                cc.storage
                    .and_then(|storage| eframe::get_value::<Vec<SavedChat>>(storage, "chats-v1"))
                    .unwrap_or_default()
                    .into_iter()
                    .map(Task::from_saved)
                    .collect()
            },
            current: None,
            shown: None,
            new_draft: Draft::default(),
            deleting: None,
            narrow: false,
            panel_over: false,
            composer: String::new(),
            focus_composer: true,
            attachments: Vec::new(),
            workspace: Default::default(),
            restore: None,
            ask: None,
            after: None,
            quit: false,
            files: Vec::new(),
            files_job: None,
            project_skills: Vec::new(),
            palette: None,
            settings_open: false,
            model_setup: None,
            explicit_config,
            project_config,
            plugins: plugins::Manager::new(anvil_agent::Store::home()),
            flashcards: flashcards::Page::new(anvil_agent::Decks::home()),
            github: github::Dialog::Closed,
            error: None,
            models,
            offers,
            gpu: Gpu::watch(ctx),
            server_memory,
            power: Power::watch(ctx),
            remote: remote::Remote::new(),
            voice: voice::Voice::new(kept_models::models_root(options.demo)),
        };
        app.voice.choose(&app.prefs.voice);
        if let Some(library) = app.documents.as_ref().filter(|_| !options.demo) {
            library.set_folders(&app.prefs.documents);
        }
        // Finder can launch the app in /. Never index the entire disk by default.
        let project = if app.prefs.developer {
            options
                .project
                .clone()
                .or_else(|| app.prefs.project.clone().filter(|path| path.is_dir()))
                .or_else(|| {
                    // A double-click can inherit a system folder, or the user's
                    // home. A standalone first launch gets a small workspace of
                    // its own.
                    if first_run && !cwd.join(".git").exists() {
                        app.own_folder()
                    } else {
                        cwd.parent().is_some().then_some(cwd)
                    }
                })
                .or_else(|| {
                    rfd::FileDialog::new()
                        .set_title("Open project")
                        .pick_folder()
                })
        } else {
            // The everyday assistant: no project to choose.
            app.own_folder()
        };
        if let Some(project) = project {
            app.open_project(project);
        } else {
            app.prefs.project = None;
        }
        if first_run {
            app.open_model_setup(ctx);
        }
        if app.demo {
            app.composer = demo::TASK.to_string();
        }
        if !app.demo && options.project.is_none() {
            app.current = cc
                .storage
                .and_then(|storage| eframe::get_value::<usize>(storage, "selected-v1"))
                .filter(|i| {
                    app.tasks
                        .get(*i)
                        .is_some_and(|task| Some(&task.project) == app.prefs.project.as_ref())
                });
        }
        if !app.demo {
            let saved = cc
                .storage
                .and_then(|storage| eframe::get_value(storage, "new-draft-v1"));
            app.new_draft = saved.unwrap_or_default();
            // The composer starts with the shown chat's draft.
            app.shown = None;
            app.composer = app.new_draft.text.clone();
            app.attachments = app.new_draft.files.clone();
            app.sync_drafts(&cc.egui_ctx);
        }
        if let Some(problem) = problem {
            app.error = Some(format!("{:#}", anyhow::Error::from(problem)));
        }
        app
    }

    /// Makes `path` the current project, and lists the sandboxes earlier
    /// runs left in it.
    /// Anvil's own folder, made if it isn't there yet. None: it can't be.
    fn own_folder(&self) -> Option<PathBuf> {
        std::fs::create_dir_all(&self.own).ok()?;
        Some(self.own.clone())
    }

    /// What a folder is called in the window: Anvil's own is "No project".
    fn place_name(&self, path: &Path) -> String {
        if path == self.own {
            "No project".into()
        } else {
            folder_name(path)
        }
    }

    /// The mode a new task runs in. Without Developer mode it's the
    /// assistant's: it answers in words, or uses tools when the message
    /// needs them, and asks before it changes anything.
    fn mode(&self) -> Mode {
        if self.prefs.developer {
            self.prefs.mode
        } else {
            Mode::Auto
        }
    }

    /// A new task's answer is a chat's, in words, not a task's steps: in
    /// Chat mode, and from the assistant. (`start_agent` decides it for each
    /// turn; tests ask the window.)
    #[cfg(test)]
    fn answers_in_words(&self) -> bool {
        self.mode() == Mode::Chat || !self.prefs.developer
    }

    /// Switches Developer mode. Off, chats go to Anvil's own folder, and
    /// what's for developers is out of sight. Nothing is lost either way.
    pub(super) fn set_developer(&mut self, on: bool) {
        self.prefs.developer = on;
        if on {
            return;
        }
        match self.own_folder() {
            Some(own) => self.open_project(own),
            None => {
                let text = format!("Anvil couldn't make its folder, {}.", self.own.display());
                self.error = Some(text);
            }
        }
        // A chat from a project stays in the list, for Developer mode.
        let elsewhere = self.current.and_then(|index| self.tasks.get(index));
        if elsewhere.is_some_and(|task| task.project != self.own) {
            self.leave_chat();
        }
    }

    fn open_project(&mut self, path: PathBuf) {
        self.leave_pages();
        if !path.is_dir() {
            self.error = Some(format!("{} is not a folder", path.display()));
            return;
        }
        if self.prefs.project.as_ref() != Some(&path) {
            self.leave_chat();
            self.clear_notes();
            // New chat keeps what you typed, but files from the other project
            // don't come along.
            self.switch_draft();
            self.attachments.clear();
            self.workspace.close_terminal();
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

        self.list_files();
    }

    /// Lists the project's files for the @ suggestions, in the background.
    fn list_files(&mut self) {
        let Some(root) = self.prefs.project.clone() else {
            return;
        };
        let (done, job) = oneshot::channel();
        self.project_skills.clear();
        self.handle.spawn_blocking(move || {
            let skills = anvil_agent::project_skills(&root)
                .into_iter()
                .map(|(skill, _)| skill)
                .collect();
            let _ = done.send(ProjectIndex {
                files: project_files(&root, 20_000),
                skills,
            });
        });
        self.files_job = Some(job);
    }

    /// Whether the side panel shows, to read or to change. A wide window
    /// remembers it for your chats; a narrow one starts every chat without it.
    fn panel_shown(&mut self) -> &mut bool {
        if self.narrow {
            &mut self.panel_over
        } else if self.current.is_some() {
            &mut self.prefs.show_changes
        } else {
            &mut self.workspace.on_new_chat
        }
    }

    /// Back to the New chat screen. The side panel stays if you were using it,
    /// but not for the changes: a new chat has none.
    fn leave_chat(&mut self) {
        if self.current.is_some() {
            let shown = *self.panel_shown() && self.workspace.panel != workspace::Panel::Changes;
            self.workspace.on_new_chat = shown;
        }
        self.leave_pages();
        self.current = None;
        self.panel_over = false;
    }

    /// Plugins or Flashcards is where the chat would be.
    fn on_page(&self) -> bool {
        self.plugins.open || self.flashcards.open
    }

    fn leave_pages(&mut self) {
        self.plugins.open = false;
        self.flashcards.open = false;
    }

    fn current_task(&mut self) -> Option<&mut Task> {
        self.current.and_then(|index| self.tasks.get_mut(index))
    }

    /// The two models Auto picks from; None if anvil.toml has no `[route]`.
    /// Then a model from setup has both roles: Anvil starts those itself.
    fn roles(&self) -> Option<RouteConfig> {
        let (config, _) = self.config.as_ref()?;
        let prefs = &self.prefs;
        models::roles(config, prefs.everyday.as_deref(), prefs.coding.as_deref()).or_else(|| {
            let picked = prefs.profile.as_ref();
            let name = picked
                .filter(|name| config.profiles.contains_key(*name))
                .unwrap_or(&config.profile);
            let from_setup = config.profiles.get(name)?.from_setup;
            from_setup.then(|| RouteConfig {
                everyday: name.clone(),
                coding: name.clone(),
            })
        })
    }

    /// The profile a new task gets if no model is open yet: the status bar's
    /// "Load" loads this one.
    fn next_profile(&self) -> Option<String> {
        let (config, _) = self.config.as_ref()?;
        let pick = models::pick(config, self.prefs.profile.as_deref());
        Some(match (pick, self.roles()) {
            (Pick::Profile(name), _) => name,
            (_, Some(roles)) if self.mode().reads_only() || !self.prefs.developer => roles.everyday,
            (_, Some(roles)) => roles.coding,
            (_, None) => config.profile.clone(),
        })
    }

    fn clear_draft(&mut self) {
        self.composer.clear();
        self.attachments.clear();
        self.clear_notes();
    }

    /// Forgets what was about the chat you were in. Its draft stays with it.
    fn clear_notes(&mut self) {
        self.restore = None;
        self.after = None;
        self.error = None;
        self.focus_composer = true;
    }

    /// Starts a turn from the composer's text. `leave`: without the edits you
    /// haven't saved; else it asks about those first.
    fn send(&mut self, ctx: &egui::Context, leave: bool) {
        // You're still talking: your last words belong to it.
        if self.voice.hold() {
            return;
        }
        let text = self.composer.trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some(index) = self.current
            && self.tasks[index].stopping()
        {
            self.after = Some((index, After::Send(leave)));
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
        let project = match self.prefs.project.clone() {
            Some(project) if self.prefs.developer || project == self.own => project,
            _ if !self.prefs.developer => match self.own_folder() {
                Some(own) => own,
                None => {
                    let folder = self.own.display();
                    self.error = Some(format!("Anvil couldn't make its folder, {folder}."));
                    return;
                }
            },
            _ => {
                self.error = Some("Open a project folder first, on the left.".into());
                return;
            }
        };
        if !leave && !self.unsaved_here(true).is_empty() {
            self.ask = Some(Ask::Send);
            return;
        }
        // Your edits become a snapshot first (or the changes are still on
        // their way to your project): a moment.
        if let Some(index) = self.current
            && self.tasks[index].review.unsettled()
        {
            self.after = Some((index, After::Send(leave)));
            return;
        }
        let by_hand = self.current_task().map(|task| task.by_hand.clone());
        let mut turn = Turn {
            files: self.attachments.clone(),
            by_hand: by_hand.unwrap_or_default(),
            heard: self.voice.conversing(),
            ..Turn::default()
        };
        let started = if self.demo {
            let mut task = Task::start(&text, project, None, demo::play, &self.handle, ctx);
            task.demo = true;
            Ok(task)
        } else {
            self.start_agent(&text, project, ctx, &mut turn, self.current, self.mode())
        };
        match started {
            Ok(mut task) => {
                task.thread.items.extend(turn.attached_notes());
                if !turn.by_hand.is_empty() {
                    let files = dialogs::list(&turn.by_hand);
                    let note = format!("Anvil knows you edited {files} yourself");
                    task.thread.items.push(Item::Note(note));
                }
                task.append_turn(self.current_task(), turn);
                self.voice.sent(self.prefs.aloud, task.thread.items.len());
                if let Some(index) = self.current {
                    self.tasks[index] = task;
                } else {
                    self.tasks.push(task);
                    self.current = Some(self.tasks.len() - 1);
                }
                self.panel_over = false;
                self.clear_draft();
                // A new chat is the one you're in already.
                self.shown = self.current;
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    /// Your answer when Chat can't do what you asked. Another mode gets your
    /// last message again; what's in the composer stays there.
    fn switch_mode(&mut self, mode: Mode, ctx: &egui::Context) {
        let Some(task) = self.current.and_then(|index| self.tasks.get_mut(index)) else {
            return;
        };
        let asked = task.thread.items.iter().rev().find_map(|item| match item {
            Item::User(text) => Some(text.clone()),
            _ => None,
        });
        let files = task.turns.last().map(|turn| turn.files.clone());
        let Some(Item::SwitchMode { answer }) = task.thread.items.last_mut() else {
            return;
        };
        *answer = Some(mode);
        let Some(asked) = asked.filter(|_| mode != Mode::Chat) else {
            return;
        };
        self.prefs.mode = mode;
        self.voice.stop_listening();
        let draft = std::mem::replace(&mut self.composer, asked);
        let files = files.unwrap_or_default();
        let attached = std::mem::replace(&mut self.attachments, files);
        self.send(ctx, false);
        // Not sent yet: it stays in the composer, and the window says why.
        if self.composer.is_empty() {
            (self.composer, self.attachments) = (draft, attached);
        } else if !draft.trim().is_empty() {
            self.composer.push_str(&format!("\n\n{draft}"));
        }
    }

    /// Starts a turn of the chat at `prior` (None: a new chat) in `mode`.
    fn start_agent(
        &self,
        text: &str,
        project: PathBuf,
        ctx: &egui::Context,
        turn: &mut Turn,
        prior: Option<usize>,
        mode: Mode,
    ) -> Result<Task> {
        // Without Developer mode, it's the assistant: Auto.
        let mode = if self.prefs.developer {
            mode
        } else {
            Mode::Auto
        };
        let Some((config, _)) = &self.config else {
            bail!("no anvil.toml was found, so there's no model to run (try --demo)");
        };
        let Some(host) = self.models.as_ref().map(Models::host) else {
            bail!("the demo has no model to run");
        };
        let mut notes = Vec::new();
        let attached = Attachments::read(&turn.files)?;
        let prior = prior.and_then(|i| self.tasks.get(i));
        let context = prior.map(Task::conversation).unwrap_or_default();
        let sandbox = if let Some(active) = prior.and_then(|t| t.sandbox.clone()) {
            Some(active)
        } else if self.prefs.developer
            && self.prefs.sandbox
            && config.sandbox.enabled
            && !mode.reads_only()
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
        if let Some(sandbox) = &sandbox {
            turn.checkpoint = Some((sandbox.id().into(), sandbox.checkpoint()?));
        }
        let build = if sandbox.is_some() {
            Build::Sandbox
        } else {
            Build::Main
        };
        let root = sandbox.as_ref().map_or(project.clone(), Sandbox::project);
        let toolbox = Toolbox::new(&root, tool_settings(&config.tools, build))?;

        // The rest needs the model's profile, and which model this task gets is
        // only known once the run has started: see `prepare`.
        let (mut prefs, roles, offers) = (self.prefs.clone(), self.roles(), self.offers.clone());
        prefs.mode = mode;
        let save_battery = self.saving_battery();
        let pick = match models::pick(config, prefs.profile.as_deref()) {
            // Everyday questions get the everyday model.
            Pick::Auto if prefs.mode == Mode::Chat || !prefs.developer => Pick::Everyday,
            Pick::Auto if !attached.images.is_empty() => Pick::Coding,
            pick => pick,
        };
        let enabled = prefs.plugins.on_in(&project);
        let store = self.plugins.store.clone();
        let new_plugins = store.clone();
        let decks = self.flashcards.decks.clone();
        let servers = self.servers.clone();
        let source = project.clone();
        let memory = self.memory.clone();
        let memory = memory.filter(|_| prefs.remember && !prefs.developer);
        let documents = self.documents.clone().filter(|_| !prefs.developer);
        let reminders = self.reminders.store.clone();
        let reminders = reminders.filter(|_| !prefs.developer);
        let (task_text, with) = (text.to_string(), sandbox.clone());
        let heard = turn.heard;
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
                        read_only: prefs.mode.reads_only(),
                        close: false,
                        images: !attached.images.is_empty(),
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
            let (name, profile) = config
                .profile(name.as_deref())
                .or_else(|_| config.profile(None))
                .map_err(|error| AgentError::Model(error.to_string()))?;
            // Its server would answer with an error that says less.
            if !attached.images.is_empty() && sees(config, name) == Some(false) {
                return Err(AgentError::Model(format!(
                    "{name} can't see pictures. Set up a model that can (Settings → Models → \
                     Set up a model…: those that can say “Sees pictures”), or send this without \
                     the picture."
                )));
            }
            let events = kept_models::timed(events, profile, anvil_setup::first_run::home().ok());
            let mut settings =
                task_settings(config, profile, &prefs, with.is_some()).map_err(failed)?;
            let root = with
                .as_ref()
                .map_or_else(|| source.clone(), Sandbox::project);
            choose_check(&mut settings, &prefs, &source, &root);
            let known = offers.of(name);
            let stops_thinking = known.as_ref().is_some_and(|offer| {
                let levels = &offer.thinking.levels;
                levels.iter().any(|level| level == "off")
            });
            let offer = known.clone();
            thinking::apply(&mut settings, (name, profile), &prefs.thinking, known).await;
            if save_battery {
                let offer = match offer {
                    Some(offer) => Some(offer),
                    None => anvil_setup::thinking::offer(profile).await,
                };
                anvil_setup::thinking::think_least(&mut settings, profile, offer.as_ref());
            }
            let client = client_for(profile)
                .map_err(failed)?
                .with_images(attached.images);
            let mut plugins: Vec<anvil_agent::Plugin> = if enabled.is_empty() {
                Vec::new()
            } else {
                tokio::task::spawn_blocking(move || {
                    store
                        .into_iter()
                        .flat_map(|s| s.list())
                        .filter(|p| enabled.contains(&p.name))
                        .collect()
                })
                .await
                .map_err(|error| AgentError::Model(error.to_string()))?
            };
            // Chat answers in words. So does Auto when words will do: a coding
            // agent's plan and steps only got in the way there. Without
            // Developer mode, the assistant decides for itself.
            let message = talk::Message {
                task: &task_text,
                earlier: &context,
                attached: &attached.text,
                project: &source,
                heard,
            };
            // Words alone save no flashcard. In Chat the assistant takes it:
            // like Chat it has none of the project's tools, but it can add
            // cards.
            let on_cards = decks
                .as_ref()
                .is_some_and(|decks| anvil_agent::is_about_flashcards(&task_text, &context, decks))
                && !new_plugins.as_ref().is_some_and(|store| {
                    anvil_agent::is_about_making_a_plugin(&task_text, &context, store)
                });
            let cards_in_chat = on_cards && prefs.developer && prefs.mode == Mode::Chat;
            if cards_in_chat {
                settings.approval = Approval::Ask;
                // Chat follows a plugin's skills, not its tools and hooks.
                for plugin in &mut plugins {
                    plugin.servers.clear();
                    plugin.hooks.clear();
                }
            }
            let talks = prefs.developer
                && match prefs.mode {
                    Mode::Chat => !on_cards,
                    Mode::Auto if on_cards => false,
                    Mode::Auto => {
                        talk::words_will_do(
                            &client,
                            &message,
                            &plugins,
                            new_plugins.as_ref(),
                            &settings,
                            stops_thinking,
                            &cancel,
                        )
                        .await
                    }
                    Mode::Ask | Mode::Agent => false,
                };
            if talks {
                let hand_over = prefs.mode == Mode::Auto;
                let web = prefs.web.search();
                let said = talk::converse(
                    &client, profile, &settings, web, &message, &plugins, hand_over, &events,
                    &cancel,
                )
                .await?;
                if let Some(outcome) = said {
                    let _ = events.send(AgentEvent::Done(outcome.clone()));
                    return Ok(outcome);
                }
            }
            let mut agent = Agent::new(client, toolbox, settings)
                .with_context(context, attached.text)
                .with_rule_grants(prefs.mode == Mode::Auto && prefs.developer)
                .with_project(&source)
                .with_web(prefs.web.search())
                .with_plugins(plugins, prefs.plugins.choices)
                .with_store(new_plugins)
                .with_flashcards(decks)
                .with_running(servers)
                .with_memory(memory)
                .with_reminders(reminders)
                .with_documents(documents)
                .as_assistant(!prefs.developer || cards_in_chat)
                .heard(heard);
            if let Some(sandbox) = with {
                agent = agent.with_sandbox(sandbox);
            }
            agent.run(task_text, events, cancel).await
        };
        let mut task = Task::start(text, project, sandbox, run, &self.handle, ctx);
        task.thread.items.extend(notes.into_iter().map(Item::Note));
        task.reads_only = mode.reads_only();
        task.thread.plain = mode == Mode::Chat || !self.prefs.developer;
        Ok(task)
    }

    /// A palette command, or a request from the side panel.
    fn run(&mut self, command: Command, ctx: &egui::Context) {
        if command.for_developers() && !self.prefs.developer {
            return;
        }
        match command {
            Command::NewTask => {
                self.leave_chat();
                self.clear_notes();
            }
            Command::DeleteChat => self.deleting = self.current,
            Command::Stop => {
                if let Some(task) = self.current_task() {
                    task.stop();
                }
            }
            Command::TogglePanel => self.toggle_panel(),
            Command::ShowChanges => self.show_panel(workspace::Panel::Changes),
            Command::ShowFiles => self.show_panel(workspace::Panel::Files),
            Command::ShowTerminal => self.show_panel(workspace::Panel::Terminal),
            Command::ShowSetup => self.show_panel(workspace::Panel::Setup),
            Command::GoToFile => self.go_to_file(ctx),
            Command::SaveFile => self.save_current(),
            Command::Apply => self.apply(),
            Command::Discard => self.discard(),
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
            Command::Plugins => self.show_plugins(),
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

    /// Tasks think as little as their model allows now: on battery, unless
    /// you switched that off.
    pub(super) fn saving_battery(&self) -> bool {
        self.prefs.save_battery && self.power.battery().is_some()
    }

    /// Shows the chat at `index`, in its project. False if its project
    /// couldn't be opened.
    pub(super) fn select_chat(&mut self, index: usize) -> bool {
        if self.current == Some(index) {
            return true;
        }
        let project = self.tasks[index].project.clone();
        if self.prefs.project.as_ref() != Some(&project) {
            self.open_project(project.clone());
            if self.prefs.project.as_ref() != Some(&project) {
                return false;
            }
        }
        self.clear_notes();
        self.current = Some(index);
        self.panel_over = false;
        true
    }

    /// Applies the current chat's changes, yours included. Unsaved edits
    /// would stay out, so it asks about those first.
    pub(super) fn apply(&mut self) {
        let Some(index) = self.current else {
            return;
        };
        let task = &self.tasks[index];
        if task.demo || task.sandbox.is_none() {
            self.review(Request::Apply);
            return;
        }
        if task.running() {
            self.error = Some("A task is still running: apply when it's done.".into());
            return;
        }
        if self.unsaved_here(false).is_empty() {
            // `go_on` applies once everything is read: at once, if it is.
            self.after = Some((index, After::Apply));
        } else {
            self.ask = Some(Ask::Apply);
        }
    }

    /// Asks before it throws the current chat's changes away.
    fn discard(&mut self) {
        let Some(task) = self.current.and_then(|index| self.tasks.get(index)) else {
            return;
        };
        if task.demo {
            self.review(Request::Discard);
        } else if task.sandbox.is_some() && !task.running() {
            self.ask = Some(Ask::Discard);
        }
    }

    /// Goes on with what waited for background work, once that's done.
    fn go_on(&mut self, ctx: &egui::Context) {
        let Some((index, after)) = self.after else {
            return;
        };
        let task = self.tasks.get(index);
        let Some(task) = task.filter(|_| self.current == Some(index)) else {
            self.after = None;
            return;
        };
        if task.running() || task.review.unsettled() {
            return;
        }
        match after {
            After::Send(leave) => {
                self.after = None;
                self.send(ctx, leave);
            }
            // What you reviewed may not be what's there: that's read again
            // first.
            After::Apply if task.thread.changes_stale => {}
            After::Apply => {
                self.after = None;
                self.review(Request::Apply);
            }
        }
    }

    /// Opens the dialog that goes back to the message at `index`.
    fn ask_restore(&mut self, index: usize, edit: bool) {
        let Some(chat) = self.current else {
            return;
        };
        self.restore = Some(Restore {
            chat,
            index,
            edit,
            edits_lost: self.tasks[chat].edits_lost(index),
        });
    }

    /// The window is about to close: not with unsaved edits, unless you say
    /// so.
    fn closing(&mut self, ctx: &egui::Context) {
        let closing = ctx.input(|input| input.viewport().close_requested());
        if closing
            && !self.quit
            && (!self.unsaved(|_| true).is_empty() || self.plugins.dirty_file().is_some())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask = Some(Ask::Quit);
        }
    }

    /// Acts on the current task's changes.
    pub(super) fn review(&mut self, request: Request) {
        let (handle, servers) = (self.handle.clone(), self.servers.clone());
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
            Request::Apply if !task.running() => task.review.apply(sandbox, &servers, &handle),
            Request::Discard if !task.running() => {
                task.review.discard(sandbox, &servers, &handle);
            }
            _ => {}
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.plugins.modal_open()
            || self.flashcards.asking()
            || self.reminders.open
            || self.voice.asking()
        {
            return;
        }
        let (palette, new_task, panel, file, save, send, escape) = ctx.input_mut(|input| {
            let mut pressed =
                |key| input.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key));
            (
                pressed(Key::K),
                pressed(Key::N),
                pressed(Key::B),
                pressed(Key::P),
                pressed(Key::S),
                pressed(Key::Enter),
                input.key_pressed(Key::Escape),
            )
        });
        // A question comes first: nothing else until it's answered.
        if self.ask.is_some() || self.restore.is_some() {
            if escape {
                self.ask = None;
                self.restore = None;
            }
            return;
        }
        for (pressed, command) in [
            (new_task, Command::NewTask),
            (panel, Command::TogglePanel),
            (file, Command::GoToFile),
            (save, Command::SaveFile),
        ] {
            if pressed {
                self.run(command, ctx);
            }
        }
        if palette {
            self.palette = match self.palette {
                Some(_) => None,
                None => Some(Palette::default()),
            };
        }
        if send && !self.on_page() && self.palette.is_none() && !self.settings_open {
            self.send(ctx, false);
        }
        if escape {
            // Esc closes what's open first; only then it stops the agent.
            if self.palette.is_some() {
                self.palette = None;
            } else if self.settings_open {
                self.settings_open = false;
            } else if self.plugins.open {
                self.plugins.open = false;
            } else if self.flashcards.open {
                self.flashcards.back();
            } else if self.voice.stop() {
                // It doesn't listen or read any more.
            } else if !self.leaves_field(ctx) {
                self.run(Command::Stop, ctx);
            }
        }
    }

    /// Whether Esc is for a field of the Files tab: it leaves the code, or
    /// empties "Go to file". The agent goes on.
    fn leaves_field(&mut self, ctx: &egui::Context) -> bool {
        let Some(focus) = ctx.memory(|memory| memory.focused()) else {
            return false;
        };
        let find = focus == files::find_id();
        if find {
            for desk in &mut self.workspace.desks {
                desk.find.clear();
            }
        }
        let mut open = self.workspace.desks.iter().flat_map(|desk| &desk.open);
        find || open.any(|open| open.id() == focus)
    }

    /// Takes in what finished in the background.
    fn poll(&mut self) {
        if let Some(term) = &mut self.workspace.terminal {
            term.poll();
        }
        let always = Always {
            commands: self.prefs.always.clone(),
            tools: self.prefs.plugins.tools.clone(),
        };
        let (mut read, mut left, mut ignored) = (Vec::new(), Vec::new(), Vec::new());
        let mut added = Vec::new();
        let mut plugins_changed = false;
        let mut flashcards_changed = false;
        let mut news = false;
        for (index, task) in self.tasks.iter_mut().enumerate() {
            news |= task.poll(&always, &self.handle);
            let new = task.thread.plugins.drain(..);
            added.extend(new.map(|name| (name, task.project.clone())));
            plugins_changed |= std::mem::take(&mut task.thread.plugins_changed);
            flashcards_changed |= std::mem::take(&mut task.thread.flashcards_changed);
            let finished = task.review.poll();
            news |= finished.is_some();
            match finished {
                Some(Finished::Loaded) => {
                    // Edited back to how it was: nothing to review anymore.
                    if task.sandbox.is_some() && !task.running() {
                        let files = task.review.files.iter();
                        task.thread.changed = files.map(|file| file.path.clone()).collect();
                    }
                    read.push(task.root());
                }
                Some(Finished::Stored(files)) => {
                    task.thread.changes_stale = true;
                    if !files.is_empty() {
                        ignored.push((task.root(), files));
                    }
                }
                Some(Finished::Applied(_) | Finished::Discarded) => {
                    task.settled = true;
                    task.applied = matches!(finished, Some(Finished::Applied(_)));
                    if let Some(sandbox) = task.sandbox.take() {
                        left.push((sandbox.project(), task.project.clone()));
                    }
                }
                // Read it again: what's there isn't what the panel shows.
                Some(Finished::Changed | Finished::Failed) => {
                    task.thread.changes_stale = task.sandbox.is_some();
                }
                Some(Finished::Undone(_)) => task.applied = false,
                None => {}
            }
            if let Some(sandbox) = &task.sandbox
                && !task.running()
            {
                task.review.store(sandbox, &self.handle);
            }
            // The panel, its badge and the counts in the corner follow the
            // chat you're in.
            if self.current == Some(index) && task.thread.changes_stale && !task.review.busy() {
                task.thread.changes_stale = false;
                if task.demo {
                    task.review.load_demo();
                } else if let Some(sandbox) = &task.sandbox {
                    task.review.reload(sandbox, &self.handle);
                }
            }
        }
        if news {
            self.remote.changed();
        }
        for (sandbox, project) in left {
            self.leave_sandbox(&sandbox, &project);
        }
        for (root, files) in ignored {
            if let Some(desk) = self.workspace.at(&root, false) {
                let files = dialogs::list(&files);
                desk.notice = Some(format!(
                    "git ignores {files}, so this edit stays in the sandbox: applying won't bring it to your project."
                ));
            }
        }
        for (name, project) in added {
            self.use_plugin(&name, Some(project));
        }
        if plugins_changed {
            self.plugins.refresh();
        }
        if flashcards_changed {
            self.flashcards.refresh();
        }
        for desk in &mut self.workspace.desks {
            desk.stale |= read.contains(&desk.root);
            desk.poll();
        }
        if let Some(job) = &mut self.files_job
            && let Ok(index) = job.try_recv()
        {
            self.files = index.files;
            self.project_skills = index.skills;
            self.files_job = None;
        }
    }
}

impl eframe::App for App {
    /// Before each frame, and while the window is hidden too: chats go on,
    /// and your phone is answered, with Anvil in the Dock.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.sync_remote(ctx);
        self.serve_remote(ctx);
        // So does a conversation. In a window you see, that's done again
        // once it knows which chat you're in.
        if self.voice.conversing() {
            self.sync_drafts(ctx);
            self.poll_voice(ctx);
            self.go_on(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.model_setup.is_none() {
            self.shortcuts(&ctx);
        }
        self.sync_drafts(&ctx);
        self.poll_voice(&ctx);
        self.go_on(&ctx);
        self.closing(&ctx);
        let soon = |task: &Task| task.stopping() || task.review.unsettled();
        if self.after.is_some() || self.tasks.iter().any(soon) {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
        self.poll_plugins();
        self.poll_flashcards(&ctx);
        if self.model_setup.is_none() && !self.on_page() && !self.plugins.modal_open() {
            self.accept_drops(&ctx);
        }
        self.window(ui, &ctx);
        self.palette(&ctx);
        self.settings(&ctx);
        self.restore_dialog(&ctx);
        self.delete_dialog(&ctx);
        self.delete_model_dialog(&ctx);
        self.poll_model_news();
        self.tuning_dialog(&ctx);
        self.plugin_dialog(&ctx);
        self.flashcard_dialog(&ctx);
        self.ask_dialog(&ctx);
        self.model_setup_dialog(&ctx);
        self.github_dialog(&ctx);
        self.pairing_dialog(&ctx);
        self.speech_dialog(&ctx);
        self.reminders_dialog(&ctx);
    }

    /// What the window is cleared with before each frame. At a display scale
    /// like 150 %, it shows through beside the lines between panels, and
    /// eframe's own is almost black.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        theme::tokens(visuals.dark_mode)
            .bg
            .to_normalized_gamma_f32()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if !self.demo {
            self.stash_draft();
            eframe::set_value(storage, "new-draft-v1", &self.new_draft);
            let chats: Vec<_> = self.tasks.iter().map(Task::saved).collect();
            eframe::set_value(storage, "chats-v1", &chats);
            eframe::set_value(storage, "selected-v1", &self.current.unwrap_or(usize::MAX));
            eframe::set_value(storage, eframe::APP_KEY, &self.prefs);
        }
    }

    fn on_exit(&mut self) {
        self.model_setup.take();
        // Stop the runs (their commands too), then give them a moment.
        for task in &mut self.tasks {
            task.stop();
        }
        self.forget_demo_files();
        // It doesn't listen or speak any more, whatever takes its time below.
        if let Some(runtime) = &self.runtime {
            self.voice.quit(runtime);
        }
        // The tool servers that kept running: a moment to stop by themselves.
        // Meanwhile the model's prompt is kept for next time, before `Models`
        // stops it.
        if let Some(runtime) = &self.runtime {
            let limit = |secs| std::time::Duration::from_secs(secs);
            let stopping = tokio::time::timeout(limit(3), self.servers.shut_down());
            let keeping = async {
                if let Some(models) = &self.models {
                    let _ = tokio::time::timeout(limit(8), models.keep_prompt()).await;
                }
            };
            runtime.block_on(async {
                let _ = tokio::join!(stopping, keeping);
            });
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(2));
        }
        for task in &mut self.tasks {
            if let Some(sandbox) = &task.sandbox {
                task.review.store_now(sandbox);
            }
        }
    }
}

/// "none" or "off" in Settings → Verify command: no check after edits, not
/// even one Anvil would choose.
fn no_check(verify: &str) -> bool {
    ["none", "off"]
        .iter()
        .any(|word| verify.eq_ignore_ascii_case(word))
}

/// Without a check of yours, the project's own quick one (`quick_check`):
/// only in a sandbox, where it runs without asking you, as edits do.
fn choose_check(settings: &mut Settings, prefs: &Prefs, project: &Path, root: &Path) {
    if settings.verify_command.is_none()
        && settings.approval == Approval::Auto
        && !no_check(prefs.verify.trim())
        && let Some(found) = anvil_agent::quick_check(project, root)
    {
        tracing::info!(
            command = found.command,
            because = found.because,
            "check after edits"
        );
        settings.verify_command = Some(found.command);
        settings.verify_automatic = true;
    }
}

/// The agent's settings for a task: anvil.toml's, with the window's on top.
fn task_settings(
    config: &Config,
    profile: &Profile,
    prefs: &Prefs,
    sandboxed: bool,
) -> Result<Settings, SetupError> {
    let mut settings = agent_settings(config, profile, None)?;
    if let Some(steps) = prefs.max_steps {
        settings.max_steps = steps;
    }
    let verify = prefs.verify.trim();
    if no_check(verify) {
        settings.verify_command = None;
    } else if !verify.is_empty() {
        settings.verify_command = Some(verify.to_string());
    }
    settings.approval = match (prefs.mode, sandboxed) {
        (Mode::Chat | Mode::Ask, _) => Approval::ReadOnly,
        // Without a sandbox, an edit reaches your files at once: it asks.
        (_, false) => Approval::Ask,
        (Mode::Agent | Mode::Auto, true) => Approval::Auto,
    };
    // Without Developer mode, every command asks first.
    if prefs.mode == Mode::Agent || !prefs.developer {
        settings.allowed_commands.clear();
    }
    let always = prefs.always.iter().cloned();
    settings.allowed_commands.extend(always);
    Ok(settings)
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or(path.display().to_string(), |name| {
        name.to_string_lossy().into_owned()
    })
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

/// Opens a text file with the program the system uses for it.
fn open_file(path: &Path) {
    let opened = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
    } else if cfg!(target_os = "macos") {
        // `-t`: in the text editor. A Mac has no program for .toml files.
        std::process::Command::new("open")
            .arg("-t")
            .arg(path)
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    if let Err(error) = opened {
        tracing::warn!(%error, "could not open {}", path.display());
    }
}

#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod reminders_tests;
#[cfg(test)]
mod remote_tests;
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

    /// Your check, or anvil.toml's, always wins; without one, a sandboxed
    /// task checks with the project's own; "none" turns checking off.
    #[test]
    fn a_task_checks_with_the_project_s_own_unless_you_chose() {
        let text = include_str!("../../../anvil.toml");
        let config = Config::from_toml(text, Path::new(".")).unwrap();
        let profile = config.profiles.values().next().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("Cargo.toml"), "[package]").unwrap();
        let installed = anvil_agent::quick_check(project.path(), project.path()).is_some();
        let check = |verify: &str, sandboxed: bool| {
            let prefs = Prefs {
                mode: Mode::Auto,
                verify: verify.into(),
                ..Prefs::default()
            };
            let mut settings = task_settings(&config, profile, &prefs, sandboxed).unwrap();
            settings.verify_command = settings
                .verify_command
                .filter(|_| !verify.is_empty() || !sandboxed);
            choose_check(&mut settings, &prefs, project.path(), project.path());
            (settings.verify_command, settings.verify_automatic)
        };
        // anvil.toml's (this repository's has one) is cleared above to act as
        // a config without one.
        let automatic = installed.then(|| "cargo check --quiet".to_string());
        assert_eq!(check("", true), (automatic.clone(), installed));
        assert_eq!(check("make test", true), (Some("make test".into()), false));
        assert_eq!(check("none", true), (None, false));
        assert_eq!(check("Off", true), (None, false));
        // Without a sandbox every command asks first: Anvil adds none.
        let toml = config.agent.verify_command.trim().to_string();
        assert_eq!(check("", false), (Some(toml), false));
    }

    #[test]
    fn old_saved_preferences_still_load() {
        // A field added later is filled from Default (`#[serde(default)]`).
        let prefs: Prefs = serde_json::from_str(r#"{"mode": "Auto"}"#).unwrap();
        assert_eq!(prefs.mode, Mode::Auto);
        assert!(prefs.show_changes);
    }
}
