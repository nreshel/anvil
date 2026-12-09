//! The side panel follows the selected chat. File browsing uses its worktree.
//! Project instructions are edited in the real project and read on the next turn.
use super::App;
use crate::terminal::Terminal;
use crate::thread::Item;
use crate::widgets::{self, Icon};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Align, Layout, RichText, ScrollArea, Ui};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    Changes,
    Files,
    Terminal,
    Setup,
}

#[derive(Default)]
pub(super) struct Workspace {
    pub panel: Panel,
    dir: PathBuf,
    entries: Vec<(String, bool)>,
    loaded: Option<PathBuf>,
    preview: Option<Preview>,
    pub terminal: Option<Terminal>,
    commands: bool,
    skill: String,
    message: Option<String>,
}

struct Preview {
    path: PathBuf,
    text: String,
    original: Option<String>,
    editable: bool,
}

impl Preview {
    fn read(path: PathBuf, template: Option<&str>) -> Result<Self> {
        let original = match fs::metadata(&path) {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && meta.len() <= 2_000_000,
                    "Preview supports files up to 2 MB."
                );
                let content =
                    fs::read_to_string(&path).context("Choose a UTF-8 text file to preview.")?;
                ensure!(
                    !content.contains('\0'),
                    "Binary file. Choose a text file to preview."
                );
                Some(content)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && template.is_some() => None,
            Err(e) => return Err(e.into()),
        };
        let text = original
            .clone()
            .unwrap_or_else(|| template.unwrap_or_default().to_string());
        Ok(Self {
            path,
            text,
            original,
            editable: template.is_some(),
        })
    }

    fn save(&mut self, project: &Path) -> Result<()> {
        let parent = self.path.parent().context("Missing folder")?;
        let root = project.canonicalize()?;
        let ancestor = parent
            .ancestors()
            .find(|p| p.exists())
            .context("Missing project")?;
        ensure!(
            ancestor.canonicalize()?.starts_with(&root),
            "Choose a path inside this project."
        );
        ensure!(!self.path.is_symlink(), "Choose a regular file.");
        if let Some(original) = &self.original {
            ensure!(
                fs::read_to_string(&self.path)? == *original,
                "File changed externally. Reopen before saving."
            );
        } else {
            ensure!(
                !self.path.exists(),
                "File already exists. Reopen before saving."
            );
        }
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut file, self.text.as_bytes())?;
        if self.original.is_none() {
            file.persist_noclobber(&self.path)?;
        } else {
            file.persist(&self.path)?;
        }
        self.original = Some(self.text.clone());
        Ok(())
    }
}

impl Workspace {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn follow_chat(&mut self) {
        self.dir.clear();
        self.loaded = None;
        self.preview = None;
        self.message = None;
    }

    fn preview(&mut self, path: PathBuf, template: Option<&str>) {
        match Preview::read(path, template) {
            Ok(preview) => {
                self.preview = Some(preview);
                self.message = None;
            }
            Err(error) => self.message = Some(format!("{error:#}")),
        }
    }

    fn files(&mut self, ui: &mut Ui, root: &Path) -> Option<PathBuf> {
        let folder = root.join(&self.dir);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.dir.as_os_str().is_empty(), egui::Button::new("Up"))
                .clicked()
            {
                self.dir.pop();
            }
            if widgets::icon_button(ui, Icon::Reload, "Refresh files").clicked() {
                self.loaded = None;
            }
            ui.add(egui::Label::new(folder.display().to_string()).truncate())
                .on_hover_text(folder.display().to_string());
        });
        if self.loaded.as_ref() != Some(&folder) {
            self.entries.clear();
            self.loaded = Some(folder.clone());
            match fs::read_dir(&folder) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name == ".git" {
                            continue;
                        }
                        if let Ok(kind) = entry.file_type()
                            && (kind.is_dir() || kind.is_file())
                        {
                            self.entries.push((name, kind.is_dir()));
                        }
                    }
                    self.entries
                        .sort_by_key(|(name, dir)| (!*dir, name.to_lowercase()));
                }
                Err(error) => self.message = Some(error.to_string()),
            }
        }
        let mut open = None;
        ScrollArea::vertical().id_salt("folder").show_rows(
            ui,
            26.0,
            self.entries.len(),
            |ui, range| {
                for (name, dir) in &self.entries[range] {
                    let icon = if *dir { Icon::Folder } else { Icon::File };
                    let item = egui::Button::new((widgets::atom(icon, 15.0), name.as_str()))
                        .frame(false)
                        .truncate();
                    if ui
                        .add_sized([ui.available_width(), 26.0], item)
                        .on_hover_text(name)
                        .clicked()
                    {
                        if *dir {
                            self.dir.push(name);
                        } else {
                            open = Some(folder.join(name));
                        }
                    }
                }
            },
        );
        open
    }

    fn setup(&mut self, ui: &mut Ui, project: &Path) {
        ui.label("Open or create project instructions. Changes take effect on the next message.");
        ui.add_space(8.0);
        for (path, template) in [
            ("AGENTS.md", "# Project instructions\n\n"),
            (
                ".codex/rules/default.rules",
                "# Example: ask before pushing\nprefix_rule(pattern = [\"git\", \"push\"], decision = \"prompt\")\n",
            ),
            (
                ".codex/hooks.json",
                "{\n  \"hooks\": {\n    \"PreToolUse\": [],\n    \"PostToolUse\": []\n  }\n}\n",
            ),
            (
                ".codex/config.toml",
                "# Anvil reads [hooks] and project instructions.\n",
            ),
        ] {
            if ui.button(path).clicked() {
                self.preview(project.join(path), Some(template));
            }
        }
        ui.add_space(12.0);
        widgets::section(ui, "Skills");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.skill)
                    .desired_width((ui.available_width() - 90.0).max(50.0))
                    .hint_text("skill-name"),
            );
            if ui.button("Add skill").clicked() {
                let name = self.skill.trim();
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                {
                    let template = format!(
                        "---\nname: {name}\ndescription: Describe when to use this skill.\n---\n\n"
                    );
                    self.preview(
                        project.join(".agents/skills").join(name).join("SKILL.md"),
                        Some(&template),
                    );
                } else {
                    self.message = Some("Use letters, numbers, hyphens or underscores.".into());
                }
            }
        });
        ui.label("Use $skill-name in a message to load its instructions.");
        ScrollArea::vertical().show(ui, |ui| {
            for path in anvil_agent::project_files(project) {
                let label = path
                    .strip_prefix(project)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                if ui
                    .add(egui::Button::new(&label).truncate())
                    .on_hover_text(&label)
                    .clicked()
                {
                    self.preview(path, Some(""));
                }
            }
        });
    }
}

