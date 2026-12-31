//! Setting up a tool server from the list that comes with Anvil, one step
//! after the other: what it needs installed, its keys, its folders, a try,
//! and where it's on.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use anvil_agent::catalog::{self, Entry};
use anvil_agent::fit::Load;
use anvil_agent::{InMemory, Keeper, McpError, ToolInfo, keys};
use eframe::egui::{self, Align, Button, Frame, Label, Layout, RichText, ScrollArea, TextEdit, Ui};
use tokio::sync::oneshot;

use super::sign_in::SignIn;
use super::tools::{meter, tool_list};
use super::{Dialog, Finished};
use crate::app::{App, Mode, dialogs};
use crate::theme;
use crate::widgets::{self, Icon, Tone};

/// A server from the list, while you set it up.
pub(super) struct Setup {
    pub(super) entry: Entry,
    /// The plugin's name. Empty: the entry's id.
    pub(super) name: String,
    /// What you typed for each key, by its place.
    pub(super) keys: BTreeMap<String, String>,
    pub(super) folders: Vec<PathBuf>,
    /// Whether the program it needs is installed. None: still looking.
    pub(super) found: Option<bool>,
    looking: Option<oneshot::Receiver<bool>>,
    trying: Option<oneshot::Receiver<Tried>>,
    pub(super) tried: Option<Tried>,
    pub(super) sign_in: SignIn,
    /// Your sign-in to it. It goes to the system's key store when you add
    /// the server, and nowhere if you don't.
    signed_in: Keeper,
    /// Its tools you switched off, by its own names for them.
    pub(super) off: BTreeSet<String>,
    /// On in every project, not only this one.
    pub(super) everywhere: bool,
    /// Kept running between messages.
    pub(super) keep: bool,
}

/// Its tools, or why it doesn't work.
type Tried = Result<Vec<ToolInfo>, McpError>;

impl Setup {
    fn new(entry: Entry) -> Self {
        Self {
            // On the web: nothing to look for.
            found: entry.command().is_none().then_some(true),
            entry,
            name: String::new(),
            keys: BTreeMap::new(),
            folders: Vec::new(),
            looking: None,
            trying: None,
            tried: None,
            sign_in: SignIn::default(),
            signed_in: Arc::new(InMemory::default()),
            off: BTreeSet::new(),
            everywhere: false,
            keep: false,
        }
    }

    /// The program it starts, as you'd type it: `npx`, or what you pasted.
    fn program(&self) -> Option<String> {
        let command = self.entry.command()?;
        Some(match self.entry.needs {
            Some(needs) => needs.program().into(),
            None => command.into(),
        })
    }

    fn name(&self) -> String {
        match self.name.trim() {
            "" => self.entry.id.clone(),
            own => own.to_string(),
        }
    }

    /// What it still needs before it can be added, in words. None: nothing.
    pub(super) fn missing(&self) -> Option<String> {
        if let Some(program) = self.program() {
            match (self.found, self.entry.needs) {
                (None, _) => return Some(format!("Looking for {program}…")),
                (Some(false), Some(needs)) => {
                    return Some(format!("Install {} first.", needs.comes_with()));
                }
                (Some(false), None) => return Some(format!("{program} isn't on this computer.")),
                (Some(true), _) => {}
            }
        }
        if let Some(key) = self.entry.missing(&self.keys).first() {
            // GITHUB_TOKEN stays as it is; "Personal access token" doesn't.
            let label = if key.label.chars().any(char::is_lowercase) {
                key.label.to_lowercase()
            } else {
                key.label.clone()
            };
            return Some(format!("It needs its {label}."));
        }
        if self.entry.folders.is_some() && self.folders.is_empty() {
            return Some("Choose at least one folder.".into());
        }
        None
    }

    /// Takes the answers that came in.
    fn poll(&mut self) {
        if let Some(looking) = &mut self.looking {
            match looking.try_recv() {
                Ok(found) => (self.found, self.looking) = (Some(found), None),
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(_) => (self.found, self.looking) = (Some(false), None),
            }
        }
        if let Some(trying) = &mut self.trying {
            match trying.try_recv() {
                Ok(tried) => (self.tried, self.trying) = (Some(tried), None),
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(_) => self.trying = None,
            }
        }
    }
}

