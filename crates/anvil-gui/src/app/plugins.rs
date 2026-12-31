//! Installed bundles are shared. Each project chooses which ones a turn loads.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anvil_agent::{
    Choice, Connection, Found, HookRequest, Lifted, McpError, Origin, Plugin, ServerSpec, Standing,
    Store, ToolInfo, ToolServer, catalog, lift_keys, look_in_folder, look_in_git, servers_in,
};
use eframe::egui::{
    self, Align, Button, Frame, Key, Label, Layout, Margin, RichText, ScrollArea, TextEdit, Ui,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{App, dialogs, folder_name};
use crate::editor::{Document, Saved};
use crate::task::Task;
use crate::{
    theme,
    widgets::{self, Icon, Tone},
};
use install::Setup;
use sign_in::SignIn;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub enabled: BTreeMap<PathBuf, BTreeSet<String>>,
    /// On in every project.
    pub everywhere: BTreeSet<String>,
    pub choices: BTreeMap<String, Choice>,
    /// Their tools you said to always allow, by `ExtraCall::key`.
    pub tools: BTreeSet<String>,
}

impl Preferences {
    pub fn remember(&mut self, req: &HookRequest, yes: bool) {
        let choice = if yes {
            Choice::Allowed(req.fingerprint.clone())
        } else {
            Choice::Denied
        };
        self.choices.insert(req.key.clone(), choice);
    }

    /// The plugins that are on in `project`: its own, and those on everywhere.
    pub fn on_in(&self, project: &Path) -> BTreeSet<String> {
        let own = self.enabled.get(project).into_iter().flatten();
        own.chain(&self.everywhere).cloned().collect()
    }

    fn forget(&mut self, name: &str) {
        for enabled in self.enabled.values_mut() {
            enabled.remove(name);
        }
        self.everywhere.remove(name);
        self.choices
            .retain(|key, _| key.split_once(' ').is_none_or(|(plugin, _)| plugin != name));
        // "time/clock/get_time ..."
        self.tools
            .retain(|key| key.split_once('/').is_none_or(|(plugin, _)| plugin != name));
    }
}

enum Dialog {
    Add {
        address: String,
        name: String,
    },
    /// A tool server: what you pasted, and a name of your own for it.
    Connect {
        given: String,
        name: String,
    },
    /// A server from the list, while you set it up.
    Setup(Box<Setup>),
    Review(Found, usize),
    Remove(String),
    Update(String, bool),
}

enum Finished {
    Found(Found),
    Installed(String, Option<PathBuf>),
    /// You typed its tool servers in yourself.
    Connected(Box<Plugin>, Option<PathBuf>),
    /// A server from the list: on in the project, or everywhere. What to ask
    /// it first.
    SetUp {
        plugin: Box<Plugin>,
        project: Option<PathBuf>,
        everywhere: bool,
        example: String,
    },
    Removed(String),
    Updated(String, Vec<String>),
}

struct File {
    doc: Document,
    root: PathBuf,
    relative: String,
    editable: bool,
    error: Option<String>,
}

pub(super) struct Manager {
    pub open: bool,
    pub store: Option<Store>,
    installed: Arc<Vec<Plugin>>,
    selected: Option<String>,
    search: String,
    dialog: Option<Dialog>,
    file: Option<File>,
    file_list: Option<(String, Vec<String>)>,
    job: Option<oneshot::Receiver<anyhow::Result<Finished>>>,
    /// "Try it" on a tool server, by its key.
    trying: Option<(String, oneshot::Receiver<Tried>)>,
    tried: Option<(String, Tried)>,
    /// Signing in to a tool server on a plugin's page, by its key.
    signing_in: Option<(String, SignIn)>,
    notice: Option<(Tone, String)>,
    /// The tool servers to suggest.
    catalog: Arc<Vec<catalog::Entry>>,
    /// A server from the list that was just added, and what to ask it.
    example: Option<(String, String)>,
    /// A search of the MCP Registry.
    registry: registry::Search,
}

/// A tool server's tools, or why it doesn't work.
type Tried = Result<Vec<ToolInfo>, McpError>;

impl Manager {
    pub fn new(store: Option<Store>) -> Self {
        let installed = store.as_ref().map(Store::list).unwrap_or_default();
        Self {
            open: false,
            store,
            installed: Arc::new(installed),
            selected: None,
            search: String::new(),
            dialog: None,
            file: None,
            file_list: None,
            job: None,
            trying: None,
            tried: None,
            signing_in: None,
            notice: None,
            catalog: Arc::new(catalog::entries()),
            example: None,
            registry: registry::Search::default(),
        }
    }
    pub fn refresh(&mut self) {
        self.file_list = None;
        self.installed = Arc::new(self.store.as_ref().map(Store::list).unwrap_or_default());
    }
    pub fn modal_open(&self) -> bool {
        self.dialog.is_some() || self.file.is_some()
    }
    pub fn dirty_file(&self) -> Option<&str> {
        self.file
            .as_ref()
            .filter(|f| f.doc.unsaved())
            .map(|f| f.relative.as_str())
    }
    pub fn save_file(&mut self) -> bool {
        let Some(file) = &mut self.file else {
            return true;
        };
        if !file.doc.unsaved() {
            return true;
        }
        match file.doc.save(&file.root) {
            Ok(Saved::Yes) => {
                file.error = None;
                self.refresh();
                true
            }
            Ok(Saved::ChangedOnDisk) => {
                file.error =
                    Some("The file changed on disk. Review the disk version before saving.".into());
                false
            }
            Err(error) => {
                file.error = Some(error.to_string());
                false
            }
        }
    }

    fn show_file(&mut self, plugin: &Plugin, relative: &str, editable: bool) {
        let result = plugin
            .inside(relative)
            .ok_or_else(|| anyhow::anyhow!("File unavailable"))
            .and_then(|path| Document::open(path, None));
        match result {
            Ok(doc) => {
                self.file = Some(File {
                    doc,
                    root: plugin.dir.clone(),
                    relative: relative.into(),
                    editable,
                    error: None,
                })
            }
            Err(error) => self.notice = Some((Tone::Bad, format!("{relative}: {error}"))),
        }
    }
}