impl App {
    pub(super) fn add_files(&mut self, files: Vec<PathBuf>) {
        for path in files {
            if path.is_file() && !self.attachments.contains(&path) {
                self.attachments.push(path);
            }
        }
        self.focus_composer = true;
    }

    pub(super) fn accept_drops(&mut self, ctx: &egui::Context) {
        let files: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_owned())
                .collect()
        });
        if !files.is_empty() {
            self.add_files(files);
        }
    }

    pub(super) fn toggle_panel(&mut self, panel: Panel) {
        let show = self.workspace.panel != panel || !*self.changes_shown();
        self.workspace.panel = panel;
        *self.changes_shown() = show;
        self.workspace.message = None;
        self.workspace.preview = None;
    }

    pub(super) fn workspace_buttons(&mut self, ui: &mut Ui) {
        let shown = *self.changes_shown();
        let width = (ui.available_width() - 4.0) / 2.0;
        egui::Grid::new("project-tools")
            .spacing([4.0, 3.0])
            .show(ui, |ui| {
                for (panel, icon, label, name) in [
                    (Panel::Files, Icon::FolderOpen, "Files", "Project files"),
                    (Panel::Changes, Icon::Panel, "Changes", "Review changes"),
                    (Panel::Terminal, Icon::Terminal, "Terminal", "Terminal"),
                    (
                        Panel::Setup,
                        Icon::Sliders,
                        "Setup",
                        "Instructions, skills, rules and hooks",
                    ),
                ] {
                    let active = shown
                        && self.workspace.panel == panel
                        && (panel != Panel::Changes || self.current.is_some());
                    let button = egui::Button::selectable(
                        active,
                        (widgets::atom(icon, 14.0), RichText::new(label).size(12.5)),
                    )
                    .frame_when_inactive(active)
                    .truncate();
                    let response = ui.add_sized([width, 30.0], button).on_hover_text(name);
                    widgets::name_widget(&response, egui::Role::Button, name);
                    if response.clicked() {
                        self.toggle_panel(panel);
                    }
                    if matches!(panel, Panel::Changes | Panel::Setup) {
                        ui.end_row();
                    }
                }
            });
    }

    pub(super) fn workspace_panel(&mut self, ui: &mut Ui) {
        let panel = self.workspace.panel;
        let Some(project) = self.prefs.project.clone() else {
            ui.label("Open a project first.");
            return;
        };
        let task = self.current.and_then(|i| self.tasks.get(i));
        if panel == Panel::Changes
            && let Some(task) = task
            && (task.sandbox.is_some()
                || task.demo
                || task.settled
                || task.thread.changed.is_empty())
        {
            self.changes(ui);
            return;
        }
        let root = task
            .and_then(|t| t.sandbox.as_ref())
            .map_or_else(|| project.clone(), |s| s.project());
        let name = match panel {
            Panel::Files if root != project => "Sandbox files",
            Panel::Files => "Project files",
            Panel::Setup => "Project instructions",
            Panel::Terminal => "Terminal",
            Panel::Changes => "Changes",
        };
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.strong(name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Cross, "Hide panel").clicked() {
                    if self.narrow {
                        self.changes_over = false;
                    } else {
                        self.prefs.show_changes = false;
                    }
                }
            });
        });
        ui.separator();
        egui::Frame::new().inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let w = &mut self.workspace;
            if let Some(error) = &w.message {
                ui.colored_label(crate::theme::of(ui).bad, error);
            }
            if let Some(file) = &mut w.preview {
                let mut back = false;
                ui.horizontal(|ui| {
                    back = ui.button("Back").clicked();
                    if file.editable && ui.button("Save").clicked() {
                        w.message = file.save(&project).err().map(|e| e.to_string());
                        if w.message.is_none() {
                            back = true;
                            w.loaded = None;
                        }
                    }
                    if !file.editable
                        && ui.button("Attach").clicked()
                        && !self.attachments.contains(&file.path)
                    {
                        self.attachments.push(file.path.clone());
                    }
                    ui.add(
                        egui::Label::new(
                            file.path.file_name().unwrap_or_default().to_string_lossy(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(file.path.display().to_string());
                });
                ScrollArea::both().id_salt(&file.path).show(ui, |ui| {
                    if file.editable {
                        ui.add(
                            egui::TextEdit::multiline(&mut file.text)
                                .code_editor()
                                .desired_rows(22)
                                .desired_width(ui.available_width()),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(RichText::new(&file.text).monospace().size(12.0))
                                .extend()
                                .selectable(true),
                        );
                    }
                });
                if back {
                    w.preview = None;
                    w.message = None;
                }
                return;
            }
            match panel {
                Panel::Setup => w.setup(ui, &project),
                Panel::Files => {
                    if let Some(path) = w.files(ui, &root) {
                        w.preview(path, None);
                    }
                }
                Panel::Terminal => {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut w.commands, false, "Shell");
                        ui.selectable_value(&mut w.commands, true, "Agent commands");
                    });
                    if w.commands {
                        ScrollArea::vertical()
                            .id_salt("agent-commands")
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                let mut empty = true;
                                for item in task.into_iter().flat_map(|task| &task.thread.items) {
                                    match item {
                                        Item::Card(card) if card.tool == "run_command" => {
                                            ui.monospace(&card.title);
                                            ui.monospace(&card.detail);
                                        }
                                        Item::Check { summary, .. } => {
                                            ui.monospace(summary);
                                        }
                                        _ => continue,
                                    }
                                    empty = false;
                                    ui.separator();
                                }
                                if empty {
                                    ui.weak(
                                        "Commands the agent runs in this chat will appear here.",
                                    );
                                }
                            });
                        return;
                    }
                    ui.horizontal(|ui| {
                        if w.terminal.is_none() && ui.button("Start terminal").clicked() {
                            match Terminal::open(&root, ui.ctx().clone()) {
                                Ok(term) => {
                                    w.terminal = Some(term);
                                    w.message = None;
                                }
                                Err(e) => w.message = Some(e.to_string()),
                            }
                        }
                        if w.terminal.is_some() && ui.button("End terminal").clicked() {
                            w.terminal = None;
                        }
                    });
                    if let Some(term) = &mut w.terminal {
                        if term.root != root {
                            ui.label(
                                "This shell started in another folder. End it to start one here.",
                            );
                        }
                        if ui.small_button("Add visible output to chat").clicked() {
                            self.composer
                                .push_str(&format!("\nTerminal output:\n{}\n", term.contents()));
                            self.focus_composer = true;
                        }
                        term.show(ui);
                    }
                }
                Panel::Changes => {
                    if let Some(task) = task {
                        ui.weak("Edits made directly in your project");
                        ScrollArea::vertical().show(ui, |ui| {
                            for (index, item) in task.thread.items.iter().enumerate().rev() {
                                if let Item::Card(card) = item
                                    && card.tool == "edit"
                                    && card.state == crate::thread::CardState::Ok
                                {
                                    ui.push_id(index, |ui| {
                                        ui.collapsing(&card.title, |ui| {
                                            ui.monospace(&card.detail);
                                        });
                                    });
                                }
                            }
                        });
                    } else {
                        ui.label("Select a chat to review its edits.");
                    }
                }
            }
        });
    }

    pub(super) fn restore_dialog(&mut self, ctx: &egui::Context) {
        let Some((chat, index, edit)) = self.restore else {
            return;
        };
        let task = &mut self.tasks[chat];
        let Some(Item::User(text)) = task.thread.items.get(index) else {
            self.restore = None;
            return;
        };
        let message = text.clone();
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("rewind")).show(ctx, |ui| {
            ui.set_max_width(400.0);
            ui.heading(if edit { "Edit this message?" } else { "Restore this point?" });
            ui.label("This removes the selected message and all later turns from this chat.");
            if task.sandbox.is_some() {
                ui.label("Pending sandbox edits will return to the state before this message.");
            } else {
                ui.label("Only the conversation will rewind. Direct or applied project edits stay in place.");
            }
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                confirm = ui.button(if edit { "Restore and edit" } else { "Restore chat" }).clicked();
            });
        });
        if cancel || modal.should_close() {
            self.restore = None;
        }
        if confirm {
            let files = task
                .turns
                .iter()
                .find(|t| t.index == index)
                .map(|t| t.files.clone())
                .unwrap_or_default();
            self.restore = None;
            match task.rewind(index) {
                Ok(()) => {
                    self.composer = if edit { message } else { String::new() };
                    self.attachments = if edit { files } else { Vec::new() };
                    self.focus_composer = true;
                    self.workspace.follow_chat();
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }
}