/// What a step of the form asks for.
enum Asked {
    Nothing,
    LookAgain,
    Try,
    SignIn,
    Add,
    Cancel,
}

impl App {
    /// Opens the setup of a server from the list.
    pub(super) fn set_up(&mut self, ctx: &egui::Context, entry: Entry) {
        self.set_up_with(ctx, entry, BTreeMap::new(), String::new());
    }

    /// Opens the setup of a server with these keys filled in, by their
    /// places, and this name: one you pasted.
    pub(super) fn set_up_with(
        &mut self,
        ctx: &egui::Context,
        entry: Entry,
        keys: BTreeMap<String, String>,
        name: String,
    ) {
        let mut setup = Setup::new(entry);
        setup.keys = keys;
        setup.name = name;
        // Without Developer mode there are no projects: it's on for you.
        setup.everywhere = self.prefs.project.is_none() || !self.prefs.developer;
        self.look_for_program(ctx, &mut setup);
        self.plugins.dialog = Some(Dialog::Setup(Box::new(setup)));
    }

    /// Looks for the program it needs, away from the window's thread: the
    /// shell is asked where programs are.
    fn look_for_program(&self, ctx: &egui::Context, setup: &mut Setup) {
        let Some(program) = setup.program() else {
            return;
        };
        let needs = setup.entry.needs;
        let (done, looking) = oneshot::channel();
        (setup.found, setup.looking) = (None, Some(looking));
        let ctx = ctx.clone();
        self.handle.spawn_blocking(move || {
            let found = needs.map_or_else(|| catalog::found(&program), |needs| needs.installed());
            let _ = done.send(found);
            ctx.request_repaint();
        });
    }

    fn try_setup(&self, ctx: &egui::Context, setup: &mut Setup) {
        let Some(store) = self.plugins.store.clone() else {
            let why = "Anvil couldn't find your home folder";
            setup.tried = Some(Err(McpError::Start(why.into())));
            return;
        };
        let spec = match setup
            .entry
            .spec(&setup.entry.id, &setup.folders, &setup.keys)
        {
            Ok(spec) => spec,
            Err(why) => {
                setup.tried = Some(Err(McpError::Start(why)));
                return;
            }
        };
        let folder = self.folder_to_try_in();
        let signed_in = setup.signed_in.clone();
        let (name, keys) = (setup.name(), setup.keys.clone());
        let (done, trying) = oneshot::channel();
        (setup.trying, setup.tried) = (Some(trying), None);
        let ctx = ctx.clone();
        self.handle.spawn(async move {
            let tried = store
                .try_new(&name, &spec, &keys, &folder, &signed_in)
                .await;
            let _ = done.send(tried);
            ctx.request_repaint();
        });
    }

    fn folder_to_try_in(&self) -> PathBuf {
        let folder = self.prefs.project.clone();
        let folder = folder.or_else(std::env::home_dir);
        folder.unwrap_or_else(std::env::temp_dir)
    }

    fn sign_in_to_setup(&self, ctx: &egui::Context, setup: &mut Setup) {
        let Some(store) = self.plugins.store.clone() else {
            return;
        };
        let (entry, folders) = (setup.entry.clone(), setup.folders.clone());
        let (name, keys) = (setup.name(), setup.keys.clone());
        let folder = self.folder_to_try_in();
        let connection = move || {
            let spec = entry.spec(&entry.id, &folders, &keys);
            store.connection_of(&name, &spec.map_err(McpError::Start)?, &keys, &folder)
        };
        let keeper = setup.signed_in.clone();
        setup.sign_in.start(&self.handle, ctx, connection, keeper);
    }