impl App {
    pub(super) fn show_plugins(&mut self) {
        self.leave_pages();
        self.plugins.open = true;
        self.plugins.selected = None;
        self.plugins.refresh();
    }

    fn plugin_job(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(Store) -> anyhow::Result<Finished> + Send + 'static,
    ) {
        if self.plugins.job.is_some() {
            return;
        }
        let Some(store) = self.plugins.store.clone() else {
            self.plugins.notice = Some((Tone::Bad, "Anvil couldn't find your home folder.".into()));
            return;
        };
        let ctx = ctx.clone();
        let (done, job) = oneshot::channel();
        self.plugins.job = Some(job);
        self.plugins.notice = None;
        self.handle.spawn_blocking(move || {
            let _ = done.send(work(store));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_plugins(&mut self, ctx: &egui::Context) {
        self.poll_registry();
        self.poll_sign_in(ctx);
        if let Some((key, job)) = &mut self.plugins.trying {
            match job.try_recv() {
                Ok(tried) => {
                    // Its tools are in its record now: the page shows them.
                    let saw = tried.is_ok();
                    self.plugins.tried = Some((std::mem::take(key), tried));
                    self.plugins.trying = None;
                    if saw {
                        self.plugins.refresh();
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(_) => self.plugins.trying = None,
            }
        }
        let Some(job) = &mut self.plugins.job else {
            return;
        };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => Err(anyhow::anyhow!(
                "The plugin operation stopped unexpectedly."
            )),
        };
        self.plugins.job = None;
        match result {
            Ok(Finished::Found(found)) => self.plugins.dialog = Some(Dialog::Review(found, 0)),
            Ok(Finished::Installed(name, project)) => {
                self.use_plugin(&name, project);
                self.plugins.notice = Some((Tone::Info, format!("Installed {name}.")));
            }
            Ok(Finished::Connected(plugin, project)) => {
                // You typed these in and saw what they are: no need to ask.
                for server in &plugin.servers {
                    let choice = Choice::Allowed(server.fingerprint.clone());
                    let key = plugin.server_key(server);
                    self.prefs.plugins.choices.insert(key, choice);
                }
                self.use_plugin(&plugin.name, project);
                let text = format!("Added {}. Try it to see its tools.", plugin.name);
                self.plugins.notice = Some((Tone::Info, text));
            }
            Ok(Finished::SetUp {
                plugin,
                project,
                everywhere,
                example,
            }) => {
                // You saw what it starts and pressed Add: no need to ask.
                for server in &plugin.servers {
                    let choice = Choice::Allowed(server.fingerprint.clone());
                    let key = plugin.server_key(server);
                    self.prefs.plugins.choices.insert(key, choice);
                }
                let name = plugin.name.clone();
                if everywhere {
                    self.prefs.plugins.everywhere.insert(name.clone());
                    self.use_plugin(&name, None);
                } else {
                    self.use_plugin(&name, project);
                }
                let text = format!("Added {name}. Its tools work in Ask, Agent and Auto.");
                self.plugins.notice = Some((Tone::Good, text));
                self.plugins.example = Some((name, example));
            }
            Ok(Finished::Removed(name)) => {
                self.prefs.plugins.forget(&name);
                self.plugins.selected = None;
                self.plugins.refresh();
                self.plugins.notice = Some((Tone::Info, format!("Removed {name}.")));
            }
            Ok(Finished::Updated(name, files)) => {
                self.plugins.refresh();
                let text = if files.is_empty() {
                    format!("{name} is up to date.")
                } else {
                    format!("Updated {name}. Changed files: {}", files.join(", "))
                };
                self.plugins.notice = Some((Tone::Info, text));
            }
            Err(error) => self.plugins.notice = Some((Tone::Bad, error.to_string())),
        }
    }

    /// Stops the plugin's tool servers that kept running: you changed it,
    /// blocked it or switched it off.
    fn stop_servers(&self, plugin: &str) {
        let (servers, plugin) = (self.servers.clone(), plugin.to_string());
        self.handle
            .spawn(async move { servers.close_plugin(&plugin).await });
    }

    /// A plugin that was just added: on in `project`, and its page open.
    pub(super) fn use_plugin(&mut self, name: &str, project: Option<PathBuf>) {
        if let Some(project) = project {
            let enabled = &mut self.prefs.plugins.enabled;
            enabled.entry(project).or_default().insert(name.into());
        }
        self.plugins.selected = Some(name.into());
        self.plugins.refresh();
    }

    fn enabled(&self, name: &str) -> bool {
        self.prefs.plugins.everywhere.contains(name)
            || self
                .prefs
                .project
                .as_ref()
                .and_then(|p| self.prefs.plugins.enabled.get(p))
                .is_some_and(|names| names.contains(name))
    }

    fn plugin_switch(&mut self, ui: &mut Ui, name: &str) {
        let Some(project) = self.prefs.project.as_ref() else {
            return;
        };
        // Without Developer mode there's one place: on is on.
        if !self.prefs.developer {
            let mut on = self.enabled(name);
            if widgets::switch(ui, &mut on, &format!("Enable {name}")).changed() {
                let plugins = &mut self.prefs.plugins;
                let here = plugins.enabled.entry(project.clone()).or_default();
                if on {
                    here.insert(name.into());
                } else {
                    here.remove(name);
                    plugins.everywhere.remove(name);
                    self.stop_servers(name);
                }
            }
            return;
        }
        if self.prefs.plugins.everywhere.contains(name) {
            let switch = ui.add_enabled_ui(false, |ui| {
                widgets::switch(ui, &mut true, &format!("Enable {name}"))
            });
            switch
                .response
                .on_disabled_hover_text("On in every project. Change it on its page.");
            return;
        }
        let mut on = self.enabled(name);
        if widgets::switch(ui, &mut on, &format!("Enable {name}"))
            .on_hover_text("Use in this project from the next message")
            .changed()
        {
            let enabled = self
                .prefs
                .plugins
                .enabled
                .entry(project.clone())
                .or_default();
            if on {
                enabled.insert(name.into());
            } else {
                enabled.remove(name);
                self.stop_servers(name);
            }
        }
    }

    fn needs_approval(&self, plugin: &Plugin) -> bool {
        let hooks = plugin.hooks.iter();
        let hooks = hooks.map(|hook| (plugin.key(hook), &hook.fingerprint));
        let servers = plugin.servers.iter();
        let servers = servers.map(|server| (plugin.server_key(server), &server.fingerprint));
        hooks.chain(servers).any(|(key, fingerprint)| {
            let choice = self.prefs.plugins.choices.get(&key);
            matches!(
                Plugin::standing(fingerprint, choice),
                Standing::New | Standing::Changed
            )
        })
    }

    pub(super) fn plugin_link(&mut self, ui: &mut Ui) {
        let need = self.tasks.iter().any(|t| t.pending_hook().is_some())
            || self
                .plugins
                .installed
                .iter()
                .any(|p| self.enabled(&p.name) && self.needs_approval(p));
        let (link, ()) = widgets::row(ui, self.plugins.open, 30.0, "Plugins", |ui| {
            let t = theme::of(ui);
            widgets::icon(ui, Icon::Plug, 15.0, t.text_2);
            ui.label("Plugins");
            if need {
                widgets::icon(ui, Icon::Bullet, 12.0, t.warn)
                    .on_hover_text("A plugin needs approval");
            }
        });
        if link.clicked() {
            self.show_plugins();
        }
    }

    pub(super) fn plugin_picker(&mut self, ui: &mut Ui) {
        let installed = self.plugins.installed.clone();
        let count = installed.iter().filter(|p| self.enabled(&p.name)).count();
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (button, _) = egui::containers::menu::MenuButton::new((
            widgets::atom(Icon::Plug, 14.0),
            count.to_string(),
        ))
        .config(config)
        .ui(ui, |ui| {
            ui.set_min_width(190.0);
            for p in installed.iter() {
                ui.horizontal(|ui| {
                    self.plugin_switch(ui, &p.name);
                    ui.label(&p.name);
                });
            }
            if !installed.is_empty() {
                ui.separator();
            }
            if ui.button("Manage plugins").clicked() {
                ui.close();
                self.show_plugins();
            }
        });
        widgets::name_widget(&button, egui::Role::Button, "Chat plugins");
        button.on_hover_text(format!("{count} plugins on in this project"));
    }

    pub(super) fn plugin_suggestions(&mut self, ui: &mut Ui) -> bool {
        let Some(query) = self.composer.trim_start().strip_prefix('/') else {
            return false;
        };
        if query.contains(char::is_whitespace) {
            return false;
        }
        let query = query.to_lowercase();
        let local = self
            .project_skills
            .iter()
            .filter(|s| s.typed)
            .map(|s| (s.name.clone(), s));
        let plugins = self
            .plugins
            .installed
            .iter()
            .filter(|p| self.enabled(&p.name))
            .flat_map(|p| {
                p.commands
                    .iter()
                    .chain(&p.skills)
                    .filter(|s| s.typed)
                    .map(move |s| (format!("{}:{}", p.name, s.name), s))
            });
        let found: Vec<_> = local
            .chain(plugins)
            .filter(|(name, _)| name.to_lowercase().contains(&query))
            .collect();
        if found.is_empty() {
            return false;
        }
        let tab = ui.memory(|m| m.has_focus(super::layout::composer_id()))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
        let mut pick = tab.then(|| found[0].0.clone());
        ScrollArea::vertical()
            .id_salt("slash commands")
            .max_height(150.0)
            .show(ui, |ui| {
                for (name, skill) in found {
                    let label = format!("/{name} {}", skill.hint);
                    let row = ui
                        .add(Button::selectable(false, label.trim_end()).truncate())
                        .on_hover_text(&skill.description);
                    if row.clicked() {
                        pick = Some(name);
                    }
                }
            });
        if let Some(name) = pick {
            self.composer = format!("/{name} ");
            self.focus_composer = true;
            super::layout::cursor_to_end(ui.ctx(), &self.composer);
        }
        true
    }

    pub(super) fn plugin_page(&mut self, ui: &mut Ui) {
        let installed = self.plugins.installed.clone();
        let selected = installed
            .iter()
            .find(|p| Some(&p.name) == self.plugins.selected.as_ref());
        ScrollArea::vertical()
            .id_salt(("plugins page", &self.plugins.selected))
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 20))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some((tone, text)) = &self.plugins.notice
                            && widgets::banner(ui, *tone, text, true)
                        {
                            self.plugins.notice = None;
                        }
                        if self.plugins.job.is_some() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Working on plugins…");
                            });
                        }
                        if let Some(i) = self
                            .tasks
                            .iter()
                            .position(|task| task.pending_hook().is_some())
                            && ui.button("Review the pending request in chat").clicked()
                        {
                            let project = self.tasks[i].project.clone();
                            if self.prefs.project.as_ref() != Some(&project) {
                                self.open_project(project);
                            }
                            if self.current != Some(i) {
                                self.clear_notes();
                            }
                            self.current = Some(i);
                            self.plugins.open = false;
                            self.panel_over = false;
                        }
                        if let Some(plugin) = selected {
                            if ui.button("‹  All plugins").clicked() {
                                self.plugins.selected = None;
                            }
                            ui.add_space(12.0);
                            self.plugin_details(ui, plugin);
                        } else {
                            self.plugin_library(ui, &installed);
                        }
                    });
            });
    }

    fn plugin_library(&mut self, ui: &mut Ui, installed: &[Plugin]) {
        ui.horizontal(|ui| {
            ui.label(theme::semibold("Plugins").size(26.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = ui.add_enabled_ui(self.plugins.job.is_none(), |ui| {
                    widgets::primary_button(ui, (widgets::atom(Icon::Plus, 14.0), "Add plugin"))
                });
                if add.inner.clicked() {
                    self.plugins.dialog = Some(Dialog::Add {
                        address: String::new(),
                        name: String::new(),
                    });
                }
                ui.add(
                    TextEdit::singleline(&mut self.plugins.search)
                        .hint_text("Search plugins")
                        .desired_width(145.0),
                );
            });
        });
        ui.add_space(18.0);
        self.tools_meter(ui);
        let query = self.plugins.search.trim().to_lowercase();
        let (enabled, disabled): (Vec<_>, Vec<_>) = installed
            .iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&query)
                    || p.description.to_lowercase().contains(&query)
            })
            .partition(|p| self.enabled(&p.name));
        if installed.is_empty() {
            let text = "Add a plugin from a folder or Git repository, connect a tool server \
                        (MCP), or create your own.";
            ui.add(Label::new(text).wrap());
        } else if enabled.is_empty() && disabled.is_empty() {
            ui.label("No matching plugins.");
        }
        let project = self
            .prefs
            .project
            .as_deref()
            .map(folder_name)
            .unwrap_or_default();
        for (heading, plugins) in [
            (format!("On in {project}"), enabled),
            ("Installed, off here".into(), disabled),
        ] {
            if plugins.is_empty() {
                continue;
            }
            widgets::section(ui, &heading);
            ui.add_space(10.0);
            let cols = ((ui.available_width() / 255.0) as usize).clamp(1, 3);
            for row in plugins.chunks(cols) {
                ui.columns(cols, |columns| {
                    for (ui, plugin) in columns.iter_mut().zip(row) {
                        self.plugin_card(ui, plugin);
                    }
                });
                ui.add_space(10.0);
            }
            ui.add_space(10.0);
        }
        self.suggested_servers(ui, &query);
        self.registry_servers(ui);
        if ui.button("Back to chat").clicked() {
            self.plugins.open = false;
        }
    }

    fn plugin_card(&mut self, ui: &mut Ui, plugin: &Plugin) {
        let t = theme::of(ui);
        widgets::card(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::icon(ui, Icon::Plug, 19.0, t.accent);
            ui.add_space(4.0);
            let title = theme::semibold(&plugin.name).size(16.0);
            if ui.add(Button::new(title).frame(false).truncate()).clicked() {
                self.plugins.selected = Some(plugin.name.clone());
            }
            ui.add(Label::new(&plugin.description).wrap());
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                self.plugin_switch(ui, &plugin.name);
                if self.needs_approval(plugin) {
                    ui.small("Needs approval");
                } else {
                    let parts = [
                        (plugin.skills.len(), "skill"),
                        (plugin.commands.len(), "command"),
                        (plugin.hooks.len(), "hook"),
                        (plugin.servers.len(), "tool server"),
                    ];
                    let labels: Vec<_> = parts
                        .into_iter()
                        .filter(|(n, _)| *n > 0)
                        .map(|(n, kind)| format!("{n} {kind}{}", if n == 1 { "" } else { "s" }))
                        .collect();
                    ui.small(labels.join(" · "));
                }
            });
        });
    }

    fn plugin_details(&mut self, ui: &mut Ui, p: &Plugin) {
        if let Some((name, example)) = self.plugins.example.clone()
            && name == p.name
        {
            let ask = widgets::primary_button(ui, "Try it in a chat");
            if ask.on_hover_text(&example).clicked() {
                self.try_in_chat(example);
            }
            ui.add_space(12.0);
        }
        ui.label(theme::semibold(&p.name).size(24.0));
        ui.label(&p.description);
        let version = p
            .version
            .as_ref()
            .map(|s| format!(" · v{s}"))
            .unwrap_or_default();
        // What its tools take is known once the server runs; the status bar's
        // meter shows it then.
        let tokens = match (p.tokens(), p.servers.is_empty()) {
            (0, false) => String::new(),
            (tokens, true) => format!(" · about {tokens} tokens per message"),
            (tokens, false) => format!(" · about {tokens} tokens per message, plus its tools"),
        };
        ui.weak(format!("{}{version}{tokens}", p.origin.shown()));
        ui.horizontal_wrapped(|ui| {
            self.plugin_switch(ui, &p.name);
            if !self.prefs.developer {
                ui.label("Use it");
            } else if let Some(project) = self.prefs.project.as_deref() {
                ui.label(format!("Use in {}", self.place_name(project)));
            }
            let everywhere = &mut self.prefs.plugins.everywhere;
            let mut on = everywhere.contains(&p.name);
            // Projects are for developers.
            if self.prefs.developer && ui.checkbox(&mut on, "In every project").changed() {
                if on {
                    everywhere.insert(p.name.clone());
                } else {
                    everywhere.remove(&p.name);
                    self.stop_servers(&p.name);
                }
            }
            let busy = self.plugins.job.is_some() || self.tasks.iter().any(Task::running);
            ui.add_enabled_ui(!busy, |ui| {
                if matches!(p.origin, Origin::Git { .. }) && ui.button("Update").clicked() {
                    let edited = self
                        .plugins
                        .store
                        .as_ref()
                        .is_some_and(|s| s.edited(&p.name));
                    self.plugins.dialog = Some(Dialog::Update(p.name.clone(), edited));
                }
                if ui.button("Remove").clicked() {
                    self.plugins.dialog = Some(Dialog::Remove(p.name.clone()));
                }
            });
        });
        ui.add_space(12.0);
        for server in &p.servers {
            self.server_card(ui, p, server);
            ui.add_space(8.0);
        }
        for hook in &p.hooks {
            widgets::card(&theme::of(ui)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::semibold(format!("Runs {}", hook.when())));
                widgets::code_line(ui, &hook.command);
                ui.horizontal_wrapped(|ui| {
                    for script in &hook.scripts {
                        if ui.button(format!("Read {script}")).clicked() {
                            self.plugins.show_file(p, script, false);
                        }
                    }
                    self.standing(ui, p.key(hook), &hook.fingerprint);
                });
            });
            ui.add_space(8.0);
        }
        if let Some(file) = contents(ui, p) {
            self.plugins
                .show_file(p, &file, !self.tasks.iter().any(Task::running));
        }
        if ui.button("Browse all files").clicked() {
            self.plugins.file_list = Some((p.name.clone(), p.files()));
        }
        if let Some((name, files)) = &self.plugins.file_list
            && name == &p.name
        {
            let mut chosen = None;
            for file in files {
                if ui.link(file).clicked() {
                    chosen = Some(file.clone());
                }
            }
            if let Some(file) = chosen {
                self.plugins
                    .show_file(p, &file, !self.tasks.iter().any(Task::running));
            }
        }
    }

    /// Whether a hook or a tool server may run, and the buttons to change it.
    fn standing(&mut self, ui: &mut Ui, key: String, fingerprint: &str) {
        let choices = &mut self.prefs.plugins.choices;
        let standing = Plugin::standing(fingerprint, choices.get(&key));
        ui.label(match standing {
            Standing::New => "Needs approval",
            Standing::Allowed => "Allowed",
            Standing::Denied => "Blocked",
            Standing::Changed => "Changed since approval",
        });
        let mut blocked = None;
        ui.add_enabled_ui(!self.tasks.iter().any(Task::running), |ui| {
            if standing != Standing::Allowed && ui.button("Allow").clicked() {
                choices.insert(key.clone(), Choice::Allowed(fingerprint.into()));
            }
            if standing != Standing::Denied && ui.button("Block").clicked() {
                // "time server clock …": the plugin's name comes first.
                blocked = key.split_once(' ').map(|(plugin, _)| plugin.to_string());
                choices.insert(key, Choice::Denied);
            }
        })
        .response
        .on_disabled_hover_text("You can change this when the current turn ends.");
        if let Some(plugin) = blocked {
            self.stop_servers(&plugin);
        }
    }

    fn server_card(&mut self, ui: &mut Ui, plugin: &Plugin, server: &ToolServer) {
        let t = theme::of(ui);
        let key = plugin.server_key(server);
        widgets::card(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            describe_server(ui, &server.spec);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                self.standing(ui, key.clone(), &server.fingerprint);
                let idle = self.plugins.trying.is_none() && self.prefs.project.is_some();
                let help = "Starts it now, asks which tools it has, and stops it again";
                let button = ui.add_enabled(idle, Button::new("Try it"));
                if button.on_hover_text(help).clicked() {
                    self.try_server(ui.ctx(), plugin, server);
                }
                if let Some((trying, _)) = &self.plugins.trying
                    && *trying == key
                {
                    ui.spinner();
                }
            });
            let tried = self.plugins.tried.as_ref();
            match tried.filter(|(tried, _)| *tried == key) {
                Some((_, Ok(tools))) if tools.is_empty() => {
                    ui.label("It works, but has no tools.");
                }
                Some((_, Ok(_))) => {
                    ui.label(RichText::new("It works.").color(t.good));
                }
                Some((_, Err(McpError::SignIn))) => {
                    let text = if server.signed_in {
                        "Your sign-in has ended. Sign in again."
                    } else {
                        "It wants you to sign in."
                    };
                    ui.add(Label::new(RichText::new(text).color(t.warn)).wrap());
                }
                Some((_, Err(why))) => {
                    let text = RichText::new(format!("It doesn't work: {why}."));
                    let text = text.size(13.0).color(t.bad);
                    ui.add(Label::new(text).selectable(true).wrap());
                }
                None => {}
            }
            self.account(ui, plugin, server);
            ui.add_space(4.0);
            self.tool_switches(ui, plugin, server);
            ui.add_space(6.0);
            self.keep_switch(ui, plugin, server);
        });
    }

    /// Signing in to it and out, for one on the web without a key.
    fn account(&mut self, ui: &mut Ui, plugin: &Plugin, server: &ToolServer) {
        let connection = &server.spec.connection;
        if !matches!(connection, Connection::Http { .. }) || connection.has_key() {
            return;
        }
        let key = plugin.server_key(server);
        let ours = |known: &String| *known == key;
        let ended = match &self.plugins.tried {
            Some((tried, Err(McpError::SignIn))) => ours(tried),
            _ => false,
        };
        let signing_in = self.plugins.signing_in.as_ref();
        let signing_in = signing_in.is_some_and(|(signing, _)| ours(signing));
        ui.add_space(4.0);
        if server.signed_in {
            let out = ui.horizontal(|ui| {
                ui.label("You're signed in.");
                ui.button("Sign out").clicked()
            });
            if out.inner {
                self.signed_in(plugin, server, false);
                self.plugins.tried = None;
                self.plugins.signing_in = None;
                return;
            }
            if !ended && !signing_in {
                return;
            }
        }
        let mut current = match self.plugins.signing_in.take() {
            Some((signing, current)) if ours(&signing) => current,
            other => {
                self.plugins.signing_in = other;
                SignIn::default()
            }
        };
        let start = current.show(ui);
        if start {
            let (its, of) = (plugin.clone(), server.clone());
            let folder = self
                .prefs
                .project
                .clone()
                .unwrap_or_else(std::env::temp_dir);
            let connection = move || its.connection(&of, &folder);
            let keeper = plugin.sign_in(server);
            current.start(&self.handle, ui.ctx(), connection, keeper);
        }
        if start || signing_in {
            self.plugins.signing_in = Some((key, current));
        }
    }

    /// Remembers that you signed in to a plugin's server, or signs you out.
    /// One that kept running has to start again with that.
    fn signed_in(&mut self, plugin: &Plugin, server: &ToolServer, signed_in: bool) {
        let Some(store) = &self.plugins.store else {
            return;
        };
        match store.signed_in(&plugin.name, &server.spec.name, signed_in) {
            Ok(_) => self.plugins.refresh(),
            Err(error) => self.plugins.notice = Some((Tone::Bad, error.to_string())),
        }
        self.stop_servers(&plugin.name);
    }

    /// Hears from the browser, and tries the server you signed in to.
    fn poll_sign_in(&mut self, ctx: &egui::Context) {
        let Some((key, current)) = &mut self.plugins.signing_in else {
            return;
        };
        if !current.poll() {
            return;
        }
        let key = std::mem::take(key);
        self.plugins.signing_in = None;
        let installed = self.plugins.installed.clone();
        let mut servers = installed
            .iter()
            .flat_map(|plugin| plugin.servers.iter().map(move |server| (plugin, server)));
        let found = servers.find(|(plugin, server)| plugin.server_key(server) == key);
        if let Some((plugin, server)) = found {
            self.signed_in(plugin, server, true);
            self.try_server(ctx, plugin, server);
        }
    }

    /// Whether it keeps running between messages, or starts for each one.
    fn keep_switch(&mut self, ui: &mut Ui, plugin: &Plugin, server: &ToolServer) {
        let t = theme::of(ui);
        let mut keep = server.keep;
        let label = "Keep running between messages";
        let changed = ui
            .horizontal(|ui| {
                let name = format!("Keep {} running", server.spec.name);
                let switch = widgets::switch(ui, &mut keep, &name).on_hover_text(KEEP_HELP);
                ui.label(label);
                switch.changed()
            })
            .inner;
        let text = if server.keep {
            "Stays up after a message, so the next one doesn't wait for it, and it remembers \
             what it had open. Closed after 15 minutes unused."
        } else {
            "Starts with each message that uses it, and stops after."
        };
        ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
        if !changed {
            return;
        }
        let Some(store) = &self.plugins.store else {
            return;
        };
        match store.keep_running(&plugin.name, &server.spec.name, keep) {
            Ok(_) => self.plugins.refresh(),
            Err(error) => self.plugins.notice = Some((Tone::Bad, error.to_string())),
        }
        if !keep {
            self.stop_servers(&plugin.name);
        }
    }

    fn try_server(&mut self, ctx: &egui::Context, plugin: &Plugin, server: &ToolServer) {
        let Some(project) = self.prefs.project.clone() else {
            return;
        };
        let (done, job) = oneshot::channel();
        self.plugins.trying = Some((plugin.server_key(server), job));
        self.plugins.tried = None;
        let (ctx, plugin, server) = (ctx.clone(), plugin.clone(), server.clone());
        let store = self.plugins.store.clone();
        self.handle.spawn(async move {
            let mut tried = plugin.try_server(&server, &project).await;
            // Remembered, for its switches and the meter.
            if let (Ok(tools), Some(store)) = (&tried, store)
                && let Err(error) = store.saw_tools(&plugin.name, &server.spec.name, tools)
            {
                tried = Err(McpError::Start(error.to_string()));
            }
            let _ = done.send(tried);
            ctx.request_repaint();
        });
    }

    pub(super) fn read_plugin_script(&mut self, name: &str, script: &str) {
        let installed = self.plugins.installed.clone();
        if let Some(plugin) = installed.iter().find(|p| p.name == name) {
            self.plugins.show_file(plugin, script, false);
            if self.plugins.file.is_none() {
                self.plugins.open = true;
            }
        } else {
            self.error = Some(format!("{name} is no longer installed."));
        }
    }
}

