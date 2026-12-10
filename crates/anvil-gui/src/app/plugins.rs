//! Installed bundles are shared. Each project chooses which ones a turn loads.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use anvil_agent::{
    Choice, Found, HookRequest, Origin, Plugin, Standing, Store, look_in_folder, look_in_git,
};
use eframe::egui::{
    self, Align, Button, Frame, Key, Label, Layout, Margin, ScrollArea, TextEdit, Ui,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Preferences {
    pub enabled: BTreeMap<PathBuf, BTreeSet<String>>,
    pub choices: BTreeMap<String, Choice>,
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

    fn forget(&mut self, name: &str) {
        for enabled in self.enabled.values_mut() {
            enabled.remove(name);
        }
        self.choices
            .retain(|key, _| key.split_once(' ').is_none_or(|(plugin, _)| plugin != name));
    }
}

enum Dialog {
    Add { address: String, name: String },
    Review(Found, usize),
    Remove(String),
    Update(String, bool),
}

enum Finished {
    Found(Found),
    Installed(String, Option<PathBuf>),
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
    notice: Option<(Tone, String)>,
}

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
            notice: None,
        }
    }
    fn refresh(&mut self) {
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

    pub(super) fn poll_plugins(&mut self) {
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
                if let Some(project) = project {
                    self.prefs
                        .plugins
                        .enabled
                        .entry(project)
                        .or_default()
                        .insert(name.clone());
                }
                self.plugins.notice = Some((Tone::Info, format!("Installed {name}.")));
                self.plugins.selected = Some(name);
                self.plugins.refresh();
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

    fn enabled(&self, name: &str) -> bool {
        self.prefs
            .project
            .as_ref()
            .and_then(|p| self.prefs.plugins.enabled.get(p))
            .is_some_and(|names| names.contains(name))
    }

    fn plugin_switch(&mut self, ui: &mut Ui, name: &str) {
        let Some(project) = self.prefs.project.as_ref() else {
            return;
        };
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
            }
        }
    }

    fn needs_approval(&self, plugin: &Plugin) -> bool {
        plugin.hooks.iter().any(|hook| {
            matches!(
                Plugin::standing(hook, self.prefs.plugins.choices.get(&plugin.key(hook))),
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
                    .on_hover_text("A hook needs approval");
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
                            && ui.button("Review pending hook in chat").clicked()
                        {
                            let project = self.tasks[i].project.clone();
                            if self.prefs.project.as_ref() != Some(&project) {
                                self.open_project(project);
                            }
                            if self.current != Some(i) {
                                self.clear_draft();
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
        let query = self.plugins.search.trim().to_lowercase();
        let (enabled, disabled): (Vec<_>, Vec<_>) = installed
            .iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&query)
                    || p.description.to_lowercase().contains(&query)
            })
            .partition(|p| self.enabled(&p.name));
        if installed.is_empty() {
            ui.label("Add a plugin from a folder or Git repository, or create your own.");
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
        ui.label(theme::semibold(&p.name).size(24.0));
        ui.label(&p.description);
        let version = p
            .version
            .as_ref()
            .map(|s| format!(" · v{s}"))
            .unwrap_or_default();
        ui.weak(format!(
            "{}{version} · about {} tokens per message",
            p.origin.shown(),
            p.tokens()
        ));
        ui.horizontal_wrapped(|ui| {
            self.plugin_switch(ui, &p.name);
            if let Some(project) = self.prefs.project.as_deref() {
                ui.label(format!("Use in {}", folder_name(project)));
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
        for hook in &p.hooks {
            let key = p.key(hook);
            let standing = Plugin::standing(hook, self.prefs.plugins.choices.get(&key));
            widgets::card(&theme::of(ui)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::semibold(format!("Runs {}", hook.when())));
                widgets::code_line(ui, &hook.command);
                ui.horizontal_wrapped(|ui| {
                    ui.label(match standing {
                        Standing::New => "Needs approval",
                        Standing::Allowed => "Allowed",
                        Standing::Denied => "Blocked",
                        Standing::Changed => "Changed since approval",
                    });
                    for script in &hook.scripts {
                        if ui.button(format!("Read {script}")).clicked() {
                            self.plugins.show_file(p, script, false);
                        }
                    }
                    ui.add_enabled_ui(!self.tasks.iter().any(Task::running), |ui| {
                        if standing != Standing::Allowed && ui.button("Allow").clicked() {
                            self.prefs
                                .plugins
                                .choices
                                .insert(key.clone(), Choice::Allowed(hook.fingerprint.clone()));
                        }
                        if standing != Standing::Denied && ui.button("Block").clicked() {
                            self.prefs.plugins.choices.insert(key, Choice::Denied);
                        }
                    })
                    .response
                    .on_disabled_hover_text(
                        "Hook changes are available when the current turn ends.",
                    );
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
                                "Install and enable in {}. Hooks ask for approval.",
                                folder_name(project)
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
                    "This deletes the installed copy and its plugin data for every project.",
                    "Remove plugin",
                    None,
                    true,
                ) {
                    close = true;
                    if answer == dialogs::Answer::Yes {
                        let name = name.clone();
                        self.plugin_job(ctx, move |store| {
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
                        self.plugin_job(ctx, move |store| {
                            let files = store.update(&name)?;
                            Ok(Finished::Updated(name, files))
                        });
                    }
                }
            }
        }
        if !close {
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

#[cfg(test)]
mod tests;