    fn finish_setup(&mut self, ctx: &egui::Context, setup: &Setup) {
        let spec = match setup
            .entry
            .spec(&setup.entry.id, &setup.folders, &setup.keys)
        {
            Ok(spec) => spec,
            Err(why) => {
                self.plugins.notice = Some((Tone::Bad, format!("It can't be added: {why}.")));
                return;
            }
        };
        let (name, keys) = (setup.name(), setup.keys.clone());
        let project = self.prefs.project.clone();
        let everywhere = setup.everywhere || project.is_none();
        let (example, about) = (setup.entry.example.clone(), setup.entry.about.clone());
        // What trying it found, and what you switched off.
        let tools = match &setup.tried {
            Some(Ok(tools)) => tools.clone(),
            _ => Vec::new(),
        };
        let (off, keep) = (setup.off.clone(), setup.keep);
        let server = spec.name.clone();
        let signed_in = setup.signed_in.load();
        self.plugin_job(ctx, move |store| {
            let mut plugin = store.set_up(&name, &about, &[spec], &keys)?;
            if !tools.is_empty() {
                plugin = store.saw_tools(&plugin.name, &server, &tools)?;
            }
            if !off.is_empty() {
                plugin = store.switch_off(&plugin.name, &server, &off)?;
            }
            if let Some(signed_in) = signed_in {
                match keys::sign_in(&plugin.name, &server).save(&signed_in) {
                    Ok(()) => plugin = store.signed_in(&plugin.name, &server, true)?,
                    // It's added all the same; its page has the button.
                    Err(error) => tracing::warn!(%error, "a sign-in couldn't be kept"),
                }
            }
            if keep {
                plugin = store.keep_running(&plugin.name, &server, true)?;
            }
            Ok(Finished::SetUp {
                plugin: Box::new(plugin),
                project,
                everywhere,
                example,
            })
        });
    }