/// What a tool server is: the program it starts or the site it connects to,
/// and the names of what it's given. Never the values: one may be a key.
/// What keeping a server running means, for its switch.
pub(super) const KEEP_HELP: &str = "Kept running, a server is ready at once for the next message \
     and keeps what it had open, like a page in a browser. It takes memory while it waits.";

fn describe_server(ui: &mut Ui, server: &ServerSpec) {
    let t = theme::of(ui);
    let does = match &server.connection {
        Connection::Command { .. } => "starts a program",
        Connection::Http { .. } => "connects to a site",
    };
    ui.label(theme::semibold(format!("{} {does}", server.name)));
    widgets::code_line(ui, &server.connection.shown());
    let given = server.connection.given();
    if !given.is_empty() {
        let names: Vec<_> = given.iter().map(|name| format!("`{name}`")).collect();
        let text = format!("It gets {}", names.join(", "));
        ui.add(Label::new(widgets::inline_code(ui, &text, 13.0, t.text_2)).wrap());
    }
}

/// Skills, shortcuts, reference files and unsupported entries use the same inventory before and after installation.
fn contents(ui: &mut Ui, p: &Plugin) -> Option<String> {
    let mut chosen = None;
    if let Some(problem) = &p.problem {
        widgets::banner(ui, Tone::Warning, problem, false);
    }
    for (heading, skills) in [("Skills", &p.skills), ("Commands", &p.commands)] {
        if skills.is_empty() {
            continue;
        }
        ui.add_space(10.0);
        widgets::section(ui, heading);
        for skill in skills {
            ui.horizontal_wrapped(|ui| {
                if ui.link(&skill.name).on_hover_text(&skill.path).clicked() {
                    chosen = Some(skill.path.clone());
                }
                ui.label(&skill.description);
            });
            for file in &skill.files {
                if ui.link(file).clicked() {
                    chosen = Some(file.clone());
                }
            }
        }
    }
    if let Some(always) = &p.always {
        ui.add_space(10.0);
        widgets::section(ui, "Standing instructions");
        if ui.link(&always.path).clicked() {
            chosen = Some(always.path.clone());
        }
    }
    if !p.unused.is_empty() {
        ui.add_space(10.0);
        widgets::section(ui, "Not used by Anvil");
        for item in &p.unused {
            ui.label(format!("{} · {}", item.what, item.why));
        }
    }
    chosen
}

impl App {
    pub(super) fn plugin_dialog(&mut self, ctx: &egui::Context) {
        if self.plugins.file.is_some() {
            self.plugin_file_dialog(ctx);
            return;
        }
        let Some(mut dialog) = self.plugins.dialog.take() else {
            return;
        };
        let mut close = false;
        let mut connect = false;
        match &mut dialog {
            Dialog::Add { address, name } => {
                let modal = dialogs::modal(ctx, "add plugin", None).show(ctx, |ui| {
                    Frame::new().inner_margin(24).show(ui, |ui| {
                        ui.set_width(420.0);
                        ui.label(theme::semibold("Add plugin").size(20.0));
                        ui.add_space(12.0);
                        if ui.button("Choose a folder…").clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .set_title("Choose a plugin folder")
                                .pick_folder()
                        {
                            self.plugin_job(ctx, move |_| {
                                Ok(Finished::Found(look_in_folder(&path)?))
                            });
                            close = true;
                        }
                        ui.add_space(12.0);
                        ui.label("Git repository");
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(address).hint_text("owner/repo or Git URL"),
                            );
                            if ui
                                .add_enabled(!address.trim().is_empty(), Button::new("Review"))
                                .clicked()
                            {
                                let url = address.clone();
                                self.plugin_job(ctx, move |_| {
                                    Ok(Finished::Found(look_in_git(&url)?))
                                });
                                close = true;
                            }
                        });
                        ui.add_space(12.0);
                        // Pasting a server's settings is for developers: the
                        // suggested ones and the registry's are set up for you.
                        if self.prefs.developer {
                            ui.label("Tool server (MCP)");
                            connect = ui.button("Connect a tool server…").clicked();
                            ui.add_space(12.0);
                        }
                        ui.label("Create a plugin with a starter skill");
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(name).hint_text("Plugin name"));
                            if ui
                                .add_enabled(!name.trim().is_empty(), Button::new("Create"))
                                .clicked()
                            {
                                let name = name.clone();
                                let project = self.prefs.project.clone();
                                self.plugin_job(ctx, move |store| {
                                    Ok(Finished::Installed(store.create(&name)?.name, project))
                                });
                                close = true;
                            }
                        });
                        ui.add_space(12.0);
                        close |= ui.button("Cancel").clicked();
                    });
                });
                close |= modal.should_close();
            }
            Dialog::Setup(setup) => close = self.setup_dialog(ctx, setup),
            Dialog::Connect { given, name } => {
                let modal = dialogs::modal(ctx, "connect tools", None).show(ctx, |ui| {
                    Frame::new().inner_margin(24).show(ui, |ui| {
                        ui.set_width(480.0);
                        if let Some(lifted) = connect_form(ui, given, name) {
                            if let [server] = lifted.servers.as_slice() {
                                // One: the same steps as a suggested one.
                                let entry = lifted.entry(server);
                                let keys = lifted.keys.clone();
                                self.set_up_with(ctx, entry, keys, name.trim().to_string());
                            } else {
                                let name = match name.trim() {
                                    "" => lifted.servers[0].name.clone(),
                                    own => own.to_string(),
                                };
                                let project = self.prefs.project.clone();
                                self.plugin_job(ctx, move |store| {
                                    let (about, keys) = (lifted.about(), &lifted.keys);
                                    let plugin =
                                        store.set_up(&name, &about, &lifted.servers, keys)?;
                                    Ok(Finished::Connected(Box::new(plugin), project))
                                });
                            }
                            close = true;
                        }
                    });
                });
                close |= modal.should_close();
            }
            Dialog::Review(found, index) => {
                let modal = dialogs::modal(ctx, "review plugin", None).show(ctx, |ui| {
                    Frame::new().inner_margin(24).show(ui, |ui| {
                        ui.set_width(460.0);
                        ui.label(theme::semibold("Review plugin").size(20.0));
                        if found.plugins.len() > 1 {
                            egui::ComboBox::from_id_salt("found plugins")
                                .selected_text(&found.plugins[*index].name)
                                .show_ui(ui, |ui| {
                                    for (i, p) in found.plugins.iter().enumerate() {
                                        ui.selectable_value(index, i, &p.name);
                                    }
                                });
                        }
                        let p = &found.plugins[*index];
                        ui.label(theme::semibold(&p.name).size(16.0));
                        ui.label(&p.description);
                        ui.weak(p.origin.shown());
                        ScrollArea::vertical()
                            .max_height(ctx.content_rect().height() * 0.45)
                            .show(ui, |ui| {
                                if let Some(file) = contents(ui, p) {
                                    self.plugins.show_file(p, &file, false);
                                }
                                for server in &p.servers {
                                    ui.add_space(6.0);
                                    describe_server(ui, &server.spec);
                                }
                                for hook in &p.hooks {
                                    ui.label(format!("Requests permission to run {}", hook.when()));
                                    widgets::code_line(ui, &hook.command);
                                    for file in &hook.scripts {
                                        if ui.link(file).clicked() {
                                            self.plugins.show_file(p, file, false);
                                        }
                                    }
                                }
                            });
                        ui.add_space(8.0);
                        let installed = self
                            .plugins
                            .installed
                            .iter()
                            .any(|installed| installed.name == p.name);
                        if installed {
                            ui.label("Already installed.");
                        } else if let Some(project) = self.prefs.project.as_deref() {
                            ui.label(format!(
                                "Install and enable in {}. Hooks and tool servers ask for approval.",
                                self.place_name(project)
                            ));
                        }
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!installed, Button::new("Install")).clicked() {
                                // Keep the downloaded checkout alive until its files have been copied.
                                let found = found.clone();
                                let i = *index;
                                let project = self.prefs.project.clone();
                                self.plugin_job(ctx, move |store| {
                                    Ok(Finished::Installed(
                                        store.install(&found.plugins[i])?.name,
                                        project,
                                    ))
                                });
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        });
                    });
                });
                close |= modal.should_close();
            }
            Dialog::Remove(name) => {
                if let Some(answer) = dialogs::confirm(
                    ctx,
                    &format!("Remove {name}?"),
                    "This deletes the installed copy and its plugin data for every project. Your \
                     flashcards stay: you delete a deck under Flashcards.",
                    "Remove plugin",
                    None,
                    true,
                ) {
                    close = true;
                    if answer == dialogs::Answer::Yes {
                        let name = name.clone();
                        let (servers, handle) = (self.servers.clone(), self.handle.clone());
                        self.plugin_job(ctx, move |store| {
                            // Windows won't delete what a program is using.
                            handle.block_on(servers.close_plugin(&name));
                            store.remove(&name)?;
                            Ok(Finished::Removed(name))
                        });
                    }
                }
            }
            Dialog::Update(name, edited) => {
                let note = if *edited {
                    "The installed files have local edits. Updating replaces them with the Git version."
                } else {
                    "Get the latest version from Git. Changed hooks will need approval again."
                };
                if let Some(answer) = dialogs::confirm(
                    ctx,
                    &format!("Update {name}?"),
                    note,
                    "Update",
                    None,
                    *edited,
                ) {
                    close = true;
                    if answer == dialogs::Answer::Yes {
                        let name = name.clone();
                        let (servers, handle) = (self.servers.clone(), self.handle.clone());
                        self.plugin_job(ctx, move |store| {
                            // Its code may change: the next message starts it anew.
                            handle.block_on(servers.close_plugin(&name));
                            let files = store.update(&name)?;
                            Ok(Finished::Updated(name, files))
                        });
                    }
                }
            }
        }
        if connect {
            self.plugins.dialog = Some(Dialog::Connect {
                given: String::new(),
                name: String::new(),
            });
        } else if !close {
            self.plugins.dialog = Some(dialog);
        }
    }

    fn plugin_file_dialog(&mut self, ctx: &egui::Context) {
        let Some(file) = &mut self.plugins.file else {
            return;
        };
        let mut close = false;
        let mut save = false;
        let modal = dialogs::modal(ctx, "plugin file", None).show(ctx, |ui| {
            Frame::new().inner_margin(16).show(ui, |ui| {
                let size = ctx.content_rect().size();
                ui.set_width((size.x - 90.0).clamp(270.0, 840.0));
                ui.label(theme::semibold(&file.relative).size(16.0));
                if let Some(error) = &file.error {
                    widgets::banner(ui, Tone::Bad, error, false);
                }
                if file.doc.news.is_some() {
                    ui.horizontal(|ui| {
                        if ui.button("Keep my edits").clicked() {
                            file.doc.keep_mine();
                            file.error = None;
                        }
                        if matches!(file.doc.news, Some(crate::editor::News::Changed(_)))
                            && ui.button("Use disk version").clicked()
                        {
                            file.doc.take_theirs();
                            file.error = None;
                        }
                    });
                }
                ui.allocate_ui(
                    egui::vec2(ui.available_width(), (size.y * 0.55).max(100.0)),
                    |ui| {
                        file.doc.show(ui, file.editable);
                    },
                );
                ui.horizontal(|ui| {
                    if file.editable {
                        save = ui
                            .add_enabled(file.doc.unsaved(), Button::new("Save"))
                            .clicked()
                            || ui.input_mut(|i| {
                                i.consume_shortcut(&egui::KeyboardShortcut::new(
                                    egui::Modifiers::COMMAND,
                                    Key::S,
                                ))
                            });
                    }
                    close = ui
                        .button(if file.doc.unsaved() {
                            "Discard edits and close"
                        } else {
                            "Close"
                        })
                        .clicked();
                });
            });
        });
        close |= !file.doc.unsaved() && modal.should_close();
        if save {
            self.plugins.save_file();
        }
        if close {
            self.plugins.file = None;
        }
    }
}