    /// The setup's window. True once it's done with.
    pub(super) fn setup_dialog(&mut self, ctx: &egui::Context, setup: &mut Setup) -> bool {
        setup.poll();
        if setup.sign_in.poll() {
            self.try_setup(ctx, setup);
        }
        let mut asked = Asked::Nothing;
        let modal = dialogs::modal(ctx, "set up tool server", None).show(ctx, |ui| {
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.set_width(500.0);
                asked = self.setup_form(ui, setup);
            });
        });
        match asked {
            Asked::Nothing => modal.should_close(),
            Asked::LookAgain => {
                self.look_for_program(ctx, setup);
                false
            }
            Asked::Try => {
                self.try_setup(ctx, setup);
                false
            }
            Asked::SignIn => {
                self.sign_in_to_setup(ctx, setup);
                false
            }
            Asked::Add => {
                self.finish_setup(ctx, setup);
                true
            }
            Asked::Cancel => true,
        }
    }

    fn setup_form(&mut self, ui: &mut Ui, setup: &mut Setup) -> Asked {
        let t = theme::of(ui);
        let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
        let entry = setup.entry.clone();
        let mut asked = Asked::Nothing;
        ui.label(theme::semibold(format!("Set up {}", entry.name)).size(20.0));
        ui.add_space(4.0);
        ui.add(Label::new(quiet(&entry.about)).wrap());
        if !entry.page.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.hyperlink_to(RichText::new("Its page").size(13.0), &entry.page);
            });
        }
        if let Some(note) = &entry.note {
            ui.add(Label::new(RichText::new(note).size(13.0).color(t.warn)).wrap());
        }
        ui.add_space(8.0);
        let room = ui.ctx().content_rect().height() * 0.6;
        let mut step = 0;
        let mut heading = |ui: &mut Ui, title: &str| {
            step += 1;
            ui.add_space(10.0);
            ui.label(theme::semibold(format!("{step}. {title}")));
            ui.add_space(4.0);
        };
        ScrollArea::vertical().max_height(room).show(ui, |ui| {
            heading(ui, "What it needs");
            if needs_step(ui, setup) {
                asked = Asked::LookAgain;
            }
            if !entry.keys.is_empty() {
                heading(
                    ui,
                    if entry.keys.len() == 1 {
                        "Its key"
                    } else {
                        "Its keys"
                    },
                );
                keys_step(ui, setup);
            }
            if let Some(label) = &entry.folders {
                heading(ui, label);
                folders_step(ui, setup);
            }
            heading(ui, "Try it");
            if self.try_step(ui, setup) {
                asked = Asked::Try;
            }
            if matches!(setup.tried, Some(Err(McpError::SignIn))) && setup.sign_in.show(ui) {
                asked = Asked::SignIn;
            }
            if self.prefs.developer {
                heading(ui, "Where it's on");
                if let Some(project) = self.prefs.project.as_deref() {
                    let here = format!("Only in {}", self.place_name(project));
                    ui.radio_value(&mut setup.everywhere, false, here);
                }
                ui.radio_value(&mut setup.everywhere, true, "In every project");
            } else {
                heading(ui, "How it runs");
            }
            ui.checkbox(&mut setup.keep, "Keep it running between messages")
                .on_hover_text(super::KEEP_HELP);
            ui.horizontal(|ui| {
                ui.label("Name");
                let hint = RichText::new(&entry.id).color(t.text_3);
                let field = ui.add(TextEdit::singleline(&mut setup.name).hint_text(hint));
                widgets::name_widget(&field, egui::Role::TextInput, "Plugin name");
            });
        });
        ui.add_space(12.0);
        let warning = if entry.command().is_some() {
            "It starts when a task does, with your rights and outside the sandbox. Each tool \
             call asks first, until you say always."
        } else {
            "What the model asks its tools goes to that website. Each tool call asks first, \
             until you say always."
        };
        ui.add(Label::new(quiet(warning)).wrap());
        let missing = setup.missing();
        if let Some(missing) = &missing {
            ui.add(Label::new(RichText::new(missing).size(13.0).color(t.warn)).wrap());
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let ready = missing.is_none() && self.plugins.job.is_none();
            let add = ui.add_enabled_ui(ready, |ui| widgets::primary_button(ui, "Add"));
            if add.inner.clicked() {
                asked = Asked::Add;
            }
            if ui.button("Cancel").clicked() {
                asked = Asked::Cancel;
            }
        });
        asked
    }

    /// The button that tries it, what came of it, and its tools to switch
    /// off. True: try it now.
    fn try_step(&self, ui: &mut Ui, setup: &mut Setup) -> bool {
        let t = theme::of(ui);
        let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
        let text = if setup.entry.needs.is_some() {
            "Starts it once and asks which tools it has. The first time, it downloads itself, \
             which can take a minute."
        } else if setup.entry.command().is_some() {
            "Starts it once and asks which tools it has."
        } else {
            "Connects once and asks which tools it has."
        };
        ui.add(Label::new(quiet(text)).wrap());
        let mut go = false;
        ui.horizontal(|ui| {
            let idle = setup.trying.is_none() && setup.missing().is_none();
            go = ui.add_enabled(idle, Button::new("Try it")).clicked();
            if setup.trying.is_some() {
                ui.spinner();
                ui.label("Starting…");
            }
        });
        match &setup.tried {
            None => {}
            Some(Ok(tools)) if tools.is_empty() => {
                ui.label("It works, but has no tools.");
            }
            Some(Ok(tools)) => {
                let s = if tools.len() == 1 { "" } else { "s" };
                let text = format!("It works: {} tool{s}.", tools.len());
                ui.add(Label::new(RichText::new(text).color(t.good)).wrap());
                let text = "Switch off the ones you don't need: every tool that's on goes into \
                            every message, and fewer tools help a model pick the right one.";
                ui.add(Label::new(quiet(text)).wrap());
                ui.add_space(4.0);
                tool_list(ui, tools, &mut setup.off);
                ui.add_space(6.0);
                let chosen: Load = tools
                    .iter()
                    .filter(|tool| !setup.off.contains(&tool.name))
                    .collect();
                match self.tool_model() {
                    Some(model) => {
                        let (on, _) = self.tools_on_here();
                        meter(ui, &model, on + chosen, "With it: ");
                    }
                    None => {
                        let text = format!("About {} tokens of every message.", chosen.tokens);
                        ui.add(Label::new(quiet(&text)).wrap());
                    }
                }
            }
            Some(Err(McpError::SignIn)) => {
                let text = "It wants you to sign in. Then its tools show here.";
                ui.add(Label::new(RichText::new(text).size(13.0).color(t.warn)).wrap());
            }
            Some(Err(why)) => {
                let text = format!("It doesn't work: {why}.");
                let text = RichText::new(text).size(13.0).color(t.bad);
                ui.add(Label::new(text).selectable(true).wrap());
            }
        }
        go
    }

    /// The list on the Plugins page.
    pub(super) fn suggested_servers(&mut self, ui: &mut Ui, query: &str) {
        let catalog = self.plugins.catalog.clone();
        let shown: Vec<&Entry> = catalog
            .iter()
            .filter(|entry| {
                entry.name.to_lowercase().contains(query)
                    || entry.about.to_lowercase().contains(query)
            })
            .collect();
        if shown.is_empty() {
            return;
        }
        let t = theme::of(ui);
        widgets::section(ui, "Suggested tool servers");
        ui.add_space(4.0);
        let text = "They give the model more tools. Anvil helps you set one up: what to \
                    install, the keys, and a try before you add it.";
        ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
        ui.add_space(10.0);
        let cols = ((ui.available_width() / 255.0) as usize).clamp(1, 3);
        for row in shown.chunks(cols) {
            ui.columns(cols, |columns| {
                for (ui, entry) in columns.iter_mut().zip(row) {
                    self.catalog_card(ui, entry, None);
                }
            });
            ui.add_space(10.0);
        }
        ui.add_space(10.0);
    }

    /// A server to set up. `by`: who published it, for one from the MCP
    /// Registry.
    pub(super) fn catalog_card(&mut self, ui: &mut Ui, entry: &Entry, by: Option<&str>) {
        let t = theme::of(ui);
        let added = self.plugins.installed.iter().any(|p| p.name == entry.id);
        widgets::card(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Not stretched to the width, like the columns' own layout.
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                self.catalog_card_contents(ui, entry, by, added);
            });
        });
    }

    fn catalog_card_contents(&mut self, ui: &mut Ui, entry: &Entry, by: Option<&str>, added: bool) {
        let t = theme::of(ui);
        let icon = if entry.needs.is_some() {
            Icon::Server
        } else {
            Icon::Globe
        };
        widgets::icon(ui, icon, 19.0, t.accent);
        ui.add_space(4.0);
        ui.label(theme::semibold(&entry.name).size(16.0));
        if let Some(by) = by {
            ui.label(RichText::new(format!("By {by}")).small().color(t.text_2));
        }
        ui.add(Label::new(&entry.about).wrap());
        ui.add_space(6.0);
        let mut facts = vec![match entry.needs {
            Some(needs) => format!("Needs {}", needs.comes_with()),
            None => "Nothing to install".into(),
        }];
        if entry.keys.iter().any(|key| !key.optional) {
            facts.push("Needs a key".into());
        }
        if entry.signs_in() {
            facts.push("You sign in".into());
        }
        if entry.folders.is_some() {
            facts.push("You pick folders".into());
        }
        if let Some(tools) = entry.tools {
            facts.push(format!("{tools} tools"));
        }
        ui.add(Label::new(RichText::new(facts.join(" · ")).small().color(t.text_2)).wrap());
        if !added {
            ui.add_space(6.0);
            self.fit_badge(ui, entry.load());
        }
        ui.add_space(8.0);
        let idle = !added && self.plugins.job.is_none();
        let label = if added { "Added" } else { "Set up" };
        let button = ui.add_enabled(idle, Button::new(label));
        widgets::name_widget(
            &button,
            egui::Role::Button,
            &format!("{label} {}", entry.name),
        );
        if button.clicked() {
            self.set_up(ui.ctx(), entry.clone());
        }
    }

    /// After a server from the list was added: puts its example in the
    /// message box, in a mode that has tools.
    pub(super) fn try_in_chat(&mut self, example: String) {
        if self.prefs.mode == Mode::Chat {
            self.prefs.mode = Mode::Agent;
        }
        self.composer = example;
        self.focus_composer = true;
        self.plugins.example = None;
        self.plugins.open = false;
    }
}

/// Whether the program it needs is there, and how to get it if not. True:
/// look again.
fn needs_step(ui: &mut Ui, setup: &Setup) -> bool {
    let t = theme::of(ui);
    let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
    let Some(needs) = setup.entry.needs else {
        return match setup.program() {
            Some(program) => program_step(ui, setup, &program),
            None => {
                ui.label("Nothing to install: it runs on the web.");
                false
            }
        };
    };
    let mut again = false;
    match setup.found {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Looking for {}…", needs.program()));
            });
        }
        Some(true) => {
            ui.horizontal(|ui| {
                widgets::icon(ui, Icon::Check, 14.0, t.good);
                ui.label(format!("{} is installed.", needs.program()));
            });
        }
        Some(false) => {
            let text = format!(
                "{} isn't installed. It comes with {}.",
                needs.program(),
                needs.comes_with()
            );
            ui.add(Label::new(RichText::new(text).color(t.warn)).wrap());
            if let Some(command) = needs.install() {
                ui.add(Label::new(quiet("Install it with this, in a terminal:")).wrap());
                widgets::code_line(ui, command);
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(command) = needs.install()
                    && ui.button("Copy").clicked()
                {
                    ui.ctx().copy_text(command.into());
                }
                again = ui.button("Check again").clicked();
                ui.hyperlink_to(
                    format!("How to install {}", needs.comes_with()),
                    needs.site(),
                );
            });
            let text = "Installed, and still not found? Restart Anvil.";
            ui.add(Label::new(quiet(text)).wrap());
        }
    }
    again
}