/// The form for a tool server. Its servers, once you press Add.
/// The form for tool servers you paste. Their servers, with their keys
/// taken out, once you press Next (one) or Add (more).
fn connect_form(ui: &mut Ui, given: &mut String, name: &mut String) -> Option<Lifted> {
    let t = theme::of(ui);
    let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
    ui.label(theme::semibold("Connect a tool server").size(20.0));
    ui.add_space(6.0);
    let text = "It gives the model more tools. Paste what its instructions tell you to: a \
                command, a web address, or settings in JSON.";
    ui.add(Label::new(quiet(text)).wrap());
    ui.add_space(12.0);
    let hint = RichText::new("uvx mcp-server-time").color(t.text_3);
    let field = ui.add(
        TextEdit::multiline(given)
            .font(egui::TextStyle::Monospace)
            .hint_text(hint)
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    widgets::name_widget(&field, egui::Role::MultilineTextInput, "Tool server");
    ui.add_space(10.0);
    let read = (!given.trim().is_empty()).then(|| servers_in(given));
    let mut ready = None;
    match read {
        None => {}
        Some(Err(error)) => {
            ui.add(Label::new(RichText::new(error.to_string()).size(13.0).color(t.warn)).wrap());
        }
        Some(Ok(servers)) => {
            let lifted = lift_keys(servers);
            let servers = &lifted.servers;
            let room = ui.ctx().content_rect().height() * 0.35;
            ScrollArea::vertical().max_height(room).show(ui, |ui| {
                for server in servers {
                    describe_server(ui, server);
                    ui.add_space(8.0);
                }
            });
            let program =
                |server: &ServerSpec| matches!(server.connection, Connection::Command { .. });
            let warning = if servers.iter().any(program) {
                "Anvil starts it when a task does. It works with your rights, outside the \
                 sandbox, and some download their own code: only add one you trust."
            } else {
                "What the model asks its tools goes there: only add one you trust."
            };
            ui.add(Label::new(quiet(warning)).wrap());
            if !lifted.keys.is_empty() {
                let names: Vec<&str> = lifted.keys.keys().map(String::as_str).collect();
                let store = if cfg!(target_os = "macos") {
                    "the Keychain"
                } else {
                    "the system's key store"
                };
                let text = format!(
                    "Its keys go to {store}, not the plugin's files: {}.",
                    names.join(", ")
                );
                ui.add_space(4.0);
                ui.add(Label::new(quiet(&text)).wrap());
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label("Name");
                let hint = RichText::new(&servers[0].name).color(t.text_3);
                let field = ui.add(TextEdit::singleline(name).hint_text(hint));
                widgets::name_widget(&field, egui::Role::TextInput, "Plugin name");
            });
            ready = Some(lifted);
        }
    }
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        // One server is set up step by step; more are added together.
        let one = ready
            .as_ref()
            .is_none_or(|lifted| lifted.servers.len() == 1);
        let label = if one { "Next" } else { "Add" };
        let add = ui.add_enabled_ui(ready.is_some(), |ui| widgets::primary_button(ui, label));
        if ui.button("Cancel").clicked() {
            ui.close();
        }
        ready.filter(|_| add.inner.clicked())
    })
    .inner
}

mod install;
mod registry;
mod sign_in;
#[cfg(test)]
mod tests;
mod tools;