/// Whether a program you pasted is on this computer. True: look again.
fn program_step(ui: &mut Ui, setup: &Setup, program: &str) -> bool {
    let t = theme::of(ui);
    let mut again = false;
    match setup.found {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Looking for {program}…"));
            });
        }
        Some(true) => {
            ui.horizontal(|ui| {
                widgets::icon(ui, Icon::Check, 14.0, t.good);
                ui.label(format!("{program} is on this computer."));
            });
        }
        Some(false) => {
            let text = format!("{program} isn't on this computer, or isn't on the PATH.");
            ui.add(Label::new(RichText::new(text).color(t.warn)).wrap());
            again = ui.button("Check again").clicked();
            let text = "Installed, and still not found? Restart Anvil.";
            ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
        }
    }
    again
}

fn keys_step(ui: &mut Ui, setup: &mut Setup) {
    let t = theme::of(ui);
    let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
    for key in &setup.entry.keys {
        let label = if key.optional {
            format!("{} (optional)", key.label)
        } else {
            key.label.clone()
        };
        ui.label(label);
        ui.add(Label::new(quiet(&key.how)).wrap());
        ui.horizontal(|ui| {
            let value = setup.keys.entry(key.name.clone()).or_default();
            let field = TextEdit::singleline(value)
                .password(key.secret)
                .hint_text("Paste it here")
                .desired_width(300.0);
            let field = ui.add(field);
            widgets::name_widget(&field, egui::Role::PasswordInput, &key.label);
            if !key.link.is_empty() {
                ui.hyperlink_to("Get one", &key.link);
            }
        });
        ui.add_space(4.0);
    }
    let store = if cfg!(target_os = "macos") {
        "the Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "the system's key store"
    };
    let text = format!("Kept in {store}, not in Anvil's files.");
    ui.add(Label::new(quiet(&text)).wrap());
}

fn folders_step(ui: &mut Ui, setup: &mut Setup) {
    let mut gone = None;
    for (index, folder) in setup.folders.iter().enumerate() {
        ui.horizontal(|ui| {
            widgets::icon(ui, Icon::Folder, 14.0, theme::of(ui).text_2);
            ui.label(folder.display().to_string());
            if ui.small_button("Remove").clicked() {
                gone = Some(index);
            }
        });
    }
    if let Some(index) = gone {
        setup.folders.remove(index);
    }
    if ui.button("Add a folder…").clicked()
        && let Some(folder) = rfd::FileDialog::new()
            .set_title("Choose a folder it may use")
            .pick_folder()
        && !setup.folders.contains(&folder)
    {
        setup.folders.push(folder);
    }
}
